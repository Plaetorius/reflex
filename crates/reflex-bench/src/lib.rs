//! The Reflex benchmark (WP13).
//!
//! Every latency or accuracy number in the docs is either measured by this
//! crate, with the command that produced it, or labeled "target".
//!
//! - [`log`]: the JSONL log. [`JsonlRecorder`] implements
//!   [`reflex_types::Recorder`]; [`read_logs`] loads logs back and skips
//!   corrupt lines without printing them.
//! - [`stats`]: nearest-rank percentiles.
//! - [`summarize`]: p50/p95 of the seven clocks per path (tier × backend ×
//!   rung), tier 3 split into client, network and model time, connection
//!   once per session, success rates.
//! - [`task`], [`target`], [`suite`]: the task file, the boundary to the
//!   thing being driven, and the runner. [`fixture`] is the only target.
//! - [`confirm`]: confirmations, false-confirmation rate and missed
//!   irreversible actions against the task file's labels.
//! - [`reaction`]: the moving-target click test.
//! - [`inject`]: failure injection for H10.
//! - [`replay`]: the timeline of one task from a log.
//! - [`request`]: time-to-done per request (amendment 2), the route chooser
//!   and route learning; [`learn`]: the route learning check.
//! - [`h13`], [`cost`]: the H13 policy harness on a simulated cost model.
//! - [`measure`]: `reflex-bench results`, the one command that produces
//!   the measured numbers for the docs; [`matching`] runs the real matcher
//!   on the matcher and misheard corpora of `reflex-match`; [`results`]
//!   writes the JSON and Markdown files and compares two of them;
//!   [`provenance`] records the commit and the machine; [`pending`] lists
//!   what is specified but needs real apps, recordings or Freefall.
//! - [`compare`]: the comparison with Freefall on real apps: task file,
//!   plan, runner and report. It runs only when the human starts it with
//!   `--i-am-at-the-keyboard`.
//!
//! Nothing in this crate posts real input: the only input sink it ever
//! builds is the fixture's in-memory world, wrapped at most by the
//! decorators in [`sinks`]. `compare run` drives real apps only through
//! other programs (`reflex run --real`, the human's agent and check
//! commands), started from [`compare::process`], the one file allowed to
//! start a process. See the README, "No real input".
#![forbid(unsafe_code)]

pub mod compare;
pub mod confirm;
pub mod cost;
pub mod fixture;
pub mod h13;
pub mod inject;
pub mod learn;
pub mod log;
pub mod matching;
pub mod measure;
pub mod pending;
pub mod provenance;
pub mod reaction;
pub mod replay;
pub mod request;
pub mod results;
pub mod sinks;
pub mod stats;
pub mod suite;
pub mod summarize;
pub mod table;
pub mod target;
pub mod task;

pub use log::{read_logs, BenchLine, JsonlRecorder, LoadedLog, TaggedRecorder};
