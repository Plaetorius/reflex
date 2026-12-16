//! The closed set of request outcome kinds (`RequestRecord::outcome`), in
//! one place, and the mapping to them from typed results only: never from
//! a message string. A kind is a fixed word: it never holds request text,
//! screen text or a path.
//!
//! The executor's kinds are reflex-act's own constants, re-exported here
//! ([`reflex_act::outcome`]); this module adds the kinds only the session
//! knows (no match, a slot question, a correction, the planner, speech).
//!
//! Where the app maps an executor error itself, it agrees with
//! `reflex_act::outcome::of_error` except in two places, on purpose:
//!
//! - a missing permission is split into [`PERMISSION_ACCESSIBILITY`] and
//!   [`PERMISSION_INPUT_MONITORING`] (the executor writes [`PERMISSION`]);
//! - several unpinned copies of the app (`AxError::Ambiguous`) is
//!   [`APP_UNREACHABLE`] (the executor writes `engine_error`).

use reflex_act::{ExecError, RunOutcome, RunStatus, StepOutcome};
use reflex_types::{ActError, AxError};

pub use reflex_act::outcome::{
    APP_UNREACHABLE, CHECK_FAILED, DONE, DRY_RUN, ENGINE_ERROR, GOAL_ALREADY_TRUE, NOT_CONFIRMED,
    PERMISSION, REFUSED_BY_GATE, STOPPED, UNLOCATED, WRONG_APP_IN_FRONT,
};

/// No routine matched, no app was found and no fallback took it.
pub const NO_MATCH: &str = "no_match";
/// The matcher asked for a slot (who, which one), or several apps matched
/// a name; nothing ran.
pub const NEEDS_SLOT: &str = "needs_slot";
/// A corrected misheard word was not confirmed (D35).
pub const CORRECTION_NOT_CONFIRMED: &str = "correction_not_confirmed";
/// A word read from the screen would have become what an irreversible
/// action acts on: refused.
pub const CORRECTION_REFUSED: &str = "correction_refused";
/// The engine process has no Accessibility permission.
pub const PERMISSION_ACCESSIBILITY: &str = "permission_accessibility";
/// The engine process has no Input Monitoring permission (Esc twice cannot
/// be watched, so real input is refused).
pub const PERMISSION_INPUT_MONITORING: &str = "permission_input_monitoring";
/// The fallback planner failed, proposed nothing or did not finish.
pub const PLANNER_FAILED: &str = "planner_failed";
/// The final transcript differed from what was acted on at the end of the
/// utterance: undone, or could not be undone.
pub const HEARD_DIFFERENTLY: &str = "heard_differently";
/// Speech produced no transcript.
pub const NO_SPEECH: &str = "no_speech";

/// Every kind: the executor's and the session's.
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
    ENGINE_ERROR,
    NO_MATCH,
    NEEDS_SLOT,
    CORRECTION_NOT_CONFIRMED,
    CORRECTION_REFUSED,
    PERMISSION_ACCESSIBILITY,
    PERMISSION_INPUT_MONITORING,
    PLANNER_FAILED,
    HEARD_DIFFERENTLY,
    NO_SPEECH,
];

/// True for the kinds that mean the request did what was asked (or showed
/// it, in dry run).
pub fn is_success(kind: &str) -> bool {
    matches!(kind, DONE | DRY_RUN | GOAL_ALREADY_TRUE)
}

/// The kind of an executor error: reflex-act's mapping, but for the two
/// differences in the module documentation.
pub fn of_error(e: &ExecError) -> &'static str {
    match e {
        ExecError::Ax(AxError::NotTrusted) => PERMISSION_ACCESSIBILITY,
        ExecError::Act(ActError::NoKillSwitch) => PERMISSION_INPUT_MONITORING,
        ExecError::Ax(AxError::Ambiguous { .. }) => APP_UNREACHABLE,
        other => reflex_act::outcome::of_error(other),
    }
}

/// The kind of a step (plan steps): reflex-act's, but for the errors above.
pub fn of_step(s: &StepOutcome) -> &'static str {
    match &s.status {
        reflex_act::StepStatus::Failed(e) => of_error(e),
        _ => reflex_act::outcome::of_step(s),
    }
}

/// The kind of a routine run, as far as the run itself tells (the executor
/// writes its own, finer kind on the run's record, which the merged record
/// prefers).
pub fn of_run(out: &RunOutcome) -> &'static str {
    match &out.status {
        RunStatus::Done
            if out
                .steps
                .iter()
                .all(|s| s.status == reflex_act::StepStatus::Skipped) =>
        {
            GOAL_ALREADY_TRUE
        }
        RunStatus::Done => DONE,
        RunStatus::DryRun => DRY_RUN,
        RunStatus::NotConfirmed => NOT_CONFIRMED,
        RunStatus::Stopped => STOPPED,
        RunStatus::CheckFailed { .. } => match out.steps.last() {
            Some(s) if s.unreadable => APP_UNREACHABLE,
            _ => CHECK_FAILED,
        },
        RunStatus::GoalNotReached { .. } | RunStatus::DeliveredGoalUnverified { .. } => {
            CHECK_FAILED
        }
        RunStatus::Failed(e) => of_error(e),
        RunStatus::NoRoute => ENGINE_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_fixed_kinds() {
        let cases: Vec<(ExecError, &str)> = vec![
            (AxError::NotTrusted.into(), PERMISSION_ACCESSIBILITY),
            (ActError::NoKillSwitch.into(), PERMISSION_INPUT_MONITORING),
            (ActError::Stopped.into(), STOPPED),
            (ActError::NotConfirmed("x".into()).into(), NOT_CONFIRMED),
            (ActError::NotFound("Secret Button".into()).into(), UNLOCATED),
            (AxError::AppNotFound("notes".into()).into(), APP_UNREACHABLE),
            (ExecError::NotFrontmost("notes".into()), WRONG_APP_IN_FRONT),
            (
                ExecError::WrongAppInFront("notes".into()),
                WRONG_APP_IN_FRONT,
            ),
            (ExecError::ClickDisabled, REFUSED_BY_GATE),
            (ActError::Platform("boom".into()).into(), ENGINE_ERROR),
            (ExecError::UnknownRoutine("x".into()), ENGINE_ERROR),
        ];
        for (e, kind) in cases {
            assert_eq!(of_error(&e), kind, "{e:?}");
            assert!(ALL.contains(&kind));
        }
        assert!(is_success(GOAL_ALREADY_TRUE) && !is_success(NO_MATCH));
    }

    #[test]
    fn every_kind_is_a_plain_word_and_the_executors_are_included() {
        for k in ALL {
            assert!(k.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{k}");
        }
        for k in reflex_act::outcome::ALL {
            assert!(ALL.contains(k), "{k}");
        }
    }
}
