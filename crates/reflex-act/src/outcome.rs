//! The executor's request outcome kinds (`RequestRecord::outcome`): one
//! fixed word per way a request can end, decided from typed results only,
//! never from a message string. A kind never holds request text, screen
//! text or a path. The embedding app reuses these constants.

use crate::{ExecError, RunOutcome, RunStatus, StepOutcome, StepStatus};
use reflex_types::{ActError, AxError};

/// Every step ran and its check (and the goal, when declared) held.
pub const DONE: &str = "done";
/// Dry run: shown, nothing delivered.
pub const DRY_RUN: &str = "dry_run";
/// The routine's goal already held: nothing was sent.
pub const GOAL_ALREADY_TRUE: &str = "goal_already_true";
/// A confirmation was declined or timed out.
pub const NOT_CONFIRMED: &str = "not_confirmed";
/// The stop key, the cancel token or the user stopped it.
pub const STOPPED: &str = "stopped";
/// No accessibility permission, or the stop key cannot be monitored.
pub const PERMISSION: &str = "permission";
/// A step's check, or the goal, did not hold after recovery.
pub const CHECK_FAILED: &str = "check_failed";
/// The app's state could not be read until the timeout (it did not
/// answer, was not registered, had no window), or the app is not running.
pub const APP_UNREACHABLE: &str = "app_unreachable";
/// The element a step acts on could not be found or reached.
pub const UNLOCATED: &str = "unlocated";
/// A policy refused the step before anything was sent (pixel clicks
/// switched off, a refused preparation).
pub const REFUSED_BY_GATE: &str = "refused_by_gate";
/// Keys were due and the target was not the app in front (or the front
/// could not be read), even after one activation: nothing was sent.
pub const WRONG_APP_IN_FRONT: &str = "wrong_app_in_front";
/// Typed text, or a key without `cmd`/`ctrl`, was due and the target
/// showed no window to receive it (or could not be read): nothing sent.
pub const NO_WINDOW: &str = "no_window";
/// A copy of the app other than the verified one runs or was launched:
/// not activated, nothing sent.
pub const UNVERIFIED_APP: &str = "unverified_app";
/// Anything else: a bug, a bad routine or an unexpected platform error.
pub const ENGINE_ERROR: &str = "engine_error";

/// Every kind.
pub const ALL: &[&str] = &[
    DONE,
    DRY_RUN,
    GOAL_ALREADY_TRUE,
    NOT_CONFIRMED,
    STOPPED,
    PERMISSION,
    CHECK_FAILED,
    APP_UNREACHABLE,
    UNLOCATED,
    REFUSED_BY_GATE,
    WRONG_APP_IN_FRONT,
    NO_WINDOW,
    UNVERIFIED_APP,
    ENGINE_ERROR,
];

/// The kind of an executor error.
pub fn of_error(e: &ExecError) -> &'static str {
    match e {
        ExecError::Ax(AxError::NotTrusted) | ExecError::Act(ActError::NoKillSwitch) => PERMISSION,
        ExecError::Act(ActError::Stopped) => STOPPED,
        ExecError::Act(ActError::NotConfirmed(_)) => NOT_CONFIRMED,
        ExecError::Act(ActError::NotFound(_))
        | ExecError::Unlocated(_)
        | ExecError::TargetUnknown(_) => UNLOCATED,
        ExecError::WrongAppInFront(_) | ExecError::NotFrontmost(_) => WRONG_APP_IN_FRONT,
        ExecError::NoWindow(_) => NO_WINDOW,
        ExecError::UnverifiedApp(_) => UNVERIFIED_APP,
        ExecError::Ax(AxError::AppNotFound(_))
        | ExecError::Ax(AxError::Platform(_))
        | ExecError::Ax(AxError::Ambiguous { .. }) => APP_UNREACHABLE,
        ExecError::ClickDisabled | ExecError::PrepareRefused(_) => REFUSED_BY_GATE,
        _ => ENGINE_ERROR,
    }
}

/// The kind of one step's outcome.
pub fn of_step(s: &StepOutcome) -> &'static str {
    match &s.status {
        StepStatus::Done | StepStatus::Skipped => DONE,
        StepStatus::DryRun => DRY_RUN,
        StepStatus::NotConfirmed => NOT_CONFIRMED,
        StepStatus::CheckFailed { .. } if s.unreadable => APP_UNREACHABLE,
        StepStatus::CheckFailed { .. } => CHECK_FAILED,
        StepStatus::Failed(e) => of_error(e),
        StepStatus::Stopped => STOPPED,
    }
}

/// The kind of a routine run. `goal_already_true` and `goal_unreadable`
/// are facts the engine found (the goal held before anything was sent;
/// the goal could not be read until its timeout).
pub(crate) fn of_run(
    out: &RunOutcome,
    goal_already_true: bool,
    goal_unreadable: bool,
) -> &'static str {
    match &out.status {
        RunStatus::Done if goal_already_true => GOAL_ALREADY_TRUE,
        RunStatus::Done => DONE,
        RunStatus::DryRun => DRY_RUN,
        RunStatus::NotConfirmed => NOT_CONFIRMED,
        RunStatus::Stopped => STOPPED,
        RunStatus::CheckFailed { .. } => match out.steps.last() {
            Some(s) if s.unreadable => APP_UNREACHABLE,
            _ => CHECK_FAILED,
        },
        RunStatus::GoalNotReached { .. } | RunStatus::DeliveredGoalUnverified { .. } => {
            if goal_unreadable {
                APP_UNREACHABLE
            } else {
                CHECK_FAILED
            }
        }
        RunStatus::Failed(e) => of_error(e),
        RunStatus::NoRoute => ENGINE_ERROR,
    }
}
