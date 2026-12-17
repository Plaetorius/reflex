//! macOS input and kill switch (macOS only).
//!
//! - [`MacInput`]: an [`reflex_types::InputSink`] over Accessibility actions,
//!   Quartz keyboard and scroll events, `/usr/bin/open` and
//!   `NSRunningApplication`.
//! - [`MacKillSwitch`]: a [`reflex_types::KillSwitch`] over a listen-only
//!   event tap: Esc twice stops, real input counts as user activity.
//! - [`MacSystem`]: the system commands' means ([`crate::system`]).
//! - [`MacPointer`]: the pixel route's [`crate::Pointer`] (off unless the
//!   executor's pixel route is switched on).
//!
//! Neither calls an API that prompts for a permission.

mod ax;
mod ffi;
mod input;
mod keys;
mod killswitch;
mod layout;
mod pointer;
mod system;

pub use input::{
    yield_activation_to, ActivationHook, AppState, CallHandler, MacInput,
    DEFAULT_ACTIVATION_TIMEOUT, DEFAULT_LAUNCH_TIMEOUT, REFLEX_EVENT_TAG,
};
pub use killswitch::{input_monitoring_permitted, MacKillSwitch, DEFAULT_ESC_INTERVAL};
pub use pointer::MacPointer;
pub use system::{
    automation_consent, pasteboard_change_count, request_automation, MacAutomation, MacSystem,
    FINDER_BUNDLE, SCREENSHOT_BUNDLE, SYSTEM_EVENTS_BUNDLE,
};

/// True when this process has the Accessibility permission. Never prompts
/// (`AXIsProcessTrusted`, not `AXIsProcessTrustedWithOptions` with a prompt).
pub fn accessibility_trusted() -> bool {
    // SAFETY: a plain query with no arguments.
    unsafe { ffi::AXIsProcessTrusted() != 0 }
}
