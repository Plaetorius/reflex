//! What came of a step and of a run.

use crate::ExecError;
use reflex_types::{
    placeholders, ActionRecord, AxTree, CheckKind, ConfirmationRecord, Feedback, PlanStep,
    Predicate, RequestRecord, Rung, StepAction, TraceStep,
};
use std::time::Duration;

/// Marker that replaces revealed text.
pub(crate) const REDACTED: &str = "<redacted>";

/// How [`StepOutcome::feedback`] starts a check failure that is not one:
/// the input was delivered, but the postcondition could not be told on any
/// read of the app (each was partial). A planner reads it as "delivered,
/// not verified", never as "the step did not work". `reflex-plan` keeps
/// the same text.
pub const DELIVERED_UNVERIFIED: &str = "delivered; the check could not be read: ";

/// How one step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepStatus {
    /// The action was delivered and its check passed, or it had no
    /// deterministic check (see the record's `check.kind`).
    Done,
    /// Dry run: the step was logged with the gate's decision, nothing was
    /// delivered.
    DryRun,
    /// The gate asked for a confirmation and it was not given. Nothing was
    /// delivered.
    NotConfirmed,
    /// The check failed after recovery. The explanation says what was
    /// expected and what was seen, and never holds a secure value.
    CheckFailed {
        /// Expected versus seen.
        explanation: String,
    },
    /// The step could not be carried out.
    Failed(ExecError),
    /// The stop key, the cancel token or the user stopped it.
    Stopped,
    /// The step's postcondition already held on fresh state, so nothing
    /// was done: no gate, no input (amendment 2). Only a step with a
    /// deterministic predicate check and no risk label is ever skipped.
    Skipped,
}

/// The result of one step: its status, its record and the state around it.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    /// How the step ended.
    pub status: StepStatus,
    /// The record sent to the recorder (when one is set). Typed text is
    /// redacted when the target is secure or unknown.
    pub record: ActionRecord,
    /// The target app's tree just before the step was delivered, when it
    /// could be read.
    pub before: Option<AxTree>,
    /// The target app's tree after the check finished, when it could be
    /// read.
    pub after: Option<AxTree>,
    /// Times the sink accepted the action (`perform` returned `Ok`): 0 in
    /// dry run, when the step stopped before delivery or when the sink
    /// refused it, 1 normally, 2 after a retry.
    pub deliveries: u32,
    /// True when the check timed out or failed but fresh state then
    /// satisfied the postcondition, so the step passed late without a retry.
    pub passed_late: bool,
    /// True when the check failed because the app's state could not be
    /// read until the step's timeout (it did not answer, was not
    /// registered, had no window): the outcome kind `app_unreachable`.
    pub unreadable: bool,
    /// True when the input was delivered but the check could not be told:
    /// every read at the timeout was partial and left the postcondition
    /// unknown, on the whole tree and on its front window, also after the
    /// deeper re-read when there is one. The status stays
    /// [`StepStatus::CheckFailed`] (a routine stops there as before); the
    /// planner's feedback starts with [`DELIVERED_UNVERIFIED`].
    pub unverified: bool,
    /// The timeout the checker was given, when it was asked to wait.
    pub check_timeout: Option<Duration>,
    /// Time spent paused because the user was active (drive mode). Not part
    /// of `dispatch_us`.
    pub user_pause: Duration,
    /// Time spent waiting for the user to answer a confirmation. Not part
    /// of `dispatch_us`.
    pub confirm_wait: Duration,
    /// Pause added after the step by the speed mode.
    pub pace: Duration,
    /// Plain notes on what happened: retries, late passes, re-gates, a check
    /// kind this executor cannot run. Never holds typed text.
    pub notes: Vec<String>,
    /// True when the action reveals text (typed text, a value, or a key
    /// press that types a character) and its target was secure or unknown,
    /// so the record, the confirmation and the trace hold `<redacted>`.
    pub redacted: bool,
    /// Dry run only: the element the action addresses was not found in the
    /// snapshot (or there was none). A live mode fails such a step as
    /// not found instead.
    pub unresolved: bool,
    /// Times the gate ran again because the state changed between the gate
    /// and delivery.
    pub regates: u32,
    /// When the first delivery of this step returned, Unix milliseconds.
    /// The request's time-to-first-action is the earliest of these.
    pub delivered_unix_ms: Option<u64>,
}

