//! The task-suite runner: every task, N runs, through the real executor
//! with the real gate and the real checker, on a fresh environment per run.
//!
//! - Tier 1 tasks run as a routine ([`Executor::run_routine`]), routes in
//!   time-to-done order, route statistics kept across a task's runs.
//! - Tier 3 tasks run through [`reflex_plan::TextPlanner`] and
//!   [`reflex_plan::RealtimePlanner`] on a [`ScriptedProvider`]: the
//!   planners' plumbing and the client-side clocks are real, the network,
//!   model and connection times are synthetic.
//!
//! Execution mode is [`ExecMode::Background`], so input is really delivered
//! to the target's sink. Confirmations are answered yes at once by
//! [`AutoConfirmer`], so a confirmation costs no wait in these numbers.
//! Success is the end-state predicate, evaluated by [`EventChecker`].

use crate::log::{BenchLine, JsonlRecorder, LineContext, RequestLine, RunLine, TaggedRecorder};
use crate::request::{runner_line, Measure, RequestFacts, RouteLearner};
use crate::target::{Env, Target};
use crate::task::Task;
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunStatus, StepOutcome,
    StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_plan::{
    ChangeGate, PlannerConfig, RealtimePlanner, ScriptedProvider, TextPlanner, Turn,
};
use reflex_types::{
    AppId, AxError, AxSource, AxTree, CancelToken, Capabilities, Checker, Clocks, ExecMode,
    Feedback, Frame, FrameSource, Observer, PlanBackend, PlanEvent, PlanRequest, Planner,
    SpeedMode, Tier,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Settings of a suite run.
#[derive(Debug, Clone)]
pub struct SuiteConfig {
    /// Runs per task, per tier and backend.
    pub runs: u32,
    /// Executor speed mode. `Fast` adds no pause between steps.
    pub speed: SpeedMode,
    /// Check timeout for steps without `timeout_ms`.
    pub check_timeout: Duration,
    /// How long the end-state check waits.
    pub end_timeout: Duration,
    /// Only these tiers, when set.
    pub tiers: Option<Vec<Tier>>,
    /// Tier 3 backends to run.
    pub backends: Vec<PlanBackend>,
    /// Round trip the scripted provider reports. Synthetic.
    pub synthetic_rtt: Duration,
    /// Delay before the scripted provider's output. Synthetic model time.
    pub synthetic_model: Duration,
}

impl Default for SuiteConfig {
    fn default() -> Self {
        SuiteConfig {
            runs: 5,
            speed: SpeedMode::Fast,
            check_timeout: reflex_act::DEFAULT_CHECK_TIMEOUT,
            end_timeout: Duration::from_millis(500),
            tiers: None,
            backends: vec![PlanBackend::Text, PlanBackend::Realtime],
            synthetic_rtt: Duration::ZERO,
            synthetic_model: Duration::ZERO,
        }
    }
}

/// The parts every executor in the benchmark is built from: the target's
/// sink and source, [`EventChecker`], [`WordGate`], a yes-confirmer and a
/// kill switch that can monitor. Mode is [`ExecMode::Background`].
pub fn executor(
    env: &Env,
    speed: SpeedMode,
    check_timeout: Duration,
    recorder: Arc<dyn reflex_types::Recorder>,
) -> Executor {
    Executor::builder(
        Arc::clone(&env.sink),
        Arc::clone(&env.source),
        Arc::new(EventChecker::new(Arc::clone(&env.source))),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(speed)
    .config(ExecConfig {
        check_timeout,
        // The pixel rung is measured too. Safe here: the only sink is the
        // fixture's in-memory world, which moves no real pointer.
        allow_click: true,
        ..ExecConfig::default()
    })
    .recorder(recorder)
    .build()
}

/// Frames for the realtime backend made from the accessibility tree: the
/// data is a hash of the tree, not pixels. Synthetic; they only ever reach
/// the in-memory scripted provider.
pub struct TreeFrames {
    source: Arc<dyn AxSource>,
}

impl FrameSource for TreeFrames {
    fn permitted(&self) -> bool {
        true
    }

    fn capture(&self, app: Option<&AppId>, _max_side: u32) -> Result<Frame, AxError> {
        let app = app.ok_or_else(|| AxError::Platform("no app".into()))?;
        let tree = self.source.snapshot(app)?;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in tree.to_text(10_000).bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        Ok(Frame {
            captured_unix_ms: tree.captured_unix_ms,
            width: 1,
            height: 1,
            data: h.to_le_bytes().to_vec(),
            format: "synthetic".into(),
        })
    }
}

/// The observer a planner reads fresh state from: the target's tree, and
/// for the realtime backend change-gated synthetic frames.
pub struct BenchObserver {
    source: Arc<dyn AxSource>,
    app: AppId,
    frames: Option<ChangeGate<TreeFrames>>,
}

impl BenchObserver {
    /// An observer of `env`'s app, with frames when `realtime`.
    pub fn new(env: &Env, realtime: bool) -> Self {
        BenchObserver {
            source: Arc::clone(&env.source),
            app: env.app.clone(),
            frames: realtime.then(|| {
                ChangeGate::new(
                    TreeFrames {
                        source: Arc::clone(&env.source),
                    },
                    Some(env.app.clone()),
                )
            }),
        }
    }
}

impl Observer for BenchObserver {
    fn tree(&self) -> Option<AxTree> {
        self.source.snapshot(&self.app).ok()
    }

    fn changed_frame(&self) -> Option<Frame> {
        self.frames.as_ref().and_then(ChangeGate::changed_frame)
    }

    fn forget_frames(&self) {
        if let Some(f) = &self.frames {
            f.reset();
        }
    }
}

/// What the scripted model answers to the next request.
#[derive(Debug, Clone)]
pub enum Script {
    /// This fixed text.
    Fixed(String),
    /// A function of the text the planner sent last (the user turn with
    /// the accessibility tree). Returns the model output, or `None` for an
    /// empty turn.
    FromState(fn(&str) -> Option<String>),
}

/// The scripted model output for the next request, taken by the first
/// commit of that request. Later commits (re-plans) get an empty turn.
type NextScript = Arc<Mutex<Option<Script>>>;

/// The text of the last text input in a session's history.
fn last_text(history: &[reflex_plan::Sent]) -> Option<&str> {
    history.iter().rev().find_map(|s| match s {
        reflex_plan::Sent::Input(reflex_types::SessionInput::Text { text, .. }) => {
            Some(text.as_str())
        }
        _ => None,
    })
}

/// One warm tier 3 session on a scripted provider, for one backend.
pub struct ScriptedTier3 {
    /// The backend.
    pub backend: PlanBackend,
    /// The provider. Its log holds everything the planner sent.
    pub provider: ScriptedProvider,
    planner: Box<dyn Planner>,
    next: NextScript,
    /// Connection time not yet attached to an action: set at connect, taken
    /// by the first action of the session.
    pending_connection: Option<Duration>,
    /// Identifier of the session, for the log.
    pub session_id: String,
}

impl ScriptedTier3 {
    /// Opens a session for `backend`. The provider reports `rtt` as its
    /// round trip and delays each turn's output by `model`. Both synthetic.
    pub fn connect(
        backend: PlanBackend,
        session_id: String,
        rtt: Duration,
        model: Duration,
    ) -> Result<Self, String> {
        let provider = ScriptedProvider::new()
            .with_name("scripted/fake")
            .with_capabilities(Capabilities {
                audio: false,
                frames: backend == PlanBackend::Realtime,
            });
        provider.set_round_trip(rtt);
        let next: NextScript = Arc::new(Mutex::new(None));
        let take = Arc::clone(&next);
        provider.set_reactor(move |history| {
            let script = take.lock().unwrap_or_else(|e| e.into_inner()).take()?;
            let turn = match script {
                Script::Fixed(text) => Turn::text(&text),
                Script::FromState(f) => Turn::text(&f(last_text(history)?)?),
            };
            Some(if model.is_zero() {
                turn
            } else {
                Turn {
                    items: std::iter::once(reflex_plan::ScriptItem::Delay(model))
                        .chain(turn.items)
                        .collect(),
                }
            })
        });
        // Frames only of the fixture: they are synthetic (a hash of its
        // tree, `TreeFrames`) and only ever reach the scripted provider.
        let config = PlannerConfig {
            allow_frames: backend == PlanBackend::Realtime,
            frame_apps: vec![fixture_app::APP_ID.to_owned()],
            ..PlannerConfig::default()
        };
        let shared: Arc<dyn reflex_types::LlmProvider> = Arc::new(provider.clone());
        let planner: Box<dyn Planner> = match backend {
            PlanBackend::Text => Box::new(TextPlanner::new(shared, config)),
            PlanBackend::Realtime => Box::new(RealtimePlanner::new(shared, config)),
        };
        let took = planner
            .connect(&CancelToken::new())
            .map_err(|e| format!("connect: {e}"))?;
        Ok(ScriptedTier3 {
            backend,
            provider,
            planner,
            next,
            pending_connection: Some(took),
            session_id,
        })
    }

    /// Sets the model output for the next request.
    pub fn script(&self, script: Script) {
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = Some(script);
    }

    /// Runs one request: every step the planner hands over goes through
    /// `exec`. `label_index` maps a step to its index in the task (and so
    /// to its label); `None` uses the order of arrival. Returns the step
    /// outcomes and the planner's error, if any.
    pub fn run(
        &mut self,
        exec: &Executor,
        env: &Env,
        ctx: &RunContext,
        mut label_index: impl FnMut(&reflex_types::PlanStep, usize) -> usize,
    ) -> (Vec<StepOutcome>, Option<String>) {
        let observer = BenchObserver::new(env, self.backend == PlanBackend::Realtime);
        let request = PlanRequest {
            request: ctx.request.clone(),
            now_unix_ms: reflex_types::now_unix_ms(),
            app: Some(env.app.clone()),
            backend: self.backend,
            audio: None,
            app_map: env.app_map.clone(),
            show_only: false,
        };
        let cancel = CancelToken::new();
        let mut outcomes = Vec::new();
        let pending = &mut self.pending_connection;
        let mut on_event = |event: PlanEvent| -> Feedback {
            let PlanEvent::Step { step, timing } = event else {
                return Feedback::Ok;
            };
            let mut upstream = Clocks {
                observation_us: timing.observation_us,
                transport_us: timing.transport_us,
                inference_us: timing.inference_us,
                ..Clocks::default()
            };
            if let Some(c) = pending.take() {
                upstream.connection_us = Some(micros(c));
            }
            let index = label_index(&step, outcomes.len());
            let step_ctx = ctx.clone().with_upstream(upstream);
            let (outcome, feedback) = exec.run_plan_step(&step, &step_ctx, index, &cancel);
            outcomes.push(outcome);
            feedback
        };
        let result = self
            .planner
            .plan(&request, &observer, &cancel, &mut on_event);
        (outcomes, result.err().map(|e| e.to_string()))
    }
}

/// Microseconds of a duration, saturating.
pub fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The status word of [`RunStatus::DeliveredGoalUnverified`]: an
/// irreversible step went out and the goal could not be verified. Counted
/// on its own in the tables, neither as success nor as a clean failure.
pub const UNVERIFIED: &str = "delivered_goal_unverified";

/// One word for a run status.
pub fn run_status_word(s: &RunStatus) -> &'static str {
    match s {
        RunStatus::Done => "done",
        RunStatus::DryRun => "dry_run",
        RunStatus::NotConfirmed => "not_confirmed",
        RunStatus::CheckFailed { .. } => "check_failed",
        RunStatus::Failed(_) => "failed",
        RunStatus::Stopped => "stopped",
        RunStatus::NoRoute => "no_route",
        RunStatus::GoalNotReached { .. } => "goal_not_reached",
        RunStatus::DeliveredGoalUnverified { .. } => UNVERIFIED,
    }
}

/// One word for a step status.
pub fn step_status_word(s: &StepStatus) -> &'static str {
    match s {
        StepStatus::Done => "done",
        StepStatus::DryRun => "dry_run",
        StepStatus::NotConfirmed => "not_confirmed",
        StepStatus::CheckFailed { .. } => "check_failed",
        StepStatus::Failed(_) => "failed",
        StepStatus::Stopped => "stopped",
        StepStatus::Skipped => "skipped",
    }
}

