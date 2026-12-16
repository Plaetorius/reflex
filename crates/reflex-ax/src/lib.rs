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
//!
//! Everything except `MacAx` compiles on any platform. Platform code sits
//! behind the `AxSource` trait so Windows and Linux can follow.

mod checker;
mod eval;
#[cfg(test)]
mod fake;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod locate;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod menus;
mod record;
mod scan;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod search;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod walk;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod signing;

pub use checker::{EventChecker, QuickCheck, DEFAULT_SLICE};
pub use eval::{
    eval, explain, explain_redacting, judge, judge_knowing, proven, proven_knowing, RunningFacts,
    Truth,
};
pub use locate::{Identity, Refusal};
pub use record::{
    hide_unsafe_identifier, hide_unsafe_identifiers, identifier_is_safe_to_record, ShownTexts,
    HIDDEN_IDENTIFIER,
};
pub use scan::{scan_url_schemes, AppSchemes, ScanReport, SkippedBundle};
pub use walk::{Cut, CutReason};

#[cfg(target_os = "macos")]
pub use mac::{front_pid, LocateError, MacAx, MacAxConfig, MacElement, MacSubscription};
#[cfg(target_os = "macos")]
pub use signing::{copy_is_accepted, process_is_accepted, ProcessIdentity};
