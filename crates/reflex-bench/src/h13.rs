//! H13 harness (amendment 2): prepare-then-commit against act-on-first-match
//! and wait-then-start, on two-clause requests with word timings.
//!
//! Each request in the H13 file has the words of the utterance with the
//! moment each ends, the number of words of the first clause, the steps of
//! each clause, and the resolved steps of the whole request (redundant
//! steps dropped: a deep link into a conversation already opens the app).
//!
//! A [`DecisionSource`] turns a request's timeline into decisions: when to
//! PREPARE, when to ACT on a clause, when to COMMIT the resolved request.
//! [`PolicySource`] derives them from the file's own timings for each of the
//! three policies. The real matcher (reflex-match, being built) plugs in
//! here later as another `DecisionSource`; this crate does not depend on
//! its unfinished API.
//!
//! - **wait-then-start**: nothing until end of utterance, then COMMIT.
//! - **act-on-first-match**: ACT on clause 1 as soon as it is recognized
//!   (visible, during the utterance), ACT on clause 2 at end of utterance.
//!   An irreversible clause still waits for the end of the utterance.
//! - **prepare-then-commit**: PREPARE (invisible hidden launch and, when the
//!   request needs it, the tier 3 connection) when clause 1 is recognized,
//!   COMMIT at end of utterance.
//!
//! Costs come from a [`CostModel`] (the fixture has no launch or connection
//! cost of its own), so the result measures the policy on a simulated cost
//! model, not a real app. Time-to-done runs from the end-of-utterance signal
//! to the checker seeing the goal true. Kill criterion: no gain over
//! wait-then-start.

use crate::cost::{CostModel, CostSink};
use crate::fixture::FixtureTarget;
use crate::log::{BenchLine, JsonlRecorder, LineContext, RequestLine, RequestSource};
use crate::stats::Dist;
use crate::suite::executor;
use crate::table::Table;
use crate::target::{Env, Target};
use crate::task::{Task, TaskStep};
use reflex_act::{Executor, RunContext, RunStatus};
use reflex_ax::EventChecker;
use reflex_types::{CancelToken, Checker, RequestRecord, SpeedMode, StepAction, Tier};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One word of the utterance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    /// The word.
    pub word: String,
    /// When it ends, in milliseconds from the start of speech.
    pub end_ms: u64,
}

/// One clause of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clause {
    /// Its steps.
    pub steps: Vec<TaskStep>,
}

impl Clause {
    /// True when any step is labeled irreversible.
    pub fn irreversible(&self) -> bool {
        self.steps.iter().any(|s| s.irreversible)
    }
}

/// One two-clause request for H13.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct H13Request {
    /// Unique name.
    pub name: String,
    /// The utterance.
    pub text: String,
    /// Its words with end times: the simulated partial transcript stream.
    pub words: Vec<Word>,
    /// Words of the first clause.
    pub first_clause_words: usize,
    /// The clauses, in spoken order.
    pub clauses: Vec<Clause>,
    /// The resolved request: what COMMIT runs, redundant steps dropped.
    pub resolved: Vec<TaskStep>,
    /// The goal predicate.
    pub goal: String,
    /// Start-state actions, as in a task.
    #[serde(default)]
    pub setup: Vec<StepAction>,
    /// True when the app is running at the start (no cold launch).
    #[serde(default)]
    pub app_running: bool,
    /// True when the request needs the tier 3 connection.
    #[serde(default)]
    pub needs_connection: bool,
}

/// The H13 request file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct H13File {
    /// The requests.
    pub requests: Vec<H13Request>,
}

/// The H13 file that ships with this crate.
pub const H13_REQUESTS: &str = include_str!("../tasks/h13.json");

impl H13File {
    /// Parses and checks an H13 file: two clauses, words in time order,
    /// a first clause shorter than the utterance, and valid steps and goal.
    pub fn parse(text: &str) -> Result<H13File, String> {
        let f: H13File = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for r in &f.requests {
            if r.clauses.len() != 2 {
                return Err(format!("{}: needs two clauses", r.name));
            }
            if r.first_clause_words == 0 || r.first_clause_words >= r.words.len() {
                return Err(format!("{}: first_clause_words out of range", r.name));
            }
            if r.words.windows(2).any(|w| w[0].end_ms > w[1].end_ms) {
                return Err(format!("{}: word times go backwards", r.name));
            }
            for steps in r.clauses.iter().map(|c| &c.steps).chain([&r.resolved]) {
                as_task(r, steps).validate().map_err(|e| e.to_string())?;
            }
        }
        Ok(f)
    }

