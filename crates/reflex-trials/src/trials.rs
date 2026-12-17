//! Phase 2: trial routines run through the real executor.
//!
//! Platform-neutral: it takes an [`Executor`] and an [`AxSource`], so the
//! default tests run it against the headless fixture, and the `act`
//! command against `MacInput`/`MacAx`. Each route of a trial routine is run
//! on its own (the routine is cut down to that route), so every route gets
//! its own runs and numbers.
//!
//! What a [`RunResult`] keeps: kinds, counts, durations, the gate's rule
//! names, and our own action kinds. Never an error message or a check
//! explanation (they may quote on-screen text), never a tree.

use crate::apps::{self, AppSpec};
use crate::confirm::{Approval, Asked, TrialConfirmer};
use crate::observe::ax_error_kind;
use crate::shape::modal_count;
use crate::stats::Summary;
use reflex_act::{ExecError, Executor, RunContext, RunStatus, StepOutcome, StepStatus};
use reflex_ax::proven;
use reflex_store::{parse_yaml_file_with_trust, Trust, YamlDoc};
use reflex_types::{
    now_unix_ms, ActError, AppId, AxSource, AxTree, CancelToken, Predicate, Route, Routine,
    SlotValue, SlotValues, Step, StepAction, Tier, Verdict,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The prefix of every line a trial writes. Trial artifacts are found by it.
pub const MARK: &str = "Reflex trial";

/// One trial file and what the runner needs around it.
#[derive(Debug, Clone, Copy)]
pub struct TrialFile {
    /// The app.
    pub app: AppSpec,
    /// File name under `trials/`.
    pub file: &'static str,
    /// A predicate that must be false before a run starts. When it holds,
    /// amendment 2 would skip the new-thing step and the typing would land
    /// in something that existed before; the run is refused instead.
    pub guard: Option<&'static str>,
    /// Confirmations the trial may approve. Empty: every confirmation is
    /// declined and reported.
    pub approvals: &'static [Approval],
}

/// The trials, in run order.
pub const TRIALS: [TrialFile; 4] = [
    TrialFile {
        app: apps::FIXTURE,
        file: "fixture.yaml",
        guard: None,
        approvals: &[],
    },
    TrialFile {
        app: apps::NOTES,
        file: "notes.yaml",
        guard: Some(r#"focused(role=TextArea) && !(focused.value contains "Reflex trial")"#),
        approvals: &[],
    },
    TrialFile {
        app: apps::OBSIDIAN,
        file: "obsidian.yaml",
        guard: Some(
            r#"window.title starts_with "Untitled" && !(focused.value contains "Reflex trial")"#,
        ),
        approvals: &[],
    },
    TrialFile {
        app: apps::CALENDAR,
        file: "calendar.yaml",
        guard: None,
        approvals: &[],
    },
];

/// The trial for an app key.
pub fn trial_for(key: &str) -> Option<TrialFile> {
    TRIALS.iter().copied().find(|t| t.app.key == key)
}

/// `crates/reflex-trials/trials`.
pub fn trials_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("trials")
}

/// Loads a trial file with reflex-store's parser, as a bundled file (it
/// ships in this repository). Returns the routines and the number of
/// warnings. Errors are reported by file name only.
pub fn load(t: &TrialFile) -> Result<(Vec<Routine>, usize), String> {
    load_path(&trials_dir().join(t.file), t.file)
}

/// Runner-only keys of a trial routine, which reflex-store's typed parser
/// ignores: `before` (a step that puts the app in a state where the goal
/// does not hold, run through the same executor before every run) and
/// `poll` (predicates whose first-true time is measured during a run).
#[derive(Debug, Clone, Default)]
pub struct RunnerExtras {
    /// The steps run before each run; the last one's check is their goal.
    pub before: Vec<Step>,
    /// Steps run after each run (to leave the app as it was, such as
    /// Escape for a palette the routine leaves open). Reported, not timed.
    pub after: Vec<Step>,
    /// The routine is meant to leave a sheet or dialog open: a new one is
    /// not a stop.
    pub expect_modal: bool,
    /// Predicate texts polled every 50 ms.
    pub poll: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(Box<Step>),
    Many(Vec<Step>),
}

impl OneOrMany {
    fn steps(self) -> Vec<Step> {
        match self {
            OneOrMany::One(s) => vec![*s],
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Deserialize)]
struct ExtraDoc {
    id: String,
    #[serde(default)]
    before: Option<OneOrMany>,
    #[serde(default)]
    after: Option<OneOrMany>,
    #[serde(default)]
    expect_modal: bool,
    #[serde(default)]
    poll: Vec<String>,
}

/// A map file's routines: `maps/<key>.yaml`. The map writes
/// `frontmost(<key>)`, which the product resolves through the map; this
/// runner reads trees under the bundle id, so the text is rewritten to
/// `frontmost(<bundle id>)` first.
pub fn load_map(key: &str, bundle_id: &str) -> Result<(Vec<Routine>, usize), String> {
    let file = format!("{key}.yaml");
    let text = std::fs::read_to_string(maps_dir().join(&file))
        .map_err(|e| format!("{file}: {}", e.kind()))?;
    let text = text.replace(
        &format!("frontmost({key})"),
        &format!("frontmost({bundle_id})"),
    );
    let mut routines = match reflex_store::parse_yaml(&text).map_err(|e| format!("{file}: {e}"))? {
        YamlDoc::Routines(rs) => rs,
        YamlDoc::Map(m) => m.routines,
    };
    // The executor runs an `active` routine only once it has earned
    // promotion in use; a trial re-checks candidates, so every routine
    // runs as `shadow` here.
    for r in &mut routines {
        r.status = reflex_types::Status::Shadow;
    }
    Ok((routines, 0))
}

/// `maps/` at the workspace root.
pub fn maps_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../maps")
}

fn load_path(path: &std::path::Path, label: &str) -> Result<(Vec<Routine>, usize), String> {
    let parsed = parse_yaml_file_with_trust(path, Trust::Bundled).map_err(|errs| {
        let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
        format!("{label}: {}", msgs.join("; "))
    })?;
    let routines = match parsed.doc {
        YamlDoc::Routines(rs) => rs,
        YamlDoc::Map(m) => m.routines,
    };
    Ok((routines, parsed.warnings.len()))
}

/// Reads the runner-only keys of every routine in a trial file, by
/// routine id.
pub fn load_extras(t: &TrialFile) -> Result<BTreeMap<String, RunnerExtras>, String> {
    load_extras_file(t.file)
}

/// Reads runner-only keys from `trials/<file>` (a list of `{id, before,
/// after, expect_modal, poll}`), by routine id.
pub fn load_extras_file(file: &str) -> Result<BTreeMap<String, RunnerExtras>, String> {
    let path = trials_dir().join(file);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {}", e.kind()))?;
    extras_from_str(&text, file)
}

fn extras_from_str(text: &str, file: &str) -> Result<BTreeMap<String, RunnerExtras>, String> {
    let t = TrialFileName(file);
    let docs: Vec<ExtraDoc> =
        serde_yaml_ng::from_str(text).map_err(|e| format!("{}: {e}", t.file()))?;
    let mut out = BTreeMap::new();
    for d in docs {
        for p in &d.poll {
            p.parse::<Predicate>()
                .map_err(|e| format!("{}: {}: poll: {e}", t.file(), d.id))?;
        }
        let before = d.before.map(OneOrMany::steps).unwrap_or_default();
        let after = d.after.map(OneOrMany::steps).unwrap_or_default();
        for b in before.iter().chain(&after) {
            b.predicate()
                .map_err(|e| format!("{}: {}: before/after: {e}", t.file(), d.id))?;
        }
        out.insert(
            d.id,
            RunnerExtras {
                before,
                after,
                expect_modal: d.expect_modal,
                poll: d.poll,
            },
        );
    }
    Ok(out)
}

struct TrialFileName<'a>(&'a str);

