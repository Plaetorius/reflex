//! The step engine and the ladder.
//!
//! One engine serves both entry points: [`run_routine`] walks the ladder and
//! feeds the committed route's steps to [`execute`]; [`run_step`] feeds it
//! one streamed tier 3 step.

use crate::{
    ExecError, Executor, RouteSkip, RouteUsed, RunContext, RunOutcome, RunStatus, SkipReason,
    StepOutcome, StepStatus,
};
use reflex_types::{
    ActError, ActionRecord, AppId, AxError, AxNode, AxTree, CancelToken, CheckKind, CheckOutcome,
    CheckRecord, Clocks, ConfirmationRecord, ExecMode, GateDecision, GateInput, Predicate, Routine,
    Rung, SlotValues, Step, StepAction, TemplateError, Verdict,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Marker that replaces typed text in descriptions and explanations.
const REDACTED: &str = "<redacted>";

/// Where one step sits and what it inherits from its caller.
struct StepCtx<'a> {
    ctx: &'a RunContext,
    app: Option<&'a AppId>,
    routine: Option<reflex_types::RoutineId>,
    index: usize,
    rung: Rung,
    /// Clocks measured upstream, copied into this step's record.
    upstream: Clocks,
    /// Whether to pace after this step.
    pace_after: bool,
}

/// A step with its placeholders filled.
struct Prepared {
    action: StepAction,
    predicate: Option<Predicate>,
}

fn prepare(step: &Step, slots: &SlotValues) -> Result<Prepared, ExecError> {
    let action = step.action.render(slots)?;
    let predicate = match step.predicate()? {
        Some(p) => Some(p.render(slots)?),
        None => None,
    };
    Ok(Prepared { action, predicate })
}

fn is_live(exec: &Executor) -> bool {
    exec.mode != ExecMode::DryRun
}

/// Live modes need the stop key and the accessibility permission.
fn preflight(exec: &Executor) -> Result<(), ExecError> {
    if !is_live(exec) {
        return Ok(());
    }
    if !exec.kill.can_monitor() {
        return Err(ActError::NoKillSwitch.into());
    }
    if !exec.source.trusted() {
        return Err(AxError::NotTrusted.into());
    }
    Ok(())
}

fn target_app(exec: &Executor, ctx: &RunContext, routine: Option<&Routine>) -> Option<AppId> {
    ctx.app
        .clone()
        .or_else(|| routine.and_then(|r| r.valid_for.as_ref().map(|v| v.app.clone())))
        .or_else(|| exec.source.frontmost().ok())
}

fn stop_requested(exec: &Executor, cancel: &CancelToken) -> bool {
    exec.kill.stop_requested() || cancel.is_cancelled()
}

/// In drive mode, waits while the user is active. Returns the time waited,
/// or `None` when a stop arrived while waiting.
fn wait_user_idle(exec: &Executor, cancel: &CancelToken) -> Option<Duration> {
    if exec.mode != ExecMode::Drive {
        return Some(Duration::ZERO);
    }
    let start = Instant::now();
    loop {
        if stop_requested(exec, cancel) {
            return None;
        }
        if !exec.kill.user_active_within(exec.config.user_idle_window) {
            return Some(start.elapsed());
        }
        thread::sleep(exec.config.poll);
    }
}

/// Sleeps up to `d`, waking early on a stop. Returns the time slept.
fn pause(exec: &Executor, cancel: &CancelToken, d: Duration) -> Duration {
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= d {
            return d;
        }
        if stop_requested(exec, cancel) {
            return elapsed;
        }
        thread::sleep(exec.config.poll.min(d - elapsed));
    }
}

/// Reads the target app's tree. In dry run only when the source is trusted.
fn observe(exec: &Executor, app: Option<&AppId>) -> Option<AxTree> {
    let app = app?;
    if !is_live(exec) && !exec.source.trusted() {
        return None;
    }
    exec.source.snapshot(app).ok()
}

fn role_is(node: &AxNode, roles: &[&str]) -> bool {
    let role = node.role.strip_prefix("AX").unwrap_or(&node.role);
    roles.iter().any(|r| role.eq_ignore_ascii_case(r))
}

