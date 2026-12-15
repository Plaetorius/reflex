//! Tier 3 as the matcher sees it, and the injected clock.
//!
//! The matcher does not use [`reflex_types::Planner`] directly. A planner
//! streams plan steps to a callback that must gate, run and check each one
//! and needs an [`reflex_types::Observer`] of the screen: that is the
//! executor's job, and this crate never executes. The matcher only needs to
//! start tier 3, learn when it is confident (it has a plan to follow), and
//! cancel it when tier 2 wins the race. [`Escalator`] is that much. The app
//! implements it on top of a `Planner`: start `plan` on a thread, return
//! once the first step arrives, and keep the stream for the executor.

use reflex_types::{CancelToken, RoutineId};
use serde::Serialize;
use thiserror::Error;

/// What tier 3 is given.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EscalationRequest {
    /// The final transcript or the typed request.
    pub text: String,
    /// Time of the first event of the utterance, in Unix milliseconds.
    pub utterance_start_unix_ms: u64,
    /// Time of the final transcript, in Unix milliseconds.
    pub now_unix_ms: u64,
    /// The routine tier 2 leaned towards, when it had one. A hint, not an
    /// instruction.
    pub hint: Option<RoutineId>,
}

/// Tier 3 took the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Escalation {
    /// The escalator's handle for the running plan, for the caller.
    pub id: String,
    /// A short description, for logs.
    pub note: String,
}

/// Tier 3 could not take the request.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EscalateError {
    /// Cancelled because tier 2 won.
    #[error("cancelled")]
    Cancelled,
    /// Tier 3 is not available or failed.
    #[error("tier 3 failed: {0}")]
    Failed(String),
}

/// Starts tier 3 for a request and returns once it is confident.
///
/// Called from a worker thread. Must poll `cancel` at every pause and return
/// [`EscalateError::Cancelled`] promptly once it is set.
pub trait Escalator: Send + Sync {
    /// Starts tier 3 and returns when it has a plan to follow.
    fn escalate(
        &self,
        request: &EscalationRequest,
        cancel: &CancelToken,
    ) -> Result<Escalation, EscalateError>;
}

/// The time source of decisions made after a model call.
///
/// Tier 1 takes time from the transcript events. Tier 2 and tier 3 take a
/// while, so their decisions are stamped by this clock, which tests replace
/// with a fixed one.
pub trait Clock: Send + Sync {
    /// The current time in Unix milliseconds.
    fn now_unix_ms(&self) -> u64;
}

/// The wall clock, [`reflex_types::now_unix_ms`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_ms(&self) -> u64 {
        reflex_types::now_unix_ms()
    }
}

/// A clock that always says the same time.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub u64);

impl Clock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        self.0
    }
}
