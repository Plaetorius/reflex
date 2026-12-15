//! `reflex-log`: a tiny local logger for the requests one user speaks or types,
//! with a labeling flow and a report that answers hypotheses H1 and H2.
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
mod error;
pub mod label;
mod record;
pub mod report;
mod store;
pub mod time;

pub use error::{Error, Result};
pub use label::{label_selected, label_session, LabelSummary, Selection};
pub use record::{tier_from_number, tier_number, Label, Record, Source};
pub use report::{render_text, Report, Verdict};
pub use store::{CorruptLine, Log, Store};