    /// The file that ships with this crate.
    pub fn builtin() -> H13File {
        // Checked by a test; a broken built-in file is a build defect.
        Self::parse(H13_REQUESTS).expect("the built-in H13 file is valid")
    }
}

/// A list of steps of a request as a task, to reuse the routine builder.
fn as_task(r: &H13Request, steps: &[TaskStep]) -> Task {
    Task {
        name: r.name.clone(),
        app: fixture_app::APP_ID.into(),
        request: r.text.clone(),
        tiers: vec![Tier::Reflex],
        slots: Default::default(),
        setup: r.setup.clone(),
        options: Default::default(),
        steps: steps.to_vec(),
        routes: Vec::new(),
        goal: r.goal.clone(),
        verb: None,
        compound: true,
    }
}

/// Timing parameters of the simulated utterance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Timing {
    /// From a clause's last word ending to the matcher recognizing it.
    pub partial_latency: Duration,
    /// From the last word ending to the end-of-utterance signal.
    pub eou_delay: Duration,
    /// Every time in the file and the cost model is multiplied by this.
    pub scale: f64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            partial_latency: Duration::from_millis(150),
            eou_delay: Duration::from_millis(300),
            scale: 1.0,
        }
    }
}

impl Timing {
    fn ms(&self, ms: u64) -> Duration {
        Duration::from_secs_f64(ms as f64 / 1000.0 * self.scale)
    }

    fn d(&self, d: Duration) -> Duration {
        d.mul_f64(self.scale)
    }

    /// When clause 1 is recognized, from the start of speech.
    pub fn first_clause(&self, r: &H13Request) -> Duration {
        self.ms(r.words[r.first_clause_words - 1].end_ms) + self.d(self.partial_latency)
    }

    /// The end-of-utterance signal, from the start of speech.
    pub fn end_of_utterance(&self, r: &H13Request) -> Duration {
        self.ms(r.words.last().map_or(0, |w| w.end_ms)) + self.d(self.eou_delay)
    }
}

/// What to do at a moment of the utterance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionKind {
    /// Invisible preparation: hidden launch, connection.
    Prepare,
    /// Visible action on one clause.
    Act(usize),
    /// Visible action on the whole resolved request.
    Commit,
}

/// A decision and when it is taken, from the start of speech.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// When.
    pub at: Duration,
    /// What.
    pub kind: DecisionKind,
}

/// Turns a request's timeline into decisions. The real matcher implements
/// this later; [`PolicySource`] does now, from the file's timings.
pub trait DecisionSource {
    /// A short name for tables.
    fn name(&self) -> String;
    /// The decisions for one request, in any order.
    fn decisions(&self, request: &H13Request, timing: &Timing) -> Vec<Decision>;
}

/// The three policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Policy {
    /// PREPARE on clause 1, COMMIT at end of utterance.
    PrepareThenCommit,
    /// ACT on clause 1 when recognized, clause 2 at end of utterance.
    ActOnFirstMatch,
    /// COMMIT at end of utterance, nothing before.
    WaitThenStart,
}

impl Policy {
    /// All three, in table order.
    pub const ALL: [Policy; 3] = [
        Policy::PrepareThenCommit,
        Policy::ActOnFirstMatch,
        Policy::WaitThenStart,
    ];

    /// The policy's name.
    pub fn name(&self) -> &'static str {
        match self {
            Policy::PrepareThenCommit => "prepare-then-commit",
            Policy::ActOnFirstMatch => "act-on-first-match",
            Policy::WaitThenStart => "wait-then-start",
        }
    }
}

/// A [`DecisionSource`] that follows one policy on the file's timings.
#[derive(Debug, Clone, Copy)]
pub struct PolicySource(pub Policy);

impl DecisionSource for PolicySource {
    fn name(&self) -> String {
        self.0.name().into()
    }

    fn decisions(&self, r: &H13Request, timing: &Timing) -> Vec<Decision> {
        let first = timing.first_clause(r);
        let eou = timing.end_of_utterance(r);
        let at = |at, kind| Decision { at, kind };
        match self.0 {
            Policy::WaitThenStart => vec![at(eou, DecisionKind::Commit)],
            Policy::PrepareThenCommit => vec![
                at(first, DecisionKind::Prepare),
                at(eou, DecisionKind::Commit),
            ],
            Policy::ActOnFirstMatch => r
                .clauses
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    // Irreversible clauses always wait for the end.
                    let t = if i == 0 && !c.irreversible() {
                        first
                    } else {
                        eou
                    };
                    at(t, DecisionKind::Act(i))
                })
                .collect(),
        }
    }
}

