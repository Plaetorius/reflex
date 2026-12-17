//! The head-to-head comparison with another computer-use agent (Freefall),
//! on real apps, ready to run once the human says go. Nothing here runs on
//! its own.
//!
//! - [`tasks`]: the task file `compare/tasks.yaml` and its safety checks.
//! - [`run`]: the runner, behind the [`run::Host`] trait; `compare plan`
//!   prints what it would do; `compare run` refuses to start without
//!   `--i-am-at-the-keyboard`.
//! - [`report`]: one or two results files as a Markdown table.
//! - [`process`]: the real host. The one file of this crate that starts
//!   processes: the agent's command, the human's check command, `open -b`
//!   and `reflex run --real`. It never posts input or reads an
//!   accessibility tree itself.

pub mod process;
pub mod report;
pub mod run;
pub mod tasks;
