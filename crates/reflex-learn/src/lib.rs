//! The learner (WP10): makes the second time fast.
//!
//! A request no routine covers is solved by tier 3, a cloud model. When
//! that run succeeded and every step passed a deterministic check, the
//! learner turns it into a routine tier 1 can run with no model:
//!
//! 1. [`TraceRecorder`] collects the run as a [`reflex_types::Trace`]: each
//!    action, the accessibility state before and after it, and each check
//!    outcome. Typed text and secure values never reach the trace.
//! 2. [`Lifter`] makes one offline model call that proposes a routine, and
//!    [`check_lifted`] accepts it only if it is exactly the trace,
//!    generalized: same steps, same checks, same risk labels, user content
//!    only as slot placeholders. See [`check`] for every rule.
//! 3. [`Learner`] writes the run's entities to the entity cache and stores
//!    the routine in `shadow`.
//! 4. [`next_state`] / [`record_run`] promote it to `active` after a
//!    passing replay with a different slot value and two clean runs, and
//!    demote it on a failed check. Counting only, no model.
//!
//! Everything is behind traits from `reflex-types` ([`reflex_types::Store`],
//! [`reflex_types::LlmProvider`], [`reflex_types::SafetyGate`],
//! [`reflex_types::AxSource`], [`reflex_types::Recorder`]), so the app wires
//! it; this crate never opens a network connection itself.

pub mod check;
mod learner;
mod lift;
mod promote;
mod recorder;
mod risk;

pub use check::{check_lifted, Checked, LiftOutput};
pub use learner::{write_entities, LearnError, Learned, Learner};
pub use lift::{lift_input, parse_output, system_prompt, LiftConfig, LiftError, Lifted, Lifter};
pub use promote::{
    next_state, record_run, FingerprintOf, Reason, Run, RunResult, SlotFingerprint, Transition,
};
pub use recorder::{TraceRecorder, TraceSecrets};
pub use risk::{step_risks, UNRECORDED};

#[cfg(test)]
mod testkit;

#[cfg(test)]
mod tests;