impl StepStatus {
    /// The status's kind, with no text from the screen.
    pub fn kind(&self) -> &'static str {
        match self {
            StepStatus::Done => "done",
            StepStatus::DryRun => "dry_run",
            StepStatus::NotConfirmed => "not_confirmed",
            StepStatus::CheckFailed { .. } => "check_failed",
            StepStatus::Failed(_) => "failed",
            StepStatus::Stopped => "stopped",
            StepStatus::Skipped => "skipped",
        }
    }
}

impl RunStatus {
    /// The status's kind, with no text from the screen.
    pub fn kind(&self) -> &'static str {
        match self {
            RunStatus::Done => "done",
            RunStatus::DryRun => "dry_run",
            RunStatus::NotConfirmed => "not_confirmed",
            RunStatus::CheckFailed { .. } => "check_failed",
            RunStatus::Failed(_) => "failed",
            RunStatus::Stopped => "stopped",
            RunStatus::NoRoute => "no_route",
            RunStatus::DeliveredGoalUnverified { .. } => "delivered_goal_unverified",
            RunStatus::GoalNotReached { .. } => "goal_not_reached",
        }
    }
}

/// A step's outcome as kinds and counts only: what a log keeps. No
/// explanation, error message, note or tree, any of which may quote text
/// read from the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSummary {
    /// [`StepStatus::kind`].
    pub status: &'static str,
    /// [`ExecError::kind`] when the step failed.
    pub error: Option<&'static str>,
    /// Times input was delivered.
    pub deliveries: u32,
    /// Retries after a failed check.
    pub retries: u32,
    /// Times the gate ran again before delivery.
    pub regates: u32,
    /// The check passed only on a fresh read.
    pub passed_late: bool,
    /// The step wrote into a secure or unknown target, or used a secure
    /// slot.
    pub redacted: bool,
    /// A confirmation was shown.
    pub confirmed: bool,
    /// How many notes the step has.
    pub notes: usize,
}

/// A run's outcome as kinds and counts only (see [`StepSummary`]). Use it
/// for anything that is written down; [`RunOutcome`] itself is for the
/// caller's own display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    /// [`RunStatus::kind`].
    pub status: &'static str,
    /// [`ExecError::kind`] when the run failed.
    pub error: Option<&'static str>,
    /// Index of the route committed to.
    pub route: Option<usize>,
    /// Routes skipped before they had an effect.
    pub routes_skipped: usize,
    /// One per step.
    pub steps: Vec<StepSummary>,
    /// Hand the request to the next tier.
    pub escalate: bool,
    /// Lower the routine's trust.
    pub demote: bool,
    /// How many run-level notes there are.
    pub notes: usize,
}

impl StepOutcome {
    /// Kinds and counts only, for recording.
    pub fn summary(&self) -> StepSummary {
        StepSummary {
            status: self.status.kind(),
            error: match &self.status {
                StepStatus::Failed(e) => Some(e.kind()),
                _ => None,
            },
            deliveries: self.deliveries,
            retries: self.record.retries,
            regates: self.regates,
            passed_late: self.passed_late,
            redacted: self.redacted,
            confirmed: self.record.confirmation.is_some(),
            notes: self.notes.len(),
        }
    }

    /// True for [`StepStatus::Done`] and [`StepStatus::DryRun`].
    pub fn ok(&self) -> bool {
        matches!(self.status, StepStatus::Done | StepStatus::DryRun)
    }

    /// The feedback to hand back to a planner for this step.
    ///
    /// `Done` is `Ok`, `DryRun` is `NotRun`, `NotConfirmed` is
    /// `NotConfirmed`, `CheckFailed` carries its explanation (after
    /// [`DELIVERED_UNVERIFIED`] when the step is [`StepOutcome::unverified`]), `Stopped` is
    /// `Stop`. A failure is `Stop` when it is a live-mode refusal (no kill
    /// switch, no accessibility permission), since the next step would hit
    /// the same wall, and otherwise `CheckFailed` with the error text, so
    /// the planner can try another way.
    pub fn feedback(&self) -> Feedback {
        match &self.status {
            StepStatus::Done | StepStatus::Skipped => Feedback::Ok,
            StepStatus::DryRun => Feedback::NotRun,
            StepStatus::NotConfirmed => Feedback::NotConfirmed,
            StepStatus::CheckFailed { explanation } if self.unverified => {
                Feedback::CheckFailed(format!("{DELIVERED_UNVERIFIED}{explanation}"))
            }
            StepStatus::CheckFailed { explanation } => Feedback::CheckFailed(explanation.clone()),
            StepStatus::Stopped => Feedback::Stop,
            StepStatus::Failed(e) if e.is_refusal() => Feedback::Stop,
            StepStatus::Failed(e) => Feedback::CheckFailed(format!("the step failed: {e}")),
        }
    }