impl TrialFileName<'_> {
    fn file(&self) -> &str {
        self.0
    }
}

/// The routine with only route `index`.
pub fn single_route(r: &Routine, index: usize) -> Routine {
    let mut one = r.clone();
    one.routes = vec![r.routes[index].clone()];
    one
}

/// A short name of a route: its kind and what it does first after
/// bringing the app forward.
pub fn route_label(r: &Routine, index: usize) -> String {
    let route = &r.routes[index];
    let key = r.route_key(index).unwrap_or_default();
    let steps = route.steps();
    let core: Vec<String> = steps
        .iter()
        .filter(|s| !matches!(s.action, StepAction::Launch(_)))
        .map(|s| action_kind(&s.action))
        .collect();
    if core.is_empty() {
        format!("{key} launch")
    } else {
        format!("{key} {}", core.join(" > "))
    }
}

/// Our own description of an action template: its kind and, for keys and
/// element actions, the chord or the role. Never typed text.
pub fn action_kind(a: &StepAction) -> String {
    match a {
        StepAction::Call { .. } => "call".into(),
        StepAction::Open(_) => "open".into(),
        StepAction::Launch(_) => "launch".into(),
        StepAction::Quit(_) => "quit".into(),
        StepAction::AxPress(s) => match &s.identifier {
            Some(id) => format!("ax_press({}#{id})", s.role.as_deref().unwrap_or("?")),
            None => format!("ax_press({})", s.role.as_deref().unwrap_or("?")),
        },
        StepAction::AxFocus(s) => format!("ax_focus({})", s.role.as_deref().unwrap_or("id")),
        StepAction::AxSet { target, .. } => {
            format!("ax_set({})", target.role.as_deref().unwrap_or("id"))
        }
        StepAction::Press(k) => format!("press({k})"),
        StepAction::Type(_) => "type".into(),
        StepAction::Choose(_) => "choose".into(),
        StepAction::Scroll { .. } => "scroll".into(),
        StepAction::Click(_) => "click".into(),
        StepAction::PointerClick { .. } => "pointer_click".into(),
        StepAction::Drag { .. } => "drag".into(),
        StepAction::Stroke { .. } => "stroke".into(),
    }
}