fn is_text_input(node: &AxNode) -> bool {
    node.secure
        || role_is(
            node,
            &[
                "TextField",
                "TextArea",
                "SearchField",
                "ComboBox",
                "SecureTextField",
            ],
        )
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The row or item titled `label`: a list-like row first, any node second.
fn find_choice<'a>(root: &'a AxNode, label: &str) -> Option<&'a AxNode> {
    let titled = |n: &AxNode| n.title.as_deref().is_some_and(|t| same_text(t, label));
    let mut row = None;
    let mut any = None;
    root.walk(&mut |n| {
        if titled(n) {
            if row.is_none() && role_is(n, &["Row", "Cell", "MenuItem", "Outline", "ListItem"]) {
                row = Some(n);
            }
            if any.is_none() {
                any = Some(n);
            }
        }
    });
    row.or(any)
}

/// The element an action lands on, when the tree shows it.
fn target_node<'a>(tree: &'a AxTree, action: &StepAction) -> Option<&'a AxNode> {
    match action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. } => tree.root.find(s),
        StepAction::Type(_) | StepAction::Press(_) => tree.root.focused_node(),
        StepAction::Choose(label) => find_choice(&tree.root, label),
        StepAction::Call { .. }
        | StepAction::Open(_)
        | StepAction::Launch(_)
        | StepAction::Quit(_)
        | StepAction::Scroll { .. } => None,
    }
}

fn gate_input(step: &Step, action: &StepAction, node: Option<&AxNode>) -> GateInput {
    // A key press with focus in a text field may land on a default button
    // the tree does not name, so its label stays unknown.
    let label = match action {
        StepAction::Press(_) if node.is_some_and(is_text_input) => None,
        _ => node.and_then(|n| n.title.clone()),
    };
    GateInput {
        action: action.clone(),
        target_label: label,
        target_role: node.map(|n| n.role.clone()),
        target_secure: node.map(|n| n.secure),
        declared_risk: step.risk.clone(),
        advisory_score: None,
    }
}

/// A short plain sentence for a confirmation.
fn describe(
    action: &StepAction,
    node: Option<&AxNode>,
    redact: bool,
    app: Option<&AppId>,
) -> String {
    let name = |fallback: String| {
        node.and_then(|n| n.title.clone())
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("\"{t}\""))
            .unwrap_or(fallback)
    };
    let text = |t: &str| {
        if redact {
            REDACTED.to_owned()
        } else {
            format!("\"{t}\"")
        }
    };
    let mut s = match action {
        StepAction::Call { name: call, args } => {
            let args: Vec<String> = args.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("Call {call}({})", args.join(", "))
        }
        StepAction::Open(url) => format!("Open {url}"),
        StepAction::Launch(a) => format!("Launch {a}"),
        StepAction::Quit(a) => format!("Quit {a}"),
        StepAction::AxPress(sel) => format!("Press {}", name(format!("[{sel}]"))),
        StepAction::AxFocus(sel) => format!("Focus {}", name(format!("[{sel}]"))),
        StepAction::AxSet { target, value } => {
            format!("Set {} to {}", name(format!("[{target}]")), text(value))
        }
        StepAction::Press(chord) => match node.and_then(|n| n.title.clone()) {
            Some(t) => format!("Press {chord} in \"{t}\""),
            None => format!("Press {chord}"),
        },
        StepAction::Type(t) => format!(
            "Type {} into {}",
            text(t),
            name("the focused field".to_owned())
        ),
        StepAction::Choose(item) => format!("Choose \"{item}\""),
        StepAction::Scroll { direction, amount } => {
            format!("Scroll {direction:?} by {amount} lines").to_lowercase()
        }
        StepAction::Click(sel) => format!("Click {}", name(format!("[{sel}]"))),
    };
    if let Some(app) = app {
        s.push_str(&format!(" in {app}"));
    }
    s
}

/// Equal trees, ignoring the capture time.
fn same_state(before: Option<&AxTree>, fresh: Option<&AxTree>) -> bool {
    match (before, fresh) {
        (Some(a), Some(b)) => {
            let mut b = b.clone();
            b.captured_unix_ms = a.captured_unix_ms;
            *a == b
        }
        _ => false,
    }
}

