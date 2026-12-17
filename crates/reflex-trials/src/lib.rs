//! Real-app trials of Reflex (D29).
//!
//! Phase 1 (`observe`) reads the accessibility trees of Notes and Obsidian,
//! and of the fixture for comparison, and reports their shape, speed and
//! events. Phase 2 (`act`) runs marked, additive trial routines from
//! `trials/*.yaml` through the real `Executor`, `WordGate` and
//! `EventChecker`, and reports time-to-done, confirmations and failures.
//!
//! Privacy is built in, not left to discipline: everything this crate
//! prints or saves goes through [`shape`], which keeps roles, counts,
//! flags, length buckets and filtered developer identifiers, never a
//! title, value, description or window title. The only text a result holds
//! is ours: probe names, predicates, the trial's own marked line.
//!
//! Nothing here touches a real app unless a command is run with
//! `--i-understand-this-drives-real-apps`, and nothing acts without
//! `--real`. A browser trial is deferred at the human's request.

pub mod apps;
pub mod check;
pub mod cleanup;
pub mod confirm;
#[cfg(target_os = "macos")]
pub mod host;
pub mod observe;
pub mod report;
pub mod shape;
pub mod stats;
pub mod trials;