/// An executor error as a kind word.
pub fn exec_error_kind(e: &ExecError) -> String {
    match e {
        ExecError::Act(a) => format!("act:{}", act_kind(a)),
        ExecError::Ax(a) => format!("ax:{}", ax_error_kind(a)),
        ExecError::Render(_) => "render".into(),
        ExecError::Predicate(_) => "predicate".into(),
        ExecError::InvalidRoutine(_) => "invalid_routine".into(),
        ExecError::NotFrontmost(_) => "not_frontmost".into(),
        ExecError::NoTargetApp => "no_target_app".into(),
        #[allow(unreachable_patterns)]
        _ => "other".into(),
    }
}

fn act_kind(e: &ActError) -> &'static str {
    match e {
        ActError::Unsupported(_) => "unsupported",
        ActError::NotFound(_) => "not_found",
        ActError::Invalid(_) => "invalid",
        ActError::Stopped => "stopped",
        ActError::NotConfirmed(_) => "not_confirmed",
        ActError::NoKillSwitch => "no_kill_switch",
        ActError::Platform(_) => "platform",
    }
}

fn step_status_kind(s: &StepStatus) -> String {
    match s {
        StepStatus::Done => "done".into(),
        StepStatus::DryRun => "dry_run".into(),
        StepStatus::NotConfirmed => "not_confirmed".into(),
        StepStatus::CheckFailed { .. } => "check_failed".into(),
        StepStatus::Failed(e) => format!("failed:{}", exec_error_kind(e)),
        StepStatus::Stopped => "stopped".into(),
        StepStatus::Skipped => "skipped".into(),
        #[allow(unreachable_patterns)]
        _ => "other".into(),
    }
}

fn run_status_kind(s: &RunStatus) -> String {
    match s {
        RunStatus::Done => "done".into(),
        RunStatus::DryRun => "dry_run".into(),
        RunStatus::NotConfirmed => "not_confirmed".into(),
        RunStatus::CheckFailed { .. } => "check_failed".into(),
        RunStatus::Failed(e) => format!("failed:{}", exec_error_kind(e)),
        RunStatus::Stopped => "stopped".into(),
        RunStatus::NoRoute => "no_route".into(),
        RunStatus::DeliveredGoalUnverified { .. } => "delivered_goal_unverified".into(),
        RunStatus::GoalNotReached { .. } => "goal_not_reached".into(),
        #[allow(unreachable_patterns)]
        _ => "other".into(),
    }
}

/// One step of one run, shape only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepResult {
    /// Position in the route.
    pub index: usize,
    /// Our action kind ([`action_kind`]).
    pub action: String,
    /// How it ended, as a kind.
    pub status: String,
    /// Times the sink accepted it.
    pub deliveries: u32,
    /// Retries after a failed check.
    pub retries: u32,
    /// The check timed out but fresh state passed: the event never came.
    pub passed_late: bool,
    /// Gate re-runs because the state changed before delivery.
    pub regates: u32,
    /// The gate's verdict.
    pub gate: Option<String>,
    /// The gate's rule names.
    pub gate_reasons: Vec<String>,
    /// A confirmation was asked, and whether it was approved.
    pub confirmation: Option<bool>,
    /// Dispatch, ms.
    pub dispatch_ms: Option<f64>,
    /// App response (send to the event that made the check true), ms.
    pub app_response_ms: Option<f64>,
    /// Feedback (that event to the verdict), ms.
    pub feedback_ms: Option<f64>,
}

/// What the `before` step did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BeforeResult {
    /// Our action kind.
    pub action: String,
    /// How it ended, as a kind.
    pub status: String,
    /// Its wall time, ms.
    pub elapsed_ms: u64,
}