/// One request under one policy.
#[derive(Debug, Clone, Serialize)]
pub struct H13Row {
    /// The request.
    pub request: String,
    /// The policy.
    pub policy: String,
    /// Time-to-done in microseconds from the end-of-utterance signal.
    pub time_to_done_us: Option<u64>,
    /// True when the goal held at the end.
    pub ok: bool,
    /// Visible steps that ran.
    pub steps_run: u32,
    /// True when a visible action happened before the end of the utterance.
    pub acted_before_end: bool,
}

/// One policy's summary.
#[derive(Debug, Clone, Serialize)]
pub struct PolicySummary {
    /// The policy.
    pub policy: String,
    /// Requests run.
    pub runs: usize,
    /// Requests that reached their goal.
    pub ok: usize,
    /// Time-to-done of the successful ones, microseconds.
    pub time_to_done: Option<Dist>,
    /// Mean visible steps per request.
    pub mean_steps: f64,
    /// Requests where something visible happened mid-utterance.
    pub acted_before_end: usize,
}

/// The H13 result.
#[derive(Debug, Clone, Serialize)]
pub struct H13Report {
    /// Every row.
    pub rows: Vec<H13Row>,
    /// Per policy, sorted by median time-to-done.
    pub policies: Vec<PolicySummary>,
    /// The cost model.
    pub cost: CostModel,
    /// The timing parameters.
    pub timing: Timing,
    /// The world's response delay per action (simulated app response).
    pub response_delay_ms: u64,
    /// True when prepare-then-commit's median is lower than both others'.
    pub h13_holds: bool,
    /// True when prepare-then-commit's median is not lower than
    /// wait-then-start's: the kill criterion.
    pub killed: bool,
}

/// Settings of an H13 run.
#[derive(Debug, Clone)]
pub struct H13Config {
    /// The cost model (unscaled; scaled by `timing.scale`).
    pub cost: CostModel,
    /// Utterance timing.
    pub timing: Timing,
    /// The world's response delay per action (unscaled).
    pub response_delay: Duration,
    /// Runs per request and policy.
    pub runs: u32,
    /// Check timeout of each step.
    pub check_timeout: Duration,
}

impl Default for H13Config {
    fn default() -> Self {
        H13Config {
            cost: CostModel {
                cold_launch: Duration::from_millis(800),
                connection: Duration::from_millis(300),
                per_rung: BTreeMap::new(),
            },
            timing: Timing::default(),
            response_delay: Duration::from_millis(30),
            runs: 1,
            check_timeout: Duration::from_secs(5),
        }
    }
}

fn scaled(cost: &CostModel, scale: f64) -> CostModel {
    CostModel {
        cold_launch: cost.cold_launch.mul_f64(scale),
        connection: cost.connection.mul_f64(scale),
        per_rung: cost
            .per_rung
            .iter()
            .map(|(r, d)| (*r, d.mul_f64(scale)))
            .collect(),
    }
}

/// What one visible action did: steps run, steps skipped, finished cleanly.
type Acted = (u32, u32, bool);

/// Runs a list of steps visibly as a one-route routine. With `goal`, the
/// routine carries the request's goal, so the executor skips what already
/// holds and checks the goal at the end (COMMIT); a single clause has no
/// goal of its own (ACT).
fn act(exec: &Executor, r: &H13Request, steps: &[TaskStep], id: &str, goal: bool) -> Acted {
    let mut routine = as_task(r, steps).routine();
    if !goal {
        routine.goal = None;
    }
    let ctx = RunContext::new(id, r.text.clone(), Tier::Reflex).with_app(fixture_app::app_id());
    let out = exec.run_routine(&routine, &Default::default(), &ctx, &CancelToken::new());
    let skipped = out.steps.iter().filter(|s| s.record.skipped).count() as u32;
    let run = out.steps.len() as u32 - skipped;
    (run, skipped, out.status == RunStatus::Done)
}

