//! Why a step or a run failed.

use reflex_types::{ActError, AxError, ParseError, TemplateError};
use thiserror::Error;

/// Why the executor could not carry out a step or a run.
///
/// Wraps the shared error types so a refusal for a missing accessibility
/// permission ([`AxError::NotTrusted`]) is not flattened into a string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExecError {
    /// The sink, the kill switch or the user stopped the action. Holds
    /// [`ActError::NoKillSwitch`] when a live mode was refused because the
    /// stop key cannot be monitored.
    #[error(transparent)]
    Act(#[from] ActError),
    /// The accessibility layer failed. Holds [`AxError::NotTrusted`] when a
    /// live mode was refused because the process has no accessibility
    /// permission.
    #[error("accessibility: {0}")]
    Ax(#[from] AxError),
    /// A slot placeholder in the action or the postcondition could not be
    /// filled.
    #[error("cannot render the step: {0}")]
    Render(#[from] TemplateError),
    /// The step's postcondition is not a valid predicate.
    #[error("bad postcondition: {0}")]
    Predicate(#[from] ParseError),
    /// The routine has fatal validation issues and was not run.
    #[error("routine is invalid: {}", .0.join("; "))]
    InvalidRoutine(Vec<String>),
    /// The action posts input to whatever app is frontmost (a keyboard,
    /// scroll or pixel action in drive mode) and the target app was not
    /// frontmost in the state the gate judged, or that state could not be
    /// read. Nothing was delivered. Bring the app forward with an explicit
    /// earlier step (`launch`), or use background mode.
    #[error("{0} is not frontmost: drive-mode input would reach another app")]
    NotFrontmost(reflex_types::AppId),
    /// A live mode needs a target app and none was given or frontmost.
    #[error("no target app: none was given and the frontmost app is unknown")]
    NoTargetApp,
    /// PREPARE was refused: the routine or its verb frame is irreversible,
    /// so nothing is prepared before the end of the utterance and the gate.
    #[error("nothing is prepared for {0}")]
    PrepareRefused(String),
    /// The target was not found in a partial tree (the walk hit a limit or
    /// a subtree could not be read): it may sit in the part that was not
    /// read. Unknown, not absent: nothing was delivered, and the routine is
    /// not marked stale for it.
    #[error("{0} was not found, but the tree was read only in part: unknown, not absent")]
    TargetUnknown(String),
    /// A `click` step while pixel clicking is switched off
    /// (`ExecConfig::allow_click`, off by default). Refused before the
    /// gate; nothing was delivered and the pointer did not move.
    #[error(
        "pixel clicking is switched off (ExecConfig::allow_click); use an accessibility action"
    )]
    ClickDisabled,
    /// The store has no routine with this id, or could not be read.
    #[error("no routine {0}")]
    UnknownRoutine(String),
    /// The element the gate judged could not be reached in the app
    /// (`reflex_ax::MacAx::element_at` refused). Nothing was delivered; no
    /// other way of finding the element was tried.
    #[error("the target element was not reached: {0}")]
    Unlocated(Unlocated),
    /// A keyboard step (`press`, `type`) in drive mode, and the system's
    /// front process was not the target's (or could not be read) right
    /// before delivery, still after one activation. Nothing was posted.
    #[error("{0} is not the app in front: refusing to send keys another app would receive")]
    WrongAppInFront(reflex_types::AppId),
    /// A `type` step, or a key press without `cmd`/`ctrl`, and the target's
    /// tree shows no window to receive it (the window is on another Space,
    /// minimised, or the tree could not be read). Nothing was posted.
    /// Shortcuts with `cmd` or `ctrl` need no window.
    #[error("{0} shows no window to receive the keys")]
    NoWindow(reflex_types::AppId),
    /// The app has a verified location (`MacInput::register_at`) and a copy
    /// of it running, or just launched, comes from another path (a second
    /// copy in Downloads or a build folder, a translocated copy). It was
    /// not activated and nothing was sent to it.
    #[error("{0} runs from a copy other than the verified one")]
    UnverifiedApp(reflex_types::AppId),
}

/// Why the element a gated path names was not reached. Each case has its
/// own [`ExecError::kind`]. Carries no text from the screen.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Unlocated {
    /// The app now resolves to another process than the one the tree was
    /// read from.
    #[error("the app is now process {now}, the tree was read from process {tree:?}")]
    ProcessChanged {
        /// The process the tree was read from.
        tree: Option<i32>,
        /// The process the app resolves to now.
        now: i32,
    },
    /// The path does not address a node of the tree.
    #[error("the path does not address a node of the tree")]
    BadPath,
    /// The children at one level could not be listed.
    #[error("the children at depth {depth} could not be read")]
    Unreadable {
        /// Level in the path.
        depth: usize,
    },
    /// Matching would read more elements than allowed.
    #[error("matching the path would read too many elements")]
    TooLarge,
    /// No live element at one level has the identity the tree recorded.
    #[error("the app changed: nothing matches at depth {depth}")]
    Changed {
        /// Level in the path.
        depth: usize,
    },
    /// Several live elements at one level could be the target.
    #[error("{candidates} elements at depth {depth} cannot be told apart from the target")]
    Ambiguous {
        /// Level in the path.
        depth: usize,
        /// Live elements that match or could not be read.
        candidates: usize,
    },
}

