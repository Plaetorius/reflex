//! `reflex-log`: the local request log of Reflex.
//!
//! - The running app records every request it handled through
//!   [`RequestLog`], an implementation of [`reflex_types::Recorder`]: the
//!   tier, the route, time-to-done, time-to-first-action and success.
//! - Requests can also be captured by hand (`add`, `capture`), for the
//!   one-week study.
//! - Both kinds share one JSONL file, which the CLI labels, reports on and
//!   follows (`tail`).
//!
//! The report answers hypotheses H1 and H2:
//!
//! - H1: 60% or more of requests resolve at tier 1 or 2 (kill under 30%).
//! - H2: the matcher fires the wrong routine under 1% of the time. This crate
//!   only provides H2's inputs (the routines requests map to); the matcher
//!   harness lives in `reflex-match`.
//!
//! Storage is one JSONL file. Appends write one whole line per `write` call on
//! a file opened in append mode. Rewrites (labeling) go through a temp file and
//! a rename. Nothing in this crate touches the network.
//!
//! Requests are private. Error messages and warnings produced here never
//! contain request text; only the labeling prompt and `export` print it, and
//! only to the writer the caller passes in.
#![forbid(unsafe_code)]

pub mod cli;
pub mod corrections;
mod error;
pub mod hash;
pub mod label;
pub mod outcomes;
mod record;
pub mod recorder;
pub mod report;
pub mod resolutions;
pub mod sound;
mod store;
pub mod tail;
pub mod time;

pub use error::{Error, Result};
pub use label::{label_selected, label_session, LabelSummary, Selection};
pub use record::{tier_from_number, tier_number, Label, Record, Source};
pub use recorder::{forget, redact_typed, LogOptions, RequestLog, REDACTED};
pub use report::{render_text, Confirmations, Report, Verdict};
pub use store::{
    CorruptLine, EntryRef, Log, Store, ACTIONS_FILE, CORRECTIONS_FILE, REQUESTS_FILE,
    RESOLUTIONS_FILE, SOUNDS_FILE,
};
