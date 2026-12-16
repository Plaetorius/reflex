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
    NO_WINDOW, PERMISSION, REFUSED_BY_GATE, STOPPED, UNLOCATED, UNVERIFIED_APP, WRONG_APP_IN_FRONT,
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
/// The model suggested a routine and the user declined "Did you mean …?"
/// (or let it time out): nothing ran, nothing was learned (D38).
pub const PICK_DECLINED: &str = "pick_declined";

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
    NO_WINDOW,
    UNVERIFIED_APP,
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
    PICK_DECLINED,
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
        ExecError::UnverifiedApp(_) => UNVERIFIED_APP,
        // Listed one by one, so a new executor error is a compile error
        // here rather than a silent default.
        ExecError::Act(_)
        | ExecError::Ax(_)
        | ExecError::Render(_)
        | ExecError::Predicate(_)
        | ExecError::InvalidRoutine(_)
        | ExecError::NotFrontmost(_)
        | ExecError::NoTargetApp
        | ExecError::PrepareRefused(_)
        | ExecError::TargetUnknown(_)
        | ExecError::ClickDisabled
        | ExecError::UnknownRoutine(_)
        | ExecError::Unlocated(_)
        | ExecError::WrongAppInFront(_)
        | ExecError::NoWindow(_) => reflex_act::outcome::of_error(e),
    }
}

/// The app an executor error names, when it names one.
pub fn app_of_error(e: &ExecError) -> Option<&reflex_types::AppId> {
    match e {
        ExecError::NotFrontmost(a)
        | ExecError::WrongAppInFront(a)
        | ExecError::NoWindow(a)
        | ExecError::UnverifiedApp(a) => Some(a),
        ExecError::Act(_)
        | ExecError::Ax(_)
        | ExecError::Render(_)
        | ExecError::Predicate(_)
        | ExecError::InvalidRoutine(_)
        | ExecError::NoTargetApp
        | ExecError::PrepareRefused(_)
        | ExecError::TargetUnknown(_)
        | ExecError::ClickDisabled
        | ExecError::UnknownRoutine(_)
        | ExecError::Unlocated(_) => None,
    }
}

/// The one line the overlay and the status line show for a kind that is
/// about one app, with `app` its display name. The one table of these
/// lines; `None` for the other kinds, whose line comes from the run.
pub fn user_line(kind: &str, app: &str) -> Option<String> {
    let line = match kind {
        WRONG_APP_IN_FRONT => format!("{app} was not in front, so nothing was sent."),
        NO_WINDOW => format!("{app} has no window here to type into."),
        APP_UNREACHABLE => format!("{app} is not responding yet."),
        UNVERIFIED_APP => {
            format!("{app} is running from an unexpected location. Quit that copy and try again.")
        }
        _ => return None,
    };
    Some(line)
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
            (ExecError::UnverifiedApp("notes".into()), UNVERIFIED_APP),
            (ExecError::NoWindow("notes".into()), NO_WINDOW),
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
    fn app_kinds_have_one_short_line() {
        assert_eq!(
            user_line(UNVERIFIED_APP, "Notes").as_deref(),
            Some("Notes is running from an unexpected location. Quit that copy and try again.")
        );
        assert_eq!(
            user_line(WRONG_APP_IN_FRONT, "Notes").as_deref(),
            Some("Notes was not in front, so nothing was sent.")
        );
        assert_eq!(
            user_line(NO_WINDOW, "Notes").as_deref(),
            Some("Notes has no window here to type into.")
        );
        assert_eq!(
            user_line(APP_UNREACHABLE, "Notes").as_deref(),
            Some("Notes is not responding yet.")
        );
        assert_eq!(user_line(NO_MATCH, "Notes"), None);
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