/// Runs one request with one decision source and returns its row.
pub fn run_one(
    r: &H13Request,
    source: &dyn DecisionSource,
    config: &H13Config,
    out: &Arc<JsonlRecorder>,
    run: u32,
) -> Result<H13Row, String> {
    let timing = config.timing;
    let target = FixtureTarget::new(config.response_delay.mul_f64(timing.scale));
    let env0 = target.prepare(&as_task(r, &r.resolved))?;
    let cost = Arc::new(CostSink::new(
        Arc::clone(&env0.sink),
        scaled(&config.cost, timing.scale),
        r.app_running,
        r.needs_connection,
    ));
    let env = Env {
        sink: cost.clone(),
        ..env0
    };
    let ctx = LineContext {
        bench: "h13".into(),
        task: Some(r.name.clone()),
        app: Some(fixture_app::APP_ID.into()),
        run: Some(run),
        backend: None,
        session: None,
        synthetic_upstream: false,
        target: Some(format!(
            "{} + {}",
            env.description,
            scaled(&config.cost, timing.scale).describe()
        )),
    };
    let exec = Arc::new(executor(
        &env,
        SpeedMode::Fast,
        config.check_timeout,
        Arc::new(crate::log::TaggedRecorder::new(Arc::clone(out), ctx.clone()).actions_only()),
    ));
    let goal = as_task(r, &r.resolved)
        .end_predicate()
        .map_err(|e| e.to_string())?;

    let mut decisions = source.decisions(r, &timing);
    decisions.sort_by_key(|d| d.at);
    let eou_at = timing.end_of_utterance(r);

    // Speech starts now. The goal watcher runs from here.
    let start = Instant::now();
    let unix0 = reflex_types::now_unix_ms();
    let (tx, rx) = mpsc::channel();
    let watch_cancel = CancelToken::new();
    {
        let (src, app, token, goal) = (
            Arc::clone(&env.source),
            env.app.clone(),
            watch_cancel.clone(),
            goal.clone(),
        );
        std::thread::spawn(move || {
            let outcome =
                EventChecker::new(src).wait_for(&app, &goal, Duration::from_secs(120), &token);
            let _ = tx.send(outcome.passed().then(Instant::now));
        });
    }

    // Visible work runs in one lane, in decision order.
    let mut lane: Option<JoinHandle<Acted>> = None;
    let mut acted_before_end = false;
    for d in decisions {
        let wait = (start + d.at).saturating_duration_since(Instant::now());
        std::thread::sleep(wait);
        let (steps, goal): (Vec<TaskStep>, bool) = match d.kind {
            DecisionKind::Prepare => {
                cost.prepare();
                continue;
            }
            DecisionKind::Act(i) => (r.clauses[i].steps.clone(), false),
            DecisionKind::Commit => (r.resolved.clone(), true),
        };
        if d.at < eou_at {
            acted_before_end = true;
        }
        let prev = lane.take();
        let (exec, req) = (Arc::clone(&exec), r.clone());
        let id = format!("h13-{}-{}-{run}", r.name, source.name());
        lane = Some(std::thread::spawn(move || {
            let (mut n, mut k, mut ok) = (0, 0, true);
            if let Some(p) = prev {
                let (pn, pk, pok) = p.join().unwrap_or((0, 0, false));
                n += pn;
                k += pk;
                ok &= pok;
            }
            let (sn, sk, sok) = act(&exec, &req, &steps, &id, goal);
            (n + sn, k + sk, ok && sok)
        }));
    }
    // The end-of-utterance moment, even when every decision came earlier.
    std::thread::sleep((start + eou_at).saturating_duration_since(Instant::now()));
    let eou = start + eou_at;
    let (steps_run, steps_skipped, clean) =
        lane.map_or((0, 0, true), |h| h.join().unwrap_or((0, 0, false)));
    let done = match rx.recv_timeout(config.check_timeout) {
        Ok(seen) => seen,
        Err(_) => {
            watch_cancel.cancel();
            rx.recv().ok().flatten()
        }
    };
    let ok = clean && done.is_some();
    let ttd = done
        .map(|t| u64::try_from(t.saturating_duration_since(eou).as_micros()).unwrap_or(u64::MAX));
    let eou_unix = unix0 + u64::try_from(eou_at.as_millis()).unwrap_or(0);
    out.write_or_count(&BenchLine::Request(RequestLine {
        ctx,
        source: RequestSource::Runner,
        time_to_done_us: ttd.filter(|_| ok),
        time_to_first_action_us: None,
        record: RequestRecord {
            request_id: format!("h13-{}-{}-{run}", r.name, source.name()),
            request: r.text.clone(),
            tier: Tier::Reflex,
            routine: None,
            app: Some(fixture_app::app_id()),
            route: Some(format!("policy/{}", source.name())),
            request_end_unix_ms: eou_unix,
            first_action_unix_ms: None,
            done_unix_ms: ttd.filter(|_| ok).map(|us| eou_unix + us / 1000),
            steps_run,
            steps_skipped,
            confirmations: 0,
            ok,
            source: None,
            dry_run: false,
            outcome: None,
        },
    }));
    Ok(H13Row {
        request: r.name.clone(),
        policy: source.name(),
        time_to_done_us: ttd.filter(|_| ok),
        ok,
        steps_run,
        acted_before_end,
    })
}