/// Waits on the checker with a token that also fires on the stop key.
fn wait_check(
    exec: &Executor,
    app: &AppId,
    predicate: &Predicate,
    timeout: Duration,
    cancel: &CancelToken,
) -> CheckOutcome {
    let inner = CancelToken::new();
    let done = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (kill, outer, inner, done) = (
            Arc::clone(&exec.kill),
            cancel.clone(),
            inner.clone(),
            Arc::clone(&done),
        );
        let poll = exec.config.poll;
        thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if kill.stop_requested() || outer.is_cancelled() {
                    inner.cancel();
                    return;
                }
                thread::park_timeout(poll);
            }
        })
    };
    let outcome = exec.checker.wait_for(app, predicate, timeout, &inner);
    done.store(true, Ordering::SeqCst);
    // Not joined: the watcher ends on its own at the unpark, and joining
    // would add its wake-up time to every step.
    watcher.thread().unpark();
    outcome
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The outcome of one step while it is being built.
struct Draft<'a> {
    sc: &'a StepCtx<'a>,
    started: Instant,
    ts_unix_ms: u64,
    action: StepAction,
    redact: bool,
    gate: Option<GateDecision>,
    confirmation: Option<ConfirmationRecord>,
    clocks: Clocks,
    check: Option<CheckRecord>,
    retries: u32,
    deliveries: u32,
    before: Option<AxTree>,
    after: Option<AxTree>,
    passed_late: bool,
    check_timeout: Option<Duration>,
    user_pause: Duration,
    confirm_wait: Duration,
    pace: Duration,
    notes: Vec<String>,
    mode: ExecMode,
}

impl<'a> Draft<'a> {
    fn new(exec: &Executor, step: &Step, sc: &'a StepCtx<'a>) -> Self {
        let up = sc.upstream;
        Draft {
            sc,
            started: Instant::now(),
            ts_unix_ms: reflex_types::now_unix_ms(),
            action: step.action.clone(),
            // Until the target is known its secure state is unknown.
            redact: step.action.writes_text(),
            gate: None,
            confirmation: None,
            clocks: Clocks {
                connection_us: up.connection_us,
                observation_us: up.observation_us,
                transport_us: up.transport_us,
                inference_us: up.inference_us,
                ..Clocks::default()
            },
            check: None,
            retries: 0,
            deliveries: 0,
            before: None,
            after: None,
            passed_late: false,
            check_timeout: None,
            user_pause: Duration::ZERO,
            confirm_wait: Duration::ZERO,
            pace: Duration::ZERO,
            notes: Vec::new(),
            mode: exec.mode,
        }
    }

    /// Time since the engine took the step, without waits for the user.
    fn dispatch(&self) -> u64 {
        micros(
            self.started
                .elapsed()
                .saturating_sub(self.user_pause)
                .saturating_sub(self.confirm_wait),
        )
    }

    /// Replaces the typed text in `s` when the target is secure or unknown.
    fn scrub(&self, s: String) -> String {
        if !self.redact {
            return s;
        }
        match &self.action {
            StepAction::Type(t) | StepAction::AxSet { value: t, .. } if !t.is_empty() => {
                s.replace(t.as_str(), REDACTED)
            }
            _ => s,
        }
    }

    fn finish(self, status: StepStatus) -> StepOutcome {
        let ok = matches!(status, StepStatus::Done | StepStatus::DryRun);
        let error = match &status {
            StepStatus::Done | StepStatus::DryRun => None,
            StepStatus::NotConfirmed => Some("not confirmed".to_owned()),
            StepStatus::CheckFailed { explanation } => Some(explanation.clone()),
            StepStatus::Failed(e) => Some(self.scrub(e.to_string())),
            StepStatus::Stopped => Some(ActError::Stopped.to_string()),
        };
        let action = if self.redact && self.action.writes_text() {
            self.action.redacted()
        } else {
            self.action.clone()
        };
        let record = ActionRecord {
            request_id: self.sc.ctx.request_id.clone(),
            ts_unix_ms: self.ts_unix_ms,
            request: self.sc.ctx.request.clone(),
            tier: self.sc.ctx.tier,
            routine: self.sc.routine.clone(),
            step_index: self.sc.index,
            action,
            rung: self.sc.rung,
            mode: self.mode,
            clocks: self.clocks,
            check: self.check,
            gate: self.gate,
            confirmation: self.confirmation,
            retries: self.retries,
            usage: Default::default(),
            local_model_calls: 0,
            ok,
            error,
        };
        StepOutcome {
            status,
            record,
            before: self.before,
            after: self.after,
            deliveries: self.deliveries,
            passed_late: self.passed_late,
            check_timeout: self.check_timeout,
            user_pause: self.user_pause,
            confirm_wait: self.confirm_wait,
            pace: self.pace,
            notes: self.notes,
        }
    }
}

