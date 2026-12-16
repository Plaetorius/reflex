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
