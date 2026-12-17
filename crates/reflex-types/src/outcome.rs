//! Request outcome kinds (`RequestRecord::outcome`): one fixed word per
//! way a request can end, decided from typed results only, never from a
//! message string. A kind never holds request text, screen text or a path.
//!
//! This is the only definition. The executor, the session and the log all
//! use these constants, so a new kind is added here and nowhere else.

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
/// The microphone may not be used: the permission was refused or never
/// given. Nothing was heard.
pub const MIC_NOT_PERMITTED: &str = "mic_not_permitted";
/// Step planning is not allowed for the app in front (it is not on the
/// user's list of apps whose tree may be sent), or no app was in front:
/// nothing was asked, connected or sent.
pub const PLAN_NOT_ALLOWED: &str = "plan_not_allowed";
/// The model suggested a routine and the user declined "Did you mean …?"
/// (or let it time out): nothing ran, nothing was learned (D38).
pub const PICK_DECLINED: &str = "pick_declined";

/// A new press or typed request replaced the request while it was in
/// progress (barge-in): it was stopped, and what it had done stays done.
pub const REPLACED: &str = "replaced";

/// The kinds the executor itself can end with.
pub const EXECUTOR: &[&str] = &[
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
    MIC_NOT_PERMITTED,
    PICK_DECLINED,
    PLAN_NOT_ALLOWED,
    REPLACED,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_distinct_plain_words_and_all_holds_the_executors() {
        for (i, k) in ALL.iter().enumerate() {
            assert!(!ALL[..i].contains(k), "{k} is listed twice");
            assert!(k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
        assert!(EXECUTOR.iter().all(|k| ALL.contains(k)));
    }
}