/// Runs one step through the whole engine. Does not record: the caller
/// decides whether the step counts (a route found not to exist does not).
fn execute(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    sc: &StepCtx<'_>,
    cancel: &CancelToken,
) -> StepOutcome {
    let mut d = Draft::new(exec, step, sc);

    // a. Stop, and in drive mode wait for the user to be idle.
    if stop_requested(exec, cancel) {
        return d.finish(StepStatus::Stopped);
    }
    match wait_user_idle(exec, cancel) {
        Some(p) => d.user_pause += p,
        None => return d.finish(StepStatus::Stopped),
    }

    // b. Render.
    let prepared = match prepare(step, slots) {
        Ok(p) => p,
        Err(e) => return d.finish(StepStatus::Failed(e)),
    };
    d.action = prepared.action.clone();

    // c. Observe.
    d.before = observe(exec, sc.app);
    let node = d
        .before
        .as_ref()
        .and_then(|t| target_node(t, &prepared.action));
    let input = gate_input(step, &prepared.action, node);
    d.redact = prepared.action.writes_text() && input.target_secure != Some(false);

    // d. Gate.
    let decision = exec.gate.assess(&input);
    d.gate = Some(decision.clone());
    if !is_live(exec) {
        return d.finish(StepStatus::DryRun);
    }
    if decision.verdict == Verdict::Confirm {
        let text = describe(&prepared.action, node, d.redact, sc.app);
        let asked = Instant::now();
        let approved = exec.confirmer.confirm(&text, &decision);
        d.confirm_wait = asked.elapsed();
        let ms = u64::try_from(d.confirm_wait.as_millis()).unwrap_or(u64::MAX);
        // A no that came at or after the countdown is the countdown running out.
        let timed_out = !approved && decision.countdown_ms > 0 && ms >= decision.countdown_ms;
        d.confirmation = Some(ConfirmationRecord {
            approved,
            answered_after_ms: (!timed_out).then_some(ms),
        });
        if !approved {
            return d.finish(StepStatus::NotConfirmed);
        }
    }

    // e. Deliver.
    let Some(app) = sc.app else {
        return d.finish(StepStatus::Failed(ExecError::NoTargetApp));
    };
    let background = exec.mode == ExecMode::Background;
    if let Some(status) = before_delivery(exec, cancel, &mut d) {
        return d.finish(status);
    }
    let delivered = exec.sink.perform(Some(app), &prepared.action, background);
    d.clocks.dispatch_us = Some(d.dispatch());
    if let Err(e) = delivered {
        return d.finish(StepStatus::Failed(e.into()));
    }
    d.deliveries += 1;

    // f. Check, and g. recover.
    let kind = step.check_kind();
    let status = match (kind, &prepared.predicate) {
        (CheckKind::Predicate, Some(predicate)) => {
            check_and_recover(exec, step, &prepared, predicate, app, cancel, &mut d)
        }
        _ => {
            if kind == CheckKind::Model {
                d.notes.push(
                    "check: model declared; this executor runs no model, so the step was not \
                     checked (counted as debt)"
                        .to_owned(),
                );
            }
            d.check = Some(CheckRecord {
                predicate: prepared
                    .predicate
                    .as_ref()
                    .map(|p| d.scrub(p.to_string()))
                    .unwrap_or_default(),
                kind,
                passed: false,
            });
            d.after = exec.source.snapshot(app).ok();
            StepStatus::Done
        }
    };

    // i. Pace.
    if status == StepStatus::Done && sc.pace_after {
        let wanted = exec.config.pauses.for_speed(exec.speed);
        if !wanted.is_zero() {
            d.pace = pause(exec, cancel, wanted);
        }
    }
    d.finish(status)
}

/// The last stop check and user-activity wait before input leaves.
fn before_delivery(exec: &Executor, cancel: &CancelToken, d: &mut Draft<'_>) -> Option<StepStatus> {
    if stop_requested(exec, cancel) {
        return Some(StepStatus::Stopped);
    }
    match wait_user_idle(exec, cancel) {
        Some(p) => {
            d.user_pause += p;
            None
        }
        None => Some(StepStatus::Stopped),
    }
}

