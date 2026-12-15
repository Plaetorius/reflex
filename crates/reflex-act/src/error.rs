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
    /// A live mode needs a target app and none was given or frontmost.
    #[error("no target app: none was given and the frontmost app is unknown")]
    NoTargetApp,
}

impl ExecError {
    /// True when this error is a live-mode refusal: the stop key cannot be
    /// monitored, or the process has no accessibility permission.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            ExecError::Act(ActError::NoKillSwitch) | ExecError::Ax(AxError::NotTrusted)
        )
    }
}