/// One run of one route.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunResult {
    /// App key.
    pub app: String,
    /// Routine id (ours).
    pub routine: String,
    /// Route label ([`route_label`]).
    pub route: String,
    /// Execution mode.
    pub mode: String,
    /// Run number from 1.
    pub run: usize,
    /// How the run ended, as a kind.
    pub status: String,
    /// The goal held at the end.
    pub ok: bool,
    /// End of request to goal true, ms.
    pub time_to_done_ms: Option<u64>,
    /// End of request to first delivery, ms.
    pub time_to_first_action_ms: Option<u64>,
    /// Wall time of the run, ms.
    pub elapsed_ms: u64,
    /// Steps run.
    pub steps_run: u32,
    /// Steps skipped as already satisfied.
    pub steps_skipped: u32,
    /// Confirmations asked (the gate said Confirm in a live mode).
    pub confirmations: Vec<Asked>,
    /// Every step.
    pub steps: Vec<StepResult>,
    /// The marked line this run typed (the trial's own text,
    /// `Reflex trial <13 digits>`): cleanup looks for exactly this.
    pub marker: String,
    /// Marker-shaped slot values given on the command line (a note this
    /// run's setup created); cleanup matches them too.
    pub extra_markers: Vec<String>,
    /// The `after` steps' result, when the routine has some.
    pub after: Option<BeforeResult>,
    /// When the run started, Unix ms. Cleanup only touches files created
    /// after the first run's start.
    pub started_unix_ms: u64,
    /// Where the trial's line was found afterwards: `focused`, `title`,
    /// `elsewhere`, `none`, or `-` when not looked for.
    pub line_found: String,
    /// Role and subrole of the focused node afterwards (shape only).
    pub focused_after: Option<String>,
    /// The `before` step, when the routine has one. Never part of the
    /// run's time-to-done.
    pub before: Option<BeforeResult>,
    /// For each polled predicate: milliseconds from the delivery of the
    /// run's last step to the first poll that read it true; `None` when it
    /// never did within the poll window.
    pub first_true_ms: Vec<(String, Option<i64>)>,
    /// Polls taken during the run.
    pub polls: usize,
    /// The run was refused before acting, and why (a kind).
    pub refused: Option<String>,
    /// Something unexpected appeared afterwards: the runner stops.
    pub unexpected: Option<String>,
}

impl RunResult {
    /// Retries over all steps.
    pub fn retries(&self) -> u32 {
        self.steps.iter().map(|s| s.retries).sum()
    }
}

fn ms(us: Option<u64>) -> Option<f64> {
    us.map(|u| u as f64 / 1000.0)
}

fn step_result(o: &StepOutcome, template: Option<&StepAction>) -> StepResult {
    let r = &o.record;
    StepResult {
        index: r.step_index,
        action: template
            .map(action_kind)
            .unwrap_or_else(|| action_kind(&r.action)),
        status: step_status_kind(&o.status),
        deliveries: o.deliveries,
        retries: r.retries,
        passed_late: o.passed_late,
        regates: o.regates,
        gate: r.gate.as_ref().map(|g| {
            match g.verdict {
                Verdict::Allow => "allow",
                Verdict::Confirm => "confirm",
            }
            .to_owned()
        }),
        gate_reasons: r
            .gate
            .as_ref()
            .map(|g| {
                g.reasons
                    .iter()
                    .map(|x| crate::confirm::clean_reason(x))
                    .collect()
            })
            .unwrap_or_default(),
        confirmation: r.confirmation.as_ref().map(|c| c.approved),
        dispatch_ms: ms(r.clocks.dispatch_us),
        app_response_ms: ms(r.clocks.app_response_us),
        feedback_ms: ms(r.clocks.feedback_us),
    }
}

/// Where `line` shows in `tree`. Only our own text is searched for.
pub fn where_is(tree: &AxTree, line: &str) -> &'static str {
    let has = |t: &Option<String>| t.as_deref().is_some_and(|t| t.contains(line));
    if tree.root.focused_node().is_some_and(|n| has(&n.value)) {
        return "focused";
    }
    if has(&tree.window_title) {
        return "title";
    }
    let mut found = false;
    tree.root
        .walk(&mut |n| found |= has(&n.value) || has(&n.title));
    if found {
        "elsewhere"
    } else {
        "none"
    }
}