/// Runs every request under every policy.
pub fn run_h13(
    requests: &[H13Request],
    config: &H13Config,
    out: &Arc<JsonlRecorder>,
) -> Result<H13Report, String> {
    let sources: Vec<PolicySource> = Policy::ALL.iter().map(|p| PolicySource(*p)).collect();
    let mut rows = Vec::new();
    for run in 0..config.runs {
        for r in requests {
            for s in &sources {
                rows.push(run_one(r, s, config, out, run)?);
            }
        }
    }
    let mut policies: Vec<PolicySummary> = Policy::ALL
        .iter()
        .map(|p| {
            let mine: Vec<&H13Row> = rows.iter().filter(|r| r.policy == p.name()).collect();
            PolicySummary {
                policy: p.name().into(),
                runs: mine.len(),
                ok: mine.iter().filter(|r| r.ok).count(),
                time_to_done: Dist::of(mine.iter().filter_map(|r| r.time_to_done_us)),
                mean_steps: if mine.is_empty() {
                    0.0
                } else {
                    mine.iter().map(|r| f64::from(r.steps_run)).sum::<f64>() / mine.len() as f64
                },
                acted_before_end: mine.iter().filter(|r| r.acted_before_end).count(),
            }
        })
        .collect();
    let median = |name: &str| {
        policies
            .iter()
            .find(|p| p.policy == name)
            .and_then(|p| p.time_to_done.map(|d| d.p50))
    };
    let prep = median(Policy::PrepareThenCommit.name());
    let act = median(Policy::ActOnFirstMatch.name());
    let wait = median(Policy::WaitThenStart.name());
    let h13_holds = matches!((prep, act, wait), (Some(p), Some(a), Some(w)) if p < a && p < w);
    let killed = !matches!((prep, wait), (Some(p), Some(w)) if p < w);
    policies.sort_by_key(|p| p.time_to_done.map_or(u64::MAX, |d| d.p50));
    Ok(H13Report {
        rows,
        policies,
        cost: config.cost.clone(),
        timing: config.timing,
        response_delay_ms: u64::try_from(config.response_delay.as_millis()).unwrap_or(0),
        h13_holds,
        killed,
    })
}

/// The report as text.
pub fn render(r: &H13Report) -> String {
    use crate::stats::{legend, ms, ms_marked};
    let mut out = String::new();
    out.push_str(&format!(
        "Parameters: {}; response_delay={}ms per action; partial_latency={}ms; eou_delay={}ms; time scale x{}\n",
        r.cost.describe(),
        r.response_delay_ms,
        r.timing.partial_latency.as_millis(),
        r.timing.eou_delay.as_millis(),
        r.timing.scale
    ));
    out.push_str(
        "This measures the policy on a simulated cost model over the headless fixture, not a \
         real app. Times below are measured at the time scale shown.\n\n",
    );
    let mut t = Table::new([
        "policy",
        "ttd p50",
        "ttd p95",
        "n",
        "ok/runs",
        "ttd min",
        "ttd max",
        "mean steps",
        "acted mid-utterance",
    ]);
    for p in &r.policies {
        let d = p.time_to_done;
        t.row([
            p.policy.clone(),
            d.map_or("-".into(), |d| ms_marked(d.p50, d.p50_low_n)),
            d.map_or("-".into(), |d| ms_marked(d.p95, d.p95_low_n)),
            d.map_or("0".into(), |d| d.n.to_string()),
            format!("{}/{}", p.ok, p.runs),
            d.map_or("-".into(), |d| ms(d.min)),
            d.map_or("-".into(), |d| ms(d.max)),
            format!("{:.2}", p.mean_steps),
            p.acted_before_end.to_string(),
        ]);
    }
    out.push_str(
        "Time-to-done per policy (end-of-utterance signal to goal true), sorted by median\n",
    );
    out.push_str(&t.render());
    out.push_str(&format!(
        "H13 (prepare-then-commit median lower than both others): {}\n",
        if r.h13_holds {
            "holds"
        } else {
            "does not hold"
        }
    ));
    out.push_str(&format!(
        "Kill criterion (no gain over wait-then-start): {}\n",
        if r.killed {
            "MET - H13 is killed"
        } else {
            "not met"
        }
    ));
    out.push_str(&legend());
    out.push('\n');
    out
}