    /// The step as the learner's trace needs it: the plan step, the trees
    /// before and after, the check record and the clocks.
    ///
    /// `check_passed` is true only when a check ran and passed.
    ///
    /// When the step was redacted (it revealed text into a secure or unknown
    /// target), the plan step's action is redacted too, and so is every slot
    /// value the action's text uses, so the trace never holds the secret.
    pub fn to_trace_step(&self, plan: &PlanStep) -> TraceStep {
        let mut step = plan.clone();
        if self.redacted {
            let used = slots_used(&plan.action);
            let mut secrets: Vec<String> = written_text(&plan.action).into_iter().collect();
            for (name, value) in step.slots.iter_mut() {
                if used.as_ref().is_none_or(|u| u.contains(name)) {
                    secrets.push(std::mem::replace(value, REDACTED.to_owned()));
                }
            }
            step.action = plan.action.redacted();
            // The expectation may name the secret too; it is kept only in
            // its redacted form.
            let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
            step.expect = plan.expect.as_deref().and_then(|e| {
                e.parse::<Predicate>()
                    .ok()
                    .map(|p| p.redacted_of(&secrets).to_string())
            });
        }
        TraceStep {
            step,
            before: self.before.clone(),
            after: self.after.clone(),
            check: self.record.check.clone(),
            check_passed: self.record.check.as_ref().is_some_and(|c| c.passed),
            retried: self.record.retries > 0,
            clocks: self.record.clocks,
            gate: self.record.gate.clone(),
        }
    }
}

/// How a routine run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    /// Every step of the chosen route ran and passed.
    Done,
    /// Dry run: every step of the chosen route was logged.
    DryRun,
    /// A confirmation was refused. The routine stopped there.
    NotConfirmed,
    /// A check failed after recovery. The routine stopped there.
    CheckFailed {
        /// Expected versus seen, from the failing step.
        explanation: String,
    },
    /// The run failed or was refused before or during a step.
    Failed(ExecError),
    /// The user or the cancel token stopped it.
    Stopped,
    /// No route exists: every route was skipped. See
    /// [`RunOutcome::skipped`].
    NoRoute,
    /// A risk-labelled step was delivered, but the goal could not be seen
    /// to hold afterwards: "delivered, goal unverified". The action may have
    /// happened, so the run is never escalated (a fallback could repeat
    /// it); the caller tells the user.
    DeliveredGoalUnverified {
        /// Expected versus seen, for the goal.
        explanation: String,
    },
    /// Every step passed, but the routine's goal does not hold
    /// afterwards. A failed run (amendment 2).
    GoalNotReached {
        /// Expected versus seen, for the goal.
        explanation: String,
    },
}

/// The route a run committed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteUsed {
    /// Position of the route in `Routine::routes`.
    pub index: usize,
    /// Its ladder rung.
    pub rung: Rung,
}

/// Why a route was found not to exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// The sink answered [`reflex_types::ActError::Unsupported`] to the
    /// route's first action, so the route had no effect.
    Unsupported(String),
    /// A slot value the route needs is missing, or has no such field (a
    /// link needing `{person.user_id}` when the slot is plain text).
    MissingSlot(String),
    /// A later step presses an element that is not there or stayed
    /// disabled; nothing of that step was sent. The steps before it (no
    /// risk label) were run; the next route runs its own.
    Unusable(String),
}

/// A route that was skipped before it had any effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSkip {
    /// Position of the route in `Routine::routes`.
    pub index: usize,
    /// Its ladder rung.
    pub rung: Rung,
    /// Why it does not exist.
    pub reason: SkipReason,
    /// A confirmation shown for the route's first action before the sink
    /// said it was unsupported. Confirmations are latency and are counted.
    pub confirmation: Option<ConfirmationRecord>,
}