/// What one run needs.
pub struct RunSpec<'a> {
    /// The trial.
    pub trial: &'a TrialFile,
    /// The full routine (the route is cut out of it).
    pub routine: &'a Routine,
    /// Which route.
    pub route: usize,
    /// Run number from 1.
    pub run: usize,
    /// The app id the source and the executor use.
    pub app: AppId,
    /// The app that was frontmost before the trial started.
    pub front_before: Option<AppId>,
    /// Runner-only keys of the routine.
    pub extras: RunnerExtras,
    /// Slot values given on the command line; every other slot of the
    /// routine gets this run's marker line.
    pub slots: Vec<(String, String)>,
    /// Apply the trial's guard (trial files); map runs do not.
    pub guard: bool,
}

/// Runs one route once: guard, executor, then a look for the unexpected.
pub fn run_once(
    exec: &Executor,
    source: &dyn AxSource,
    confirmer: &TrialConfirmer,
    spec: &RunSpec<'_>,
) -> RunResult {
    let routine = single_route(spec.routine, spec.route);
    let started_unix_ms = now_unix_ms();
    let line = format!("{MARK} {started_unix_ms}");
    let live = exec.mode() != reflex_types::ExecMode::DryRun;
    let mut result = RunResult {
        app: spec.trial.app.key.to_owned(),
        routine: spec.routine.id.as_str().to_owned(),
        route: route_label(spec.routine, spec.route),
        mode: format!("{:?}", exec.mode()).to_lowercase(),
        run: spec.run,
        status: "not_run".into(),
        ok: false,
        time_to_done_ms: None,
        time_to_first_action_ms: None,
        elapsed_ms: 0,
        steps_run: 0,
        steps_skipped: 0,
        confirmations: Vec::new(),
        steps: Vec::new(),
        line_found: "-".into(),
        marker: line.clone(),
        extra_markers: Vec::new(),
        after: None,
        started_unix_ms,
        focused_after: None,
        before: None,
        first_true_ms: Vec::new(),
        polls: 0,
        refused: None,
        unexpected: None,
    };
    let before = source.snapshot(&spec.app).ok();
    if let (Some(g), Some(t), true) = (spec.trial.guard, &before, spec.guard) {
        if g.parse::<Predicate>().is_ok_and(|p| proven(&p, t)) {
            result.refused = Some("guard_holds_new_step_would_be_skipped".into());
            return result;
        }
    }
    let mut before = before;
    let lead = spec.routine.routes[spec.route]
        .steps()
        .first()
        .filter(|s| matches!(s.action, StepAction::Launch(_)))
        .cloned();
    if !spec.extras.before.is_empty() {
        let b = run_before(exec, lead.clone(), &spec.extras.before, &spec.app);
        let failed = b.status != "done" && b.status != "dry_run";
        result.before = Some(b);
        if failed {
            result.refused = Some("before_failed".into());
            return result;
        }
        before = source.snapshot(&spec.app).ok();
        // A route with an `always` step acts even when the goal holds; the
        // "nothing delivered" check below covers it.
        let has_always = spec.routine.routes[spec.route]
            .steps()
            .iter()
            .any(|s| s.always);
        let goal_holds = live
            && !has_always
            && spec
                .routine
                .goal_predicate()
                .and_then(Result::ok)
                .zip(before.as_ref())
                .is_some_and(|(g, t)| proven(&g, t));
        if goal_holds {
            result.refused = Some("not_exercised_goal_holds_after_before".into());
            return result;
        }
    }
    let modal_before = before.as_ref().map(modal_count).unwrap_or(0);
    let windows_before = before.as_ref().map(window_count);
    let polled: Vec<(String, Predicate)> = spec
        .extras
        .poll
        .iter()
        .filter_map(|t| {
            t.replace("{line}", &line)
                .parse()
                .ok()
                .map(|p| (t.clone(), p))
        })
        .collect();

    let mut slots: SlotValues = [("line".to_owned(), SlotValue::Text(line.clone()))].into();
    for name in routine.slots.keys() {
        let v = spec
            .slots
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| line.clone());
        if crate::cleanup::is_marker(&v) && v != line {
            result.extra_markers.push(v.clone());
        }
        slots.insert(name.clone(), SlotValue::Text(v));
    }
    let ctx = RunContext::new(
        format!("{}-{}-{}", routine.id, spec.route, spec.run),
        format!("trial {} route {}", routine.id, spec.route),
        Tier::Reflex,
    )
    .with_app(spec.app.clone())
    .with_routine(routine.id.clone())
    .with_request_end(now_unix_ms());
    let done = AtomicBool::new(false);
    let (outcome, polls) = std::thread::scope(|scope| {
        let poller = (live && !polled.is_empty())
            .then(|| scope.spawn(|| poll_until(source, &spec.app, &polled, &done)));
        let outcome = exec.run_routine(&routine, &slots, &ctx, &CancelToken::new());
        done.store(true, Ordering::SeqCst);
        let polls = poller.and_then(|h| h.join().ok());
        (outcome, polls)
    });
    if let Some((firsts, n)) = polls {
        let delivered = outcome
            .steps
            .iter()
            .rev()
            .find_map(|s| s.delivered_unix_ms)
            .map(|t| t as i64);
        result.polls = n;
        result.first_true_ms = polled
            .iter()
            .zip(firsts)
            .map(|((text, _), first)| {
                let at = first.zip(delivered).map(|(f, d)| f as i64 - d);
                (text.clone(), at)
            })
            .collect();
    }

    let templates = routine.routes[0].steps();
    result.status = run_status_kind(&outcome.status);
    result.elapsed_ms = outcome.elapsed.as_millis() as u64;
    result.steps = outcome
        .steps
        .iter()
        .map(|o| step_result(o, templates.get(o.record.step_index).map(|s| &s.action)))
        .collect();
    result.confirmations = confirmer.take();
    if let Some(req) = &outcome.request {
        result.ok = req.ok;
        result.time_to_done_ms = req.time_to_done_ms();
        result.time_to_first_action_ms = req.time_to_first_action_ms();
        result.steps_run = req.steps_run;
        result.steps_skipped = req.steps_skipped;
    }
    // A run is exercised when a step after the launch delivered input.
    let exercised = result
        .steps
        .iter()
        .any(|s| s.action != "launch" && s.deliveries > 0);
    if live && result.ok && !exercised {
        result.ok = false;
        result.refused = Some("not_exercised_nothing_delivered".into());
    }
    if live {
        let after = source.snapshot(&spec.app).ok();
        if let Some(t) = &after {
            result.line_found = where_is(t, &line).to_owned();
            result.focused_after = t.root.focused_node().map(|n| {
                let shape = crate::shape::NodeShape::of(n, &crate::shape::TreeTexts::of(t));
                match shape.subrole {
                    Some(sr) => format!("{}/{sr}", shape.role),
                    None => shape.role,
                }
            });
            if modal_count(t) > modal_before && !spec.extras.expect_modal {
                result.unexpected = Some("a sheet, dialog or alert appeared".into());
            }
            if windows_before.is_some_and(|w| window_count(t) > w + 1) {
                result.unexpected = Some("more than one new window appeared".into());
            }
        }
        if let Ok(front) = source.frontmost() {
            let is_target = front
                .as_str()
                .eq_ignore_ascii_case(spec.trial.app.bundle_id)
                || front.as_str().eq_ignore_ascii_case(spec.trial.app.key);
            let acted = result.steps.iter().any(|s| s.deliveries > 0);
            if acted && !is_target {
                let who = if spec.front_before.as_ref() == Some(&front) {
                    "the app that was frontmost before the trial"
                } else if front.as_str().contains("fixture") {
                    "a fixture app"
                } else {
                    "another app"
                };
                result.unexpected = Some(format!("{who} is in front after the run"));
            }
        }
    }
    if !spec.extras.after.is_empty() && result.unexpected.is_none() {
        result.after = Some(run_before(exec, None, &spec.extras.after, &spec.app));
    }
    result
}

