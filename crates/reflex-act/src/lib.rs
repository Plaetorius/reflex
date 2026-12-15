//! The Reflex executor.
//!
//! [`Executor`] carries out a [`reflex_types::Routine`] or a stream of tier 3
//! plan steps. It owns the policy: the actuation ladder, the execution mode,
//! the safety gate and confirmations, the kill switch, the deterministic
//! check, recovery, records and pacing. An [`reflex_types::InputSink`] only
//! delivers input.
//!
//! # The step engine, in order
//!
//! 1. **Stop.** A stop request ([`reflex_types::KillSwitch::stop_requested`])
//!    or a cancelled token ends the step as [`StepStatus::Stopped`]. In
//!    drive mode the engine waits while the user was active within
//!    [`ExecConfig::user_idle_window`]; that wait is reported as
//!    [`StepOutcome::user_pause`] and kept out of `dispatch_us`.
//! 2. **Render.** The action and the postcondition are filled with slot
//!    values. A render error fails the step; it is never retried.
//! 3. **Observe.** The target app's tree is read (also in dry run, when the
//!    source is trusted). The element the action lands on gives the gate
//!    its label, role and secure flag: the addressed node for `ax_press`,
//!    `ax_focus`, `ax_set` and `click`, the focused node for `type` and
//!    `press`, the row with that title for `choose`. For a `press` whose
//!    focus is in a text field the label stays unknown: the tree has no
//!    reliable "default button" on every app.
//! 4. **Gate.** On `Confirm`, the [`reflex_types::Confirmer`] is asked with a
//!    short sentence (typed text redacted when the target is secure or
//!    unknown). No means the step is [`StepStatus::NotConfirmed`] and the
//!    routine stops, with no escalation and no demotion. Dry run records
//!    the decision and never asks.
//! 5. **Deliver.** Dry run never calls the sink. Background calls
//!    `perform(app, action, true)`, drive `perform(app, action, false)`.
//!    Live modes refuse to start when the kill switch cannot monitor
//!    ([`reflex_types::ActError::NoKillSwitch`]) or the source is not trusted
//!    ([`reflex_types::AxError::NotTrusted`]).
//! 6. **Check.** A predicate is waited for with the step's `timeout_ms` or
//!    [`ExecConfig::check_timeout`]. An unchecked step is recorded as debt.
//!    A step that declares `check: model` is also recorded as debt with kind
//!    `model`: this crate calls no model, so it is not checked here.
//! 7. **Recover** (amendment 1, change 5, decision D17). After a timeout or
//!    error, fresh state is read. If the postcondition holds on it, the step
//!    passed late. Otherwise the step is retried once, only when the gate
//!    allowed it without confirmation, it declares no risk, and the fresh
//!    tree equals the tree read just before delivery (ignoring the capture
//!    time). A second failure is [`StepStatus::CheckFailed`]; the run stops
//!    and asks the caller to escalate and demote.
//! 8. **Record.** One [`reflex_types::ActionRecord`] per step.
//! 9. **Pace.** A pause from [`Pauses`] for the speed mode, after the check,
//!    skipped in dry run and after the last step of a routine.
//!
//! The macOS input sink and kill switch are in the `mac` module (macOS
//! only): `MacInput` and `MacKillSwitch`.

mod config;
mod context;
mod doubles;
mod engine;
mod error;
mod executor;
mod outcome;

#[cfg(target_os = "macos")]
pub mod mac;

pub use config::{
    ExecConfig, Pauses, DEFAULT_BALANCED_PAUSE, DEFAULT_CHECK_TIMEOUT, DEFAULT_DELIBERATE_PAUSE,
    DEFAULT_POLL, DEFAULT_USER_IDLE_WINDOW,
};
pub use context::RunContext;
pub use doubles::{AutoConfirmer, ManualKillSwitch, MemoryRecorder};
pub use error::ExecError;
pub use executor::{Executor, ExecutorBuilder};
pub use outcome::{
    RouteSkip, RouteUsed, RunOutcome, RunStatus, SkipReason, StepOutcome, StepStatus,
};