/// The result of one routine run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunOutcome {
    /// How it ended.
    pub status: RunStatus,
    /// The route it committed to, if any.
    pub route: Option<RouteUsed>,
    /// Routes skipped before it, in the order tried, with the reason.
    pub skipped: Vec<RouteSkip>,
    /// One outcome per step of the committed route that was attempted.
    pub steps: Vec<StepOutcome>,
    /// Wall time of the whole run.
    pub elapsed: Duration,
    /// True when the caller should escalate the request one understanding
    /// tier.
    pub escalate: bool,
    /// True when the caller should demote the routine's confidence.
    pub demote: bool,
    /// Steps run without any check (debt).
    pub unchecked: usize,
    /// Steps that declared a model check (debt). This executor runs no
    /// model: they were treated as unchecked.
    pub model_checked: usize,
    /// The result of the committed route, for the caller to fold into
    /// `Stats.routes` under `key`. `None` in dry run and when no route
    /// was committed to. The executor never writes to the store.
    pub route_result: Option<RouteResult>,
    /// The request record that was sent to `Recorder::record_request`.
    pub request: Option<RequestRecord>,
    /// What the user should know about the run as a whole, for example
    /// "goal already true, nothing sent".
    pub notes: Vec<String>,
}

/// How the committed route did, for `Stats.routes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteResult {
    /// `Routine::route_key` of the route, for example `link#0`.
    pub key: String,
    /// Position of the route in `Routine::routes`.
    pub index: usize,
    /// True when every step passed and the goal, when declared, held.
    pub ok: bool,
    /// From the end of the request to the goal being true, when it was.
    pub time_to_done_ms: Option<u64>,
}

impl RunOutcome {
    /// Kinds and counts only, for recording.
    pub fn summary(&self) -> RunSummary {
        RunSummary {
            status: self.status.kind(),
            error: match &self.status {
                RunStatus::Failed(e) => Some(e.kind()),
                _ => None,
            },
            route: self.route.map(|r| r.index),
            routes_skipped: self.skipped.len(),
            steps: self.steps.iter().map(StepOutcome::summary).collect(),
            escalate: self.escalate,
            demote: self.demote,
            notes: self.notes.len(),
        }
    }

    pub(crate) fn count_debt(&mut self) {
        let kinds = self
            .steps
            .iter()
            .filter_map(|s| s.record.check.as_ref().map(|c| c.kind));
        let (mut unchecked, mut model) = (0, 0);
        for k in kinds {
            match k {
                CheckKind::Unchecked => unchecked += 1,
                CheckKind::Model => model += 1,
                CheckKind::Predicate => {}
            }
        }
        self.unchecked = unchecked;
        self.model_checked = model;
    }
}

/// The text an action writes: typed text or a set value, template or
/// rendered, as given. A press of one character is hidden by
/// [`StepAction::redacted`] and [`Predicate::redacted`]; a single letter
/// is not searched for in other texts, where it would hide every word.
pub(crate) fn written_text(action: &StepAction) -> Option<String> {
    match action {
        StepAction::Type(t) | StepAction::AxSet { value: t, .. } => Some(t.clone()),
        _ => None,
    }
}

/// The slots the action's written text uses, or `None` when the template
/// does not parse (then every slot counts as used).
pub(crate) fn slots_used(action: &StepAction) -> Option<Vec<String>> {
    match written_text(action) {
        Some(t) => placeholders(&t).ok(),
        None => Some(Vec::new()),
    }
}

/// Every text that may hold the secret of a step that wrote into a secure
/// or unknown target: the written text as templated and as rendered, and
/// the values of the slots it used.
pub(crate) fn secrets_of(
    template: &StepAction,
    rendered: &StepAction,
    slots: &reflex_types::SlotValues,
) -> Vec<String> {
    let mut out: Vec<String> = [written_text(template), written_text(rendered)]
        .into_iter()
        .flatten()
        .collect();
    let used = slots_used(template);
    for (name, value) in slots {
        if used.as_ref().is_none_or(|u| u.contains(name)) {
            out.push(value.display().to_owned());
            if let reflex_types::SlotValue::Entity(e) = value {
                out.extend(e.ids.values().cloned());
            }
        }
    }
    out.retain(|s| !s.is_empty());
    out.sort();
    out.dedup();
    out
}
