//! What came of a step and of a run.

use crate::ExecError;
use reflex_types::{
    ActionRecord, AxTree, CheckKind, ConfirmationRecord, Feedback, PlanStep, Rung, TraceStep,
};
use std::time::Duration;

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
    /// Plain notes on what happened: retries, late passes, a check kind this
    /// executor cannot run. Never holds typed text.
    pub notes: Vec<String>,
}

impl StepOutcome {
    /// True for [`StepStatus::Done`] and [`StepStatus::DryRun`].
    pub fn ok(&self) -> bool {
        matches!(self.status, StepStatus::Done | StepStatus::DryRun)
    }

    /// The feedback to hand back to a planner for this step.
    ///
    /// `Done` is `Ok`, `DryRun` is `NotRun`, `NotConfirmed` is
    /// `NotConfirmed`, `CheckFailed` carries its explanation, `Stopped` is
    /// `Stop`. A failure is `Stop` when it is a live-mode refusal (no kill
    /// switch, no accessibility permission), since the next step would hit
    /// the same wall, and otherwise `CheckFailed` with the error text, so
    /// the planner can try another way.
    pub fn feedback(&self) -> Feedback {
        match &self.status {
            StepStatus::Done => Feedback::Ok,
            StepStatus::DryRun => Feedback::NotRun,
            StepStatus::NotConfirmed => Feedback::NotConfirmed,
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
    pub fn to_trace_step(&self, plan: &PlanStep) -> TraceStep {
        TraceStep {
            step: plan.clone(),
            before: self.before.clone(),
            after: self.after.clone(),
            check: self.record.check.clone(),
            check_passed: self.record.check.as_ref().is_some_and(|c| c.passed),
            retried: self.record.retries > 0,
            clocks: self.record.clocks,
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
    /// Routes skipped before it, in ladder order, with the reason.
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
}

impl RunOutcome {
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
