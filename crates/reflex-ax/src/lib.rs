//! The accessibility layer of Reflex and its model-free checker.
//!
//! - [`eval`] and [`explain`]: a pure evaluator for
//!   [`reflex_types::Predicate`] on an [`reflex_types::AxTree`].
//! - [`EventChecker`]: a [`reflex_types::Checker`] that evaluates a
//!   postcondition when the app reports a change, with no polling of the
//!   tree and no model.
//! - [`scan_url_schemes`]: reads the URL schemes every app bundle under a
//!   directory registers.
//! - `MacAx` (macOS only): an [`reflex_types::AxSource`] over the macOS
//!   Accessibility API (`AXUIElement`, `AXObserver`).
//! - [`AppActivations`] and [`ActivationHistory`]: where "switch back" goes,
//!   from app activation notifications (`MacActivations` on macOS).
//! - [`WindowControl`] and [`perform`]: direct window actions (minimize,
//!   full screen, close, raise) and hiding an app, each with a typed error
//!   that says when to fall back to keys and a post-state to check.
//!   [`WithWindows`] adds fake windows and hidden flags to any source, so
//!   `window.minimized`, `window.full_screen` and `hidden(app)` can be
//!   checked in tests.
//! - [`FrameReader`]: the on-screen [`Frame`] of one element, read on
//!   demand and never stored in a tree ([`FakeFrames`] for tests).
//! - [`dialog_context`]: the dialog text around an element that the safety
//!   gate is given, one rule for the executor and the learner.
//!
//! Everything except `MacAx` compiles on any platform. Platform code sits
//! behind the `AxSource` trait so Windows and Linux can follow.

mod apps;
mod checker;
mod dialog;
mod eval;
#[cfg(test)]
mod fake;
mod frame;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod locate;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod menus;
mod record;
mod scan;
mod scope;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod search;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod walk;
mod web;
mod windows;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod mac_apps;
#[cfg(target_os = "macos")]
mod mac_windows;
#[cfg(target_os = "macos")]
mod signing;

pub use apps::{Activation, ActivationHistory, AppActivations, FakeActivations};
pub use checker::{EventChecker, QuickCheck, DEFAULT_SLICE};
pub use dialog::{dialog_context, CONTEXT_CEILING_CHARS};
pub use eval::{
    eval, explain, explain_redacting, judge, judge_knowing, proven, proven_knowing, RunningFacts,
    Truth,
};
pub use frame::{FakeFrames, Frame, FrameError, FrameReader, FrameTarget};
pub use locate::{Identity, Refusal};
pub use record::{
    hide_unsafe_identifier, hide_unsafe_identifiers, identifier_is_safe_to_record, ShownTexts,
    HIDDEN_IDENTIFIER,
};
pub use scan::{scan_url_schemes, AppSchemes, ScanReport, SkippedBundle};
pub use scope::front_window_view;
pub use walk::{Cut, CutReason};
pub use web::{
    known_native, sparse, SPARSE_WEB_NODES, SPARSE_WINDOW_NODES, WAKE_PAUSE, WAKE_REREADS,
};
pub use windows::{
    perform, perform_hide, FakeWindow, FakeWindowRef, FakeWindows, Performed, WindowAction,
    WindowControl, WindowError, WindowState, WithWindows,
};

#[cfg(target_os = "macos")]
pub use mac::{front_pid, LocateError, MacAx, MacAxConfig, MacElement, MacSubscription};
#[cfg(target_os = "macos")]
pub use mac_apps::MacActivations;
#[cfg(target_os = "macos")]
pub use mac_windows::MacWindow;
#[cfg(target_os = "macos")]
pub use signing::{copy_is_accepted, process_is_accepted, ProcessIdentity};
