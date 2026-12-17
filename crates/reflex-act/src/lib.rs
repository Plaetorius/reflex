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
//!    source is trusted). In a routine run, a step with a predicate check
//!    and no risk label whose postcondition already holds is
//!    [`StepStatus::Skipped`]: no gate, no input (amendment 2).
//! 4. **Resolve and refuse.** One resolver finds the node the action lands
//!    on: the addressed node for `ax_press`, `ax_focus`, `ax_set` and
//!    `click`, the focused node for `type` and `press`, the row with that
//!    title for `choose`. Before the gate, a live run refuses an element
//!    action whose target is not in the snapshot (`NotFound`), text with a
//!    control character (`Invalid`), and drive-mode keyboard, scroll or
//!    pixel input when the target is not frontmost
//!    ([`ExecError::NotFrontmost`]). The gate is given the node's role and
//!    secure state, a label only when it is known, and the text of the
//!    dialog around the node.
//! 5. **Gate.** On `Confirm`, the [`reflex_types::Confirmer`] is asked with a
//!    short sentence (revealed text redacted when the target is secure or
//!    unknown). No means the step is [`StepStatus::NotConfirmed`] and the
//!    routine stops, with no escalation and no demotion. Dry run records
//!    the decision and never asks. Right before delivery the target is read
//!    again; if its identity changed the gate runs again, at most
//!    [`ExecConfig::max_regates`] times.
//!    Delivery: dry run never calls the sink. Background calls
//!    `perform(app, action, true)`, drive `perform(app, action, false)`,
//!    with a selector pinned to the gated node. Live modes refuse to start
//!    when the kill switch cannot monitor
//!    ([`reflex_types::ActError::NoKillSwitch`]) or the source is not
//!    trusted ([`reflex_types::AxError::NotTrusted`]).
//!    With an observer set ([`ExecutorBuilder::on_target`]), a live step
//!    that acts on an element first hands it a [`TargetHint`]: role, own
//!    title (none for a secure field), action, and its on-screen [`Frame`]
//!    read within [`TARGET_FRAME_BOUND`]. Nothing of it is recorded.
//!    When the sink has no accessibility press for an `ax_press` or `click`
//!    and the pixel route is switched on ([`ExecutorBuilder::pixel_route`],
//!    off by default), one click goes to the centre of the element's frame
//!    through the [`Pointer`]; see the crate README, "Pixel route". A
//!    pointer gesture (`pointer_click`, `drag`, `stroke`) goes through the
//!    pixel route alone, never the sink, and only when the route is on.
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
mod delivery;
mod doubles;
mod engine;
mod error;
mod executor;
pub mod outcome;
mod pixel;
mod prepare;
mod resolve;
mod results;
mod scope;
pub mod system;
mod target;
mod verify;

#[cfg(target_os = "macos")]
pub mod mac;

pub use config::{
    ExecConfig, Pauses, DEFAULT_BALANCED_PAUSE, DEFAULT_CHECK_TIMEOUT, DEFAULT_DELIBERATE_PAUSE,
    DEFAULT_LAUNCH_CHECK_TIMEOUT, DEFAULT_MAX_REGATES, DEFAULT_POLL, DEFAULT_USER_IDLE_WINDOW,
};
pub use context::{PriorConfirmation, RunContext};
/// For an [`reflex_types::InputSink`] inside `perform`: reports the precise
/// [`ExecError`] behind the `ActError` it returns (an app copy that is not
/// the verified one, an element not reached). The engine records it in
/// place of the flattened error. Ignored outside a delivery.
pub use delivery::report as report_delivery_failure;
pub use doubles::{AutoConfirmer, ManualKillSwitch, MemoryRecorder};
pub use engine::GATE_INPUTS_NOTE;
pub use error::{ExecError, Unlocated};
pub use executor::{Executor, ExecutorBuilder};
pub use pixel::{
    ClickHook, EventHook, FakePointer, HitElement, HitFn, MouseButton, Pointer, PointerEvent,
    ScreenPoint, WindowAt, WindowFn, DRAG_SETTLE, MAX_CLICKS, MAX_HOLD_MS, MAX_STROKE_POINTS,
    MOVE_STEP, WAIT_SLICE,
};
pub use prepare::{
    no_launch_reason, AppControl, AppProcess, Preparation, PrepareFor, Prepared, RECENT_QUIT,
    UNDO_WINDOW,
};
pub use resolve::{has_open_menu, MENU_SEPARATOR};
pub use results::{
    RouteResult, RouteSkip, RouteUsed, RunOutcome, RunStatus, RunSummary, SkipReason, StepOutcome,
    StepStatus, StepSummary, DELIVERED_UNVERIFIED,
};
pub use target::{Frame, TargetAction, TargetCallback, TargetHint, TARGET_FRAME_BOUND};
pub use verify::{ExecutorWorld, VersionReader};