impl Unlocated {
    /// The kind for records.
    pub fn kind(&self) -> &'static str {
        match self {
            Unlocated::ProcessChanged { .. } => "element_process_changed",
            Unlocated::BadPath => "element_bad_path",
            Unlocated::Unreadable { .. } => "element_unreadable",
            Unlocated::TooLarge => "element_too_large",
            Unlocated::Changed { .. } => "element_changed",
            Unlocated::Ambiguous { .. } => "element_ambiguous",
        }
    }
}

impl ExecError {
    /// The error's kind, a fixed word with no text from the screen, the
    /// request or the routine: what records and logs keep.
    pub fn kind(&self) -> &'static str {
        match self {
            ExecError::Act(e) => match e {
                ActError::Unsupported(_) => "unsupported",
                ActError::NotFound(_) => "not_found",
                ActError::Invalid(_) => "invalid",
                ActError::Stopped => "stopped",
                ActError::NotConfirmed(_) => "not_confirmed",
                ActError::NoKillSwitch => "no_kill_switch",
                ActError::Platform(_) => "platform",
                #[allow(unreachable_patterns)]
                _ => "act_other",
            },
            ExecError::Ax(e) => match e {
                AxError::NotTrusted => "not_trusted",
                AxError::AppNotFound(_) => "app_not_found",
                AxError::Ambiguous { .. } => "ambiguous_instances",
                AxError::Platform(_) => "ax_platform",
                #[allow(unreachable_patterns)]
                _ => "ax_other",
            },
            ExecError::Render(_) => "render",
            ExecError::Predicate(_) => "predicate",
            ExecError::InvalidRoutine(_) => "invalid_routine",
            ExecError::NotFrontmost(_) => "not_frontmost",
            ExecError::NoTargetApp => "no_target_app",
            ExecError::PrepareRefused(_) => "prepare_refused",
            ExecError::TargetUnknown(_) => "target_unknown",
            ExecError::ClickDisabled => "click_disabled",
            ExecError::UnknownRoutine(_) => "unknown_routine",
            ExecError::Unlocated(u) => u.kind(),
            ExecError::WrongAppInFront(_) => "wrong_app_in_front",
            ExecError::NoWindow(_) => "no_window",
            ExecError::UnverifiedApp(_) => "unverified_app",
        }
    }

    /// True when this error is a live-mode refusal: the stop key cannot be
    /// monitored, or the process has no accessibility permission.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            ExecError::Act(ActError::NoKillSwitch) | ExecError::Ax(AxError::NotTrusted)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{ExecError, Unlocated};
    use reflex_types::{AppId, AxError};
    use std::collections::BTreeSet;

    #[test]
    fn every_refusal_and_an_ambiguous_app_have_their_own_kind() {
        let refusals = [
            Unlocated::ProcessChanged {
                tree: Some(1),
                now: 2,
            },
            Unlocated::BadPath,
            Unlocated::Unreadable { depth: 1 },
            Unlocated::TooLarge,
            Unlocated::Changed { depth: 2 },
            Unlocated::Ambiguous {
                depth: 2,
                candidates: 3,
            },
        ];
        let kinds: BTreeSet<&str> = refusals
            .iter()
            .map(|u| ExecError::Unlocated(u.clone()).kind())
            .collect();
        assert_eq!(kinds.len(), refusals.len(), "{kinds:?}");
        let ambiguous = ExecError::Ax(AxError::Ambiguous {
            app: AppId::from("fixture"),
            instances: 2,
        });
        assert_eq!(ambiguous.kind(), "ambiguous_instances");
        assert!(!kinds.contains(ambiguous.kind()));
    }
}