/// Evaluates the task's end-state predicate with the checker.
pub fn end_state(env: &Env, task: &Task, timeout: Duration) -> Option<bool> {
    let predicate = task.end_predicate().ok()?;
    let checker = EventChecker::new(Arc::clone(&env.source));
    let outcome = checker.wait_for(&env.app, &predicate, timeout, &CancelToken::new());
    match outcome {
        reflex_types::CheckOutcome::Error(_) => None,
        o => Some(o.passed()),
    }
}

/// What the suite did.
#[derive(Debug, Clone, Default)]
pub struct SuiteReport {
    /// One line per run.
    pub runs: Vec<RunLine>,
    /// One request line per run.
    pub requests: Vec<RequestLine>,
    /// Runs that could not be prepared, with the reason.
    pub errors: Vec<String>,
    /// What the target was.
    pub target: String,
}

/// Runs every task `config.runs` times against `target`, writing every
/// action, request and run line to `out`. Tier 1 routines keep their route
/// statistics across runs, so the route order learns within a suite.
pub fn run_suite(
    target: &dyn Target,
    tasks: &[Task],
    config: &SuiteConfig,
    out: &Arc<JsonlRecorder>,
) -> SuiteReport {
    let mut report = SuiteReport {
        target: target.describe(),
        ..SuiteReport::default()
    };
    let wanted = |t: Tier| config.tiers.as_ref().is_none_or(|ts| ts.contains(&t));
    let stamp = reflex_types::now_unix_ms();

    if wanted(Tier::Reflex) {
        for task in tasks.iter().filter(|t| t.tiers.contains(&Tier::Reflex)) {
            let mut routine = task.routine();
            let learner = match RouteLearner::new(&routine) {
                Ok(l) => l,
                Err(e) => {
                    report.errors.push(format!("{}: {e}", task.name));
                    continue;
                }
            };
            for run in 0..config.runs {
                match run_routine_task(target, task, run, config, out, &mut routine, &learner) {
                    Ok((line, req)) => {
                        report.runs.push(line);
                        report.requests.push(req);
                    }
                    Err(e) => report.errors.push(e),
                }
            }
        }
    }

    // Tier 3: one warm session per backend for the whole suite.
    if wanted(Tier::Plan) {
        for &backend in &config.backends {
            let session_id = format!("suite-{stamp}-{backend:?}").to_lowercase();
            let mut t3 = match ScriptedTier3::connect(
                backend,
                session_id,
                config.synthetic_rtt,
                config.synthetic_model,
            ) {
                Ok(t) => t,
                Err(e) => {
                    report.errors.push(format!("{backend:?}: {e}"));
                    continue;
                }
            };
            for task in tasks.iter().filter(|t| t.tiers.contains(&Tier::Plan)) {
                for run in 0..config.runs {
                    match run_plan_task(target, task, run, config, out, &mut t3) {
                        Ok((line, req)) => {
                            report.runs.push(line);
                            report.requests.push(req);
                        }
                        Err(e) => report.errors.push(e),
                    }
                }
            }
        }
    }
    report
}