/// Waits for the postcondition; on a timeout or error reads fresh state,
/// passes late, retries once when allowed (decision D17), or fails.
fn check_and_recover(
    exec: &Executor,
    step: &Step,
    prepared: &Prepared,
    predicate: &Predicate,
    app: &AppId,
    cancel: &CancelToken,
    d: &mut Draft<'_>,
) -> StepStatus {
    let timeout = step
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or(exec.config.check_timeout);
    d.check_timeout = Some(timeout);
    let record = |d: &Draft<'_>, passed: bool| CheckRecord {
        predicate: d.scrub(predicate.to_string()),
        kind: CheckKind::Predicate,
        passed,
    };
    let mut outcome = wait_check(exec, app, predicate, timeout, cancel);
    loop {
        let failure = match outcome {
            CheckOutcome::Passed {
                app_response,
                feedback,
            } => {
                d.clocks.app_response_us = Some(micros(app_response));
                d.clocks.feedback_us = Some(micros(feedback));
                d.check = Some(record(d, true));
                d.after = exec.source.snapshot(app).ok();
                return StepStatus::Done;
            }
            CheckOutcome::Cancelled => {
                d.check = Some(record(d, false));
                d.after = exec.source.snapshot(app).ok();
                return StepStatus::Stopped;
            }
            CheckOutcome::TimedOut => format!("timed out after {} ms", timeout.as_millis()),
            CheckOutcome::Error(e) => format!("the check failed: {e}"),
        };

        // Re-read fresh state.
        let fresh = exec.source.snapshot(app);
        let fresh_tree = fresh.as_ref().ok();
        if fresh_tree.is_some_and(|t| reflex_ax::eval(predicate, t)) {
            d.passed_late = true;
            d.notes.push(format!(
                "{failure}, but fresh state satisfies it: passed late"
            ));
            d.check = Some(record(d, true));
            d.after = fresh.ok();
            return StepStatus::Done;
        }

        let reversible = d.retries == 0
            && d.confirmation.is_none()
            && step.risk.is_none()
            && d.gate.as_ref().is_some_and(|g| g.verdict == Verdict::Allow);
        if reversible && same_state(d.before.as_ref(), fresh_tree) {
            d.retries = 1;
            d.notes.push(format!(
                "{failure} and the state did not change: retrying once"
            ));
            if let Some(status) = before_delivery(exec, cancel, d) {
                d.check = Some(record(d, false));
                d.after = fresh.ok();
                return status;
            }
            let background = exec.mode == ExecMode::Background;
            if let Err(e) = exec.sink.perform(Some(app), &prepared.action, background) {
                d.check = Some(record(d, false));
                d.after = fresh.ok();
                return StepStatus::Failed(e.into());
            }
            d.deliveries += 1;
            outcome = wait_check(exec, app, predicate, timeout, cancel);
            continue;
        }

        let seen = match &fresh {
            Ok(tree) => reflex_ax::explain(predicate, tree),
            Err(e) => format!("expected {predicate}; the tree could not be read: {e}"),
        };
        let explanation = d.scrub(format!("{failure}: {seen}"));
        d.check = Some(record(d, false));
        d.after = fresh.ok();
        return StepStatus::CheckFailed { explanation };
    }
}

fn send(exec: &Executor, record: &ActionRecord) {
    if let Some(r) = &exec.recorder {
        r.record(record);
    }
}

/// Why a route does not exist because of its slot values, if it does not.
fn missing_slot(steps: &[Step], slots: &SlotValues) -> Option<String> {
    let missing = |e: TemplateError| match e {
        TemplateError::MissingSlot(_) | TemplateError::MissingField { .. } => Some(e.to_string()),
        _ => None,
    };
    for step in steps {
        if let Err(e) = step.action.render(slots) {
            if let Some(reason) = missing(e) {
                return Some(reason);
            }
        }
        if let Ok(Some(p)) = step.predicate() {
            if let Err(e) = p.render(slots) {
                if let Some(reason) = missing(e) {
                    return Some(reason);
                }
            }
        }
    }
    None
}

fn finish_run(mut out: RunOutcome, status: RunStatus, start: Instant) -> RunOutcome {
    let (escalate, demote) = match &status {
        RunStatus::Done | RunStatus::DryRun | RunStatus::NotConfirmed | RunStatus::Stopped => {
            (false, false)
        }
        RunStatus::CheckFailed { .. } => (true, true),
        RunStatus::NoRoute => (true, false),
        RunStatus::Failed(e) if e.is_refusal() => (false, false),
        // The routine addresses an element that is not there: it is stale.
        RunStatus::Failed(ExecError::Act(ActError::NotFound(_))) => (true, true),
        RunStatus::Failed(_) => (true, false),
    };
    out.status = status;
    out.escalate = escalate;
    out.demote = demote;
    out.elapsed = start.elapsed();
    out.count_debt();
    out
}