/// Runs the `before` step as a routine through the same executor, after
/// the route's own launch step when it has one (a press into an app with
/// no window in front changes nothing the check can read); its goal is the
/// step's check.
fn run_before(exec: &Executor, lead: Option<Step>, steps: &[Step], app: &AppId) -> BeforeResult {
    let step = steps.last().expect("before steps are not empty");
    let routine = Routine {
        id: "trials.before".into(),
        triggers: vec!["trials before".into()],
        negatives: Vec::new(),
        opposites: Vec::new(),
        slots: Default::default(),
        goal: step.expect.clone(),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: lead.into_iter().chain(steps.iter().cloned()).collect(),
        }],
        stats: Default::default(),
        valid_for: None,
        source: Default::default(),
        status: Default::default(),
        thresholds: Default::default(),
        promotion: Default::default(),
    };
    let ctx = RunContext::new("trials-before", "trials before", Tier::Reflex)
        .with_app(app.clone())
        .with_request_end(now_unix_ms());
    let t0 = Instant::now();
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    BeforeResult {
        action: action_kind(&step.action),
        status: run_status_kind(&out.status),
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }
}

/// Polls `preds` through the reader every 50 ms from now until each has
/// read true once, or until 3 s after `done` is set (20 s at most).
/// Returns the Unix ms of each predicate's first true read, and the number
/// of polls.
fn poll_until(
    source: &dyn AxSource,
    app: &AppId,
    preds: &[(String, Predicate)],
    done: &AtomicBool,
) -> (Vec<Option<u64>>, usize) {
    let start = Instant::now();
    let mut first: Vec<Option<u64>> = vec![None; preds.len()];
    let mut done_at: Option<Instant> = None;
    let mut n = 0;
    loop {
        if let Ok(t) = source.snapshot(app) {
            n += 1;
            let at = t.captured_unix_ms;
            for (slot, (_, p)) in first.iter_mut().zip(preds) {
                if slot.is_none() && proven(p, &t) {
                    *slot = Some(at);
                }
            }
        }
        if done.load(Ordering::SeqCst) && done_at.is_none() {
            done_at = Some(Instant::now());
        }
        let window_over = done_at.is_some_and(|d| d.elapsed() >= Duration::from_secs(3));
        if first.iter().all(Option::is_some) && done_at.is_some()
            || window_over
            || start.elapsed() >= Duration::from_secs(20)
        {
            return (first, n);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn window_count(t: &AxTree) -> usize {
    t.root
        .children
        .iter()
        .filter(|c| c.role == "Window")
        .count()
}

/// One row of the phase 2 table: one route of one routine in one mode.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouteSummary {
    /// App key.
    pub app: String,
    /// Routine id.
    pub routine: String,
    /// Route label.
    pub route: String,
    /// Mode.
    pub mode: String,
    /// Runs attempted (refused ones included).
    pub runs: usize,
    /// Runs whose goal held.
    pub ok: usize,
    /// Time-to-done over the successful runs, ms.
    pub time_to_done_ms: Summary,
    /// Time-to-first-action, ms.
    pub time_to_first_action_ms: Summary,
    /// Steps skipped, all runs.
    pub skipped: u32,
    /// Confirmations asked, all runs. Every trial step is reversible by
    /// construction, so each one is a false confirmation.
    pub confirmations: usize,
    /// Retries, all runs.
    pub retries: u32,
    /// Checks passed late (event never came), all runs.
    pub passed_late: usize,
    /// End states seen, with counts.
    pub statuses: Vec<(String, usize)>,
}

/// Summarizes runs by app, route and mode.
pub fn summarize(runs: &[RunResult]) -> Vec<RouteSummary> {
    let mut keys: Vec<(String, String, String, String)> = Vec::new();
    for r in runs {
        let k = (
            r.app.clone(),
            r.routine.clone(),
            r.route.clone(),
            r.mode.clone(),
        );
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys.into_iter()
        .map(|(app, routine, route, mode)| {
            let rs: Vec<&RunResult> = runs
                .iter()
                .filter(|r| {
                    r.app == app && r.routine == routine && r.route == route && r.mode == mode
                })
                .collect();
            let done: Vec<f64> = rs
                .iter()
                .filter(|r| r.ok)
                .filter_map(|r| r.time_to_done_ms.map(|v| v as f64))
                .collect();
            let first: Vec<f64> = rs
                .iter()
                .filter_map(|r| r.time_to_first_action_ms.map(|v| v as f64))
                .collect();
            let mut statuses: Vec<(String, usize)> = Vec::new();
            for r in &rs {
                let s = r.refused.clone().unwrap_or_else(|| r.status.clone());
                match statuses.iter_mut().find(|(k, _)| *k == s) {
                    Some((_, n)) => *n += 1,
                    None => statuses.push((s, 1)),
                }
            }
            RouteSummary {
                runs: rs.len(),
                ok: rs.iter().filter(|r| r.ok).count(),
                time_to_done_ms: Summary::of(&done),
                time_to_first_action_ms: Summary::of(&first),
                skipped: rs.iter().map(|r| r.steps_skipped).sum(),
                confirmations: rs.iter().map(|r| r.confirmations.len()).sum(),
                retries: rs.iter().map(|r| r.retries()).sum(),
                passed_late: rs
                    .iter()
                    .flat_map(|r| &r.steps)
                    .filter(|s| s.passed_late)
                    .count(),
                statuses,
                app,
                routine,
                route,
                mode,
            }
        })
        .collect()
}

/// The phase 2 table.
pub fn act_table(rows: &[RouteSummary]) -> String {
    let mut out = String::from("| app | routine | route | mode | ok/runs | time-to-done p50 ms | p95 ms | first action p50 ms | skipped | confirmations (all false) | retries | late passes | end states |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    for r in rows {
        let st: Vec<String> = r.statuses.iter().map(|(k, n)| format!("{k}:{n}")).collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {}/{} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.app,
            r.routine,
            r.route,
            r.mode,
            r.ok,
            r.runs,
            r.time_to_done_ms.p50_text(),
            r.time_to_done_ms.p95_text(),
            r.time_to_first_action_ms.p50_text(),
            r.skipped,
            r.confirmations,
            r.retries,
            r.passed_late,
            st.join(" ")
        ));
    }
    out
}

/// Per-step lines of a run, for the detailed output.
pub fn step_lines(r: &RunResult) -> String {
    let mut out = format!(
        "  {} {} run {}: {} ttd={:?} first={:?} line={} focused_after={}{}{}\n",
        r.app,
        r.route,
        r.run,
        r.refused.as_deref().unwrap_or(&r.status),
        r.time_to_done_ms,
        r.time_to_first_action_ms,
        r.line_found,
        r.focused_after.as_deref().unwrap_or("-"),
        if r.confirmations.is_empty() {
            String::new()
        } else {
            format!(
                " confirmations={:?}",
                r.confirmations
                    .iter()
                    .map(|c| &c.reasons)
                    .collect::<Vec<_>>()
            )
        },
        r.unexpected
            .as_deref()
            .map(|u| format!(" UNEXPECTED: {u}"))
            .unwrap_or_default()
    );
    if let Some(b) = &r.before {
        out.push_str(&format!(
            "    before: {} {} in {} ms (not in time-to-done)\n",
            b.action, b.status, b.elapsed_ms
        ));
    }
    if let Some(b) = &r.after {
        out.push_str(&format!(
            "    after: {} {} in {} ms (not in time-to-done)\n",
            b.action, b.status, b.elapsed_ms
        ));
    }
    for (p, ms) in &r.first_true_ms {
        out.push_str(&format!(
            "    first true {:>6} ms after delivery: {p}\n",
            ms.map(|m| m.to_string()).unwrap_or_else(|| "never".into())
        ));
    }
    for s in &r.steps {
        out.push_str(&format!(
            "    #{} {:<22} {:<28} gate={}{} deliv={} retry={} late={} regate={} dispatch={} app={} feedback={}\n",
            s.index,
            s.action,
            s.status,
            s.gate.as_deref().unwrap_or("-"),
            if s.gate_reasons.is_empty() { String::new() } else { format!("{:?}", s.gate_reasons) },
            s.deliveries,
            s.retries,
            s.passed_late,
            s.regates,
            crate::stats::fmt(s.dispatch_ms),
            crate::stats::fmt(s.app_response_ms),
            crate::stats::fmt(s.feedback_ms),
        ));
    }
    out
}

/// Every trial a routine id belongs to, by its routes, for `validate`.
pub fn describe(t: &TrialFile) -> Result<String, String> {
    let (routines, warnings) = load(t)?;
    let mut out = format!(
        "{} ({} routines, {warnings} warnings)\n",
        t.file,
        routines.len()
    );
    for r in &routines {
        let issues = r.validate();
        out.push_str(&format!(
            "  {} goal={} fatal={} routes:\n",
            r.id,
            r.goal.is_some(),
            issues.iter().filter(|i| i.fatal).count()
        ));
        for i in 0..r.routes.len() {
            out.push_str(&format!("    {}\n", route_label(r, i)));
        }
    }
    Ok(out)
}

/// Per routine, route and polled predicate: how long after the view press
/// each first read true, over the runs that were exercised.
pub fn latency_table(runs: &[RunResult]) -> String {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for r in runs {
        for (p, _) in &r.first_true_ms {
            let k = (r.routine.clone(), r.route.clone(), p.clone());
            if !rows.contains(&k) {
                rows.push(k);
            }
        }
    }
    let mut out = String::from(
        "| routine | route | predicate polled every 50 ms | runs | first true after delivery, ms (each run) | never |\n|---|---|---|---|---|---|\n",
    );
    for (routine, route, pred) in rows {
        let vals: Vec<Option<i64>> = runs
            .iter()
            .filter(|r| r.routine == routine && r.route == route)
            .filter_map(|r| {
                r.first_true_ms
                    .iter()
                    .find(|(p, _)| *p == pred)
                    .map(|x| x.1)
            })
            .collect();
        let seen: Vec<String> = vals.iter().flatten().map(i64::to_string).collect();
        out.push_str(&format!(
            "| {routine} | {route} | `{pred}` | {} | {} | {} |\n",
            vals.len(),
            seen.join(", "),
            vals.iter().filter(|v| v.is_none()).count()
        ));
    }
    out
}