/// The context of every line of one run of one task.
pub fn base_ctx(bench: &str, task: &Task, run: u32, env: &Env) -> LineContext {
    LineContext {
        bench: bench.into(),
        task: Some(task.name.clone()),
        app: Some(task.app.clone()),
        run: Some(run),
        backend: None,
        session: None,
        synthetic_upstream: false,
        target: Some(env.description.clone()),
    }
}

fn goal(task: &Task) -> Result<reflex_types::Predicate, String> {
    task.end_predicate().map_err(|e| e.to_string())
}

/// Runs one tier 1 run of a task as one request: one
/// [`Executor::run_routine`] call, which tries the routes in time-to-done
/// order and sends its own request record; the route result is fed back
/// into `routine`'s route stats through `learner`. Writes the executor's
/// request line, the runner's request line and the run line.
pub fn run_routine_task(
    target: &dyn Target,
    task: &Task,
    run: u32,
    config: &SuiteConfig,
    out: &Arc<JsonlRecorder>,
    routine: &mut reflex_types::Routine,
    learner: &RouteLearner,
) -> Result<(RunLine, RequestLine), String> {
    let env = target.prepare(task)?;
    let ctx = base_ctx("suite", task, run, &env);
    let request_id = format!("suite-{}-t1-{run}", task.name);
    let started = Instant::now();
    let measure = Measure::start(&env, goal(task)?);
    let unix0 = measure.request_end_unix_ms();
    let run_ctx = RunContext::new(request_id.clone(), task.request.clone(), Tier::Reflex)
        .with_app(env.app.clone())
        .with_request_end(unix0);
    let recorder = TaggedRecorder::holding(Arc::clone(out), ctx.clone());
    let exec = executor(
        measure.env(),
        config.speed,
        config.check_timeout,
        Arc::new(recorder.clone()),
    );
    let outcome = exec.run_routine(routine, &task.slot_values(), &run_ctx, &CancelToken::new());
    let route = outcome.route.map(|r| r.index);
    recorder.release(
        &route.map(|i| task.route_labels(i)).unwrap_or_default(),
        None,
    );
    let times = measure.finish(config.end_timeout);
    let end = end_state(&env, task, config.end_timeout);
    let ok = end == Some(true);
    if let Some(r) = &outcome.route_result {
        learner.record(routine, &r.key, r.ok && ok, r.time_to_done_ms)?;
    }
    let skipped_confirmations = outcome
        .skipped
        .iter()
        .filter(|s| s.confirmation.is_some())
        .count() as u32;
    let steps = &outcome.steps;
    let facts = RequestFacts {
        routine: Some(routine.id.to_string()),
        route: route.and_then(|i| routine.route_key(i)),
        steps_run: steps.iter().filter(|s| !s.record.skipped).count() as u32,
        steps_skipped: steps.iter().filter(|s| s.record.skipped).count() as u32,
        confirmations: steps
            .iter()
            .filter(|s| s.record.confirmation.is_some())
            .count() as u32
            + skipped_confirmations,
        ok,
    };
    let request_line = runner_line(
        ctx.clone(),
        request_id,
        task.request.clone(),
        Tier::Reflex,
        unix0,
        times,
        facts,
    );
    out.write_or_count(&BenchLine::Request(request_line.clone()));
    let line = RunLine {
        ctx,
        tier: Tier::Reflex,
        rung: outcome.route.map(|r| r.rung),
        status: run_status_word(&outcome.status).into(),
        end_state: end,
        success: ok,
        steps: steps.len(),
        skipped_confirmations,
        elapsed_us: micros(started.elapsed()),
    };
    out.write_or_count(&BenchLine::Run(line.clone()));
    Ok((line, request_line))
}