pub(crate) fn run_routine(
    exec: &Executor,
    routine: &Routine,
    slots: &SlotValues,
    ctx: &RunContext,
    cancel: &CancelToken,
) -> RunOutcome {
    let start = Instant::now();
    let out = RunOutcome {
        status: RunStatus::Done,
        route: None,
        skipped: Vec::new(),
        steps: Vec::new(),
        elapsed: Duration::ZERO,
        escalate: false,
        demote: false,
        unchecked: 0,
        model_checked: 0,
    };
    let fatal: Vec<String> = routine
        .validate()
        .into_iter()
        .filter(|i| i.fatal)
        .map(|i| i.message)
        .collect();
    if !fatal.is_empty() {
        return finish_run(
            out,
            RunStatus::Failed(ExecError::InvalidRoutine(fatal)),
            start,
        );
    }
    if let Err(e) = preflight(exec) {
        return finish_run(out, RunStatus::Failed(e), start);
    }
    let app = target_app(exec, ctx, Some(routine));
    if is_live(exec) && app.is_none() {
        return finish_run(out, RunStatus::Failed(ExecError::NoTargetApp), start);
    }
    let routine_id = ctx.routine.clone().or_else(|| Some(routine.id.clone()));
    let mut out = out;
    let mut upstream = Some(ctx.upstream);

    'routes: for route in routine.routes_by_rung() {
        let index = routine
            .routes
            .iter()
            .position(|r| std::ptr::eq(r, route))
            .unwrap_or_default();
        let rung = route.rung();
        let steps = route.steps();
        if let Some(reason) = missing_slot(&steps, slots) {
            out.skipped.push(RouteSkip {
                index,
                rung,
                reason: SkipReason::MissingSlot(reason),
                confirmation: None,
            });
            continue;
        }
        let last = steps.len().saturating_sub(1);
        for (i, step) in steps.iter().enumerate() {
            let sc = StepCtx {
                ctx,
                app: app.as_ref(),
                routine: routine_id.clone(),
                index: i,
                rung,
                upstream: upstream.unwrap_or_default(),
                pace_after: i < last,
            };
            let outcome = execute(exec, step, slots, &sc, cancel);
            if i == 0 {
                if let StepStatus::Failed(ExecError::Act(ActError::Unsupported(why))) =
                    &outcome.status
                {
                    // The route's first action had no effect: the route does
                    // not exist. Nothing was delivered, so falling through
                    // repeats nothing.
                    out.skipped.push(RouteSkip {
                        index,
                        rung,
                        reason: SkipReason::Unsupported(why.clone()),
                        confirmation: outcome.record.confirmation.clone(),
                    });
                    continue 'routes;
                }
            }
            out.route = Some(RouteUsed { index, rung });
            send(exec, &outcome.record);
            upstream = None;
            let status = outcome.status.clone();
            out.steps.push(outcome);
            let end = match status {
                StepStatus::Done | StepStatus::DryRun => continue,
                StepStatus::NotConfirmed => RunStatus::NotConfirmed,
                StepStatus::CheckFailed { explanation } => RunStatus::CheckFailed { explanation },
                StepStatus::Failed(e) => RunStatus::Failed(e),
                StepStatus::Stopped => RunStatus::Stopped,
            };
            return finish_run(out, end, start);
        }
        let end = if is_live(exec) {
            RunStatus::Done
        } else {
            RunStatus::DryRun
        };
        return finish_run(out, end, start);
    }
    finish_run(out, RunStatus::NoRoute, start)
}

pub(crate) fn run_step(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    ctx: &RunContext,
    index: usize,
    cancel: &CancelToken,
) -> StepOutcome {
    let app = target_app(exec, ctx, None);
    let sc = StepCtx {
        ctx,
        app: app.as_ref(),
        routine: ctx.routine.clone(),
        index,
        rung: step.action.rung(),
        upstream: ctx.upstream,
        pace_after: true,
    };
    let refusal = preflight(exec)
        .err()
        .or_else(|| (is_live(exec) && app.is_none()).then_some(ExecError::NoTargetApp));
    if let Some(e) = refusal {
        // Nothing was attempted, so nothing is recorded.
        return Draft::new(exec, step, &sc).finish(StepStatus::Failed(e));
    }
    let outcome = execute(exec, step, slots, &sc, cancel);
    send(exec, &outcome.record);
    outcome
}
