//! The executor's request outcome kinds (`RequestRecord::outcome`): one
//! fixed word per way a request can end, decided from typed results only,
//! never from a message string. A kind never holds request text, screen
//! text or a path. The embedding app reuses these constants.

use crate::{ExecError, RunOutcome, RunStatus, StepOutcome, StepStatus};
use reflex_types::{ActError, AxError};

pub use reflex_types::outcome::{
    APP_UNREACHABLE, CHECK_FAILED, DONE, DRY_RUN, ENGINE_ERROR, GOAL_ALREADY_TRUE, NOT_CONFIRMED,
    NO_WINDOW, PERMISSION, REFUSED_BY_GATE, STOPPED, UNLOCATED, UNVERIFIED_APP, WRONG_APP_IN_FRONT,
};

/// Every kind the executor can end with.
pub const ALL: &[&str] = reflex_types::outcome::EXECUTOR;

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
