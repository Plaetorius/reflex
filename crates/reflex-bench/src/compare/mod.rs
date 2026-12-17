//! The head-to-head comparison with another computer-use agent (Freefall),
//! on real apps, ready to run once the human says go. Nothing here runs on
//! its own.
//!
//! - [`tasks`]: the task files and their safety rules (D29, D32, D64).
//! - [`bench`]: the bench folder (`~/Desktop/Reflex Bench`): the only place
//!   files are written, removed or checked.
//! - [`run`]: the runner, behind the [`run::Host`] trait; `compare plan`
//!   prints what it would do; `compare run` refuses to start without
//!   `--i-am-at-the-keyboard`.
//! - [`rundir`]: the run directory (manifest, runs, artifacts) and
//!   `audit`, `triage`, `diff` and `export-cases` on it.
//! - [`report`]: one or two results as a Markdown table, with the per-area
//!   gap table.
//! - [`process`]: the real host. The one file of this crate that starts
//!   processes: the agent's command, the human's check and snapshot
//!   commands, `open` and `reflex run --real`. It never posts input or
//!   reads an accessibility tree itself.
//! - [`cli`]: the subcommands, host-independent.
//! - [`sha256`]: the task file's hash.

pub mod baseline;
pub mod bench;
pub mod cli;
pub mod logcost;
pub mod modelout;
pub mod process;
pub mod report;
pub mod run;
pub mod rundir;
pub mod sha256;
pub mod tasks;
pub mod timing;