/// Runs one tier 3 run of a task on a warm scripted session as one request.
/// Writes the request line and the run line.
pub fn run_plan_task(
    target: &dyn Target,
    task: &Task,
    run: u32,
    config: &SuiteConfig,
    out: &Arc<JsonlRecorder>,
    t3: &mut ScriptedTier3,
) -> Result<(RunLine, RequestLine), String> {
    let env = target.prepare(task)?;
    let mut ctx = base_ctx("suite", task, run, &env);
    ctx.backend = Some(t3.backend);
    ctx.session = Some(t3.session_id.clone());
    ctx.synthetic_upstream = true;
    let request_id = format!(
        "suite-{}-t3-{}-{run}",
        task.name,
        format!("{:?}", t3.backend).to_lowercase()
    );
    let run_ctx = RunContext::new(request_id.clone(), task.request.clone(), Tier::Plan)
        .with_app(env.app.clone());
    let plan = task.plan_steps();
    let mut used = vec![false; plan.len()];
    t3.script(Script::Fixed(task.plan_script()));
    let started = Instant::now();
    let goal = goal(task)?;
    let measure = Measure::start(&env, goal.clone());
    let unix0 = measure.request_end_unix_ms();
    let run_ctx = run_ctx.with_request_end(unix0);
    let timed = measure.env().clone();
    let recorder = TaggedRecorder::holding(Arc::clone(out), ctx.clone());
    let exec = executor(
        &timed,
        config.speed,
        config.check_timeout,
        Arc::new(recorder.clone()),
    );
    let (outcomes, error) = t3.run(&exec, &timed, &run_ctx, |step, arrival| {
        // The label of the task step this plan step is; arrival order when
        // the step is not one of the task's.
        match (0..plan.len()).find(|&j| !used[j] && plan[j] == *step) {
            Some(j) => {
                used[j] = true;
                j
            }
            None => arrival,
        }
    });
    // The executor's request record for the streamed plan: it waits for
    // the goal and sends the record (route named after the backend).
    let route = format!("plan/{}", format!("{:?}", t3.backend).to_lowercase());
    exec.finish_plan(&run_ctx, &outcomes, Some(&goal), &CancelToken::new());
    recorder.release(&task.labels(), Some(&route));
    let times = measure.finish(config.end_timeout);
    let end = end_state(&env, task, config.end_timeout);
    let status = match (
        &error,
        outcomes.iter().find(|o| o.status != StepStatus::Done),
    ) {
        (Some(_), _) => "plan_error",
        (None, Some(o)) => step_status_word(&o.status),
        (None, None) if outcomes.len() < plan.len() => "incomplete",
        (None, None) => "done",
    };
    let facts = RequestFacts {
        routine: None,
        route: Some(route),
        steps_run: outcomes.iter().filter(|o| !o.record.skipped).count() as u32,
        steps_skipped: outcomes.iter().filter(|o| o.record.skipped).count() as u32,
        confirmations: outcomes
            .iter()
            .filter(|o| o.record.confirmation.is_some())
            .count() as u32,
        ok: end == Some(true),
    };
    let request_line = runner_line(
        ctx.clone(),
        request_id,
        task.request.clone(),
        Tier::Plan,
        unix0,
        times,
        facts,
    );
    out.write_or_count(&BenchLine::Request(request_line.clone()));
    let line = RunLine {
        ctx,
        tier: Tier::Plan,
        rung: outcomes.iter().map(|o| o.record.rung).max(),
        status: status.into(),
        end_state: end,
        success: end == Some(true),
        steps: outcomes.len(),
        skipped_confirmations: 0,
        elapsed_us: micros(started.elapsed()),
    };
    out.write_or_count(&BenchLine::Run(line.clone()));
    Ok((line, request_line))
}
