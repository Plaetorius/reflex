//! The comparison runner: setup, request, polled check, cleanup, per task
//! and per repeat, under a spend budget.
//!
//! Everything that touches the machine goes through [`Host`]. The real
//! host is [`super::process::ProcessHost`]; tests use a fake. The runner
//! itself starts nothing.

use super::baseline::{BaseStep, Fingerprint, BASELINE};
use super::tasks::{Area, Category, CompareFile, CompareTask, FileCheck, Step};
use crate::provenance::{Commit, LoadRecord, Machine};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The flag `compare run` refuses to start without.
pub const AT_KEYBOARD_FLAG: &str = "--i-am-at-the-keyboard";

/// Which agent a run drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// Reflex, through `reflex run --real`.
    Reflex,
    /// Another agent, through the human's command template.
    External,
}

impl AgentKind {
    /// The name on the command line and in results.
    pub fn name(self) -> &'static str {
        match self {
            AgentKind::Reflex => "reflex",
            AgentKind::External => "external",
        }
    }

    /// The marker's first letter.
    fn letter(self) -> char {
        match self {
            AgentKind::Reflex => 'R',
            AgentKind::External => 'E',
        }
    }
}

impl std::str::FromStr for AgentKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "reflex" => Ok(AgentKind::Reflex),
            "external" => Ok(AgentKind::External),
            o => Err(format!("{o:?} is not reflex or external")),
        }
    }
}

/// What the agent's process is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    /// Still running.
    Running,
    /// It ended; `ok` is a zero exit status.
    Exited {
        /// Zero exit status.
        ok: bool,
    },
}

/// Everything the runner does to the machine.
pub trait Host {
    /// Monotonic time since the host was made.
    fn now(&self) -> Duration;
    /// Wall clock, Unix milliseconds (for matching spend records).
    fn unix_ms(&self) -> u64;
    /// Sleeps.
    fn sleep(&mut self, d: Duration);
    /// Starts the agent on one request. At most one runs at a time.
    fn start_agent(&mut self, request: &str) -> Result<(), String>;
    /// The agent's state.
    fn agent_status(&mut self) -> AgentStatus;
    /// Stops the agent if it still runs.
    fn stop_agent(&mut self);
    /// Reads the app's tree and evaluates the predicate: `Some(true)` holds,
    /// `Some(false)` does not, `None` unknown (a partial read could not
    /// decide; the check command's exit status 3). `Err` on an error.
    fn check(&mut self, app: &str, predicate: &str) -> Result<Option<bool>, String>;
    /// Runs one setup or cleanup step (`leave` is never passed).
    fn step(&mut self, step: &Step) -> Result<(), String>;
    /// Reflex's estimated spend between two times (Unix ms, inclusive),
    /// from its spend ledger. `Err` when the ledger cannot be read.
    fn reflex_spend(&mut self, from_unix_ms: u64, to_unix_ms: u64) -> Result<f64, String>;
    /// Evaluates checks on bench files.
    fn files(&mut self, _checks: &[FileCheck]) -> Result<bool, String> {
        Err("this host has no bench folder".into())
    }
    /// The agent's standard output so far (for `expect_output`).
    fn output_so_far(&mut self) -> String {
        String::new()
    }
    /// The agent's output and exit code, once it has ended or been stopped.
    fn take_output(&mut self) -> AgentOutput {
        AgentOutput::default()
    }
    /// What the check command printed last time.
    fn last_check_output(&mut self) -> String {
        String::new()
    }
    /// The app's accessibility tree as the snapshot command prints it;
    /// `None` without `--snapshot-cmd`.
    fn snapshot(&mut self, _app: &str) -> Option<String> {
        None
    }
    /// Reflex's request log lines written between two times; `None` when
    /// unreadable or not asked for.
    fn reflex_log(&mut self, _from_unix_ms: u64, _to_unix_ms: u64) -> Option<String> {
        None
    }
    /// External log files changed between two times: (file name, bytes).
    fn external_logs(&mut self, _from_unix_ms: u64, _to_unix_ms: u64) -> Vec<(String, Vec<u8>)> {
        Vec::new()
    }
    /// Runs one fixed baseline step; returns what the human should know.
    fn base_step(&mut self, _step: BaseStep) -> Result<Vec<String>, String> {
        Err("this host has no baseline".into())
    }
    /// The state now: front app, bench app windows, bench folder entries.
    fn fingerprint(&mut self) -> Result<Fingerprint, String> {
        Err("this host has no baseline".into())
    }
    /// Runs `--external-reset-cmd` (the external agent's own state back to
    /// a fixed start); `None` when none was given. `Ok` carries its exit
    /// status.
    fn reset_external(&mut self) -> Option<Result<i32, String>> {
        None
    }
    /// Reflex's token counts between two times, from its spend ledger;
    /// `None` when unreadable.
    fn reflex_tokens(&mut self, _from_unix_ms: u64, _to_unix_ms: u64) -> Option<Tokens> {
        None
    }
    /// Where the next agent start writes Reflex's model output
    /// (`--model-output-file`); `None` after the run.
    fn set_model_output(&mut self, _path: Option<&std::path::Path>) {}
}

/// Token counts of model calls, summed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Calls.
    pub calls: u64,
    /// Input tokens neither read from nor written to a cache.
    pub input: u64,
    /// Input tokens written to the cache.
    pub cache_write: u64,
    /// Input tokens read from the cache.
    pub cache_read: u64,
    /// Output tokens.
    pub output: u64,
}

impl Tokens {
    /// Adds another count.
    pub fn add(&mut self, o: &Tokens) {
        self.calls += o.calls;
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }
}

/// What the agent printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentOutput {
    /// Standard output.
    pub stdout: Vec<u8>,
    /// Standard error.
    pub stderr: Vec<u8>,
    /// Exit code, when it ended on its own.
    pub exit_code: Option<i32>,
}

/// Everything kept for one run besides its record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Artifacts {
    /// The agent's output.
    pub output: AgentOutput,
    /// The check command's last output.
    pub check_output: String,
    /// The tree before the request.
    pub snapshot_before: Option<String>,
    /// The tree after the run.
    pub snapshot_after: Option<String>,
    /// Reflex's request log lines of the run's window.
    pub reflex_log: Option<String>,
    /// External log files changed during the run.
    pub external_logs: Vec<(String, Vec<u8>)>,
}

/// Where each run's record and artifacts go (a run directory).
pub trait RunSink {
    /// Saves the artifacts; returns their path relative to the run
    /// directory.
    fn artifacts(&mut self, record: &RunRecord, artifacts: &Artifacts) -> Result<String, String>;
    /// A new path, not yet taken, for Reflex's model output of this task
    /// run, inside its artifacts folder (made private), and that path
    /// relative to the run directory. `None` when this sink keeps none.
    fn model_output_path(
        &mut self,
        _task: &str,
        _repeat: u32,
    ) -> Result<Option<(std::path::PathBuf, String)>, String> {
        Ok(None)
    }
    /// Appends the finished record (flushed).
    fn append(&mut self, record: &RunRecord) -> Result<(), String>;
}

/// Settings of one `compare run`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunConfig {
    /// The agent.
    pub agent: AgentKind,
    /// A label for reports, for example `freefall 9f629e4`.
    pub label: Option<String>,
    /// The agent command as recorded (no absolute path).
    pub agent_command: String,
    /// The check command as recorded (no absolute path).
    pub check_command: String,
    /// The task file as shown.
    pub tasks_name: String,
    /// Runs per task.
    pub repeats: u32,
    /// Stop once this much is spent (estimate, US dollars).
    pub budget_usd: f64,
    /// External agent only: the human's estimate of one task's cost.
    pub external_cost_usd: Option<f64>,
    /// External agent only: run with the cost unknown (no budget stop on
    /// the agent's own spend).
    pub cost_unknown_ok: bool,
    /// Per-task limit, from the request's start.
    pub timeout: Duration,
    /// Time between two checks.
    pub poll: Duration,
    /// How long the check is still polled after the agent's process ends,
    /// and how long a finished run waits for the process to end.
    pub settle: Duration,
    /// `--i-am-at-the-keyboard` was given.
    pub at_keyboard: bool,
    /// Run the tasks marked `outside_d29` too.
    pub allow_outside_d29: bool,
    /// Suffix of every marker, unique per session.
    pub session: String,
    /// Only these task ids (`--only`).
    pub only: Option<Vec<String>>,
    /// Only tasks of this difficulty (`--difficulty`).
    pub difficulty: Option<u8>,
    /// Apply the baseline ([`super::baseline`]) before every task run and
    /// record a fingerprint after its setup.
    pub baseline: bool,
    /// `--keep-model-output`: each Reflex task run writes its model output
    /// into its artifacts folder.
    pub keep_model_output: bool,
}

impl RunConfig {
    /// Defaults for everything but the agent and its commands.
    pub fn new(agent: AgentKind) -> RunConfig {
        RunConfig {
            agent,
            label: None,
            agent_command: String::new(),
            check_command: String::new(),
            tasks_name: super::tasks::BUILTIN_NAME.into(),
            repeats: 1,
            budget_usd: 0.0,
            external_cost_usd: None,
            cost_unknown_ok: false,
            timeout: Duration::from_secs(60),
            poll: Duration::from_millis(250),
            settle: Duration::from_secs(3),
            at_keyboard: false,
            allow_outside_d29: false,
            session: "0000".into(),
            only: None,
            difficulty: None,
            baseline: false,
            keep_model_output: false,
        }
    }

    /// The tasks this configuration runs, in file order. `Err` names an
    /// `--only` id that is not in the file.
    pub fn selected<'a>(&self, file: &'a CompareFile) -> Result<Vec<&'a CompareTask>, String> {
        if let Some(only) = &self.only {
            for id in only {
                if !file.tasks.iter().any(|t| &t.id == id) {
                    return Err(format!("--only: no task {id:?} in the task file"));
                }
            }
        }
        Ok(file
            .runnable(self.allow_outside_d29)
            .into_iter()
            .filter(|t| self.only.as_ref().is_none_or(|o| o.contains(&t.id)))
            .filter(|t| self.difficulty.is_none_or(|d| t.difficulty == Some(d)))
            .collect())
    }

    /// Why this configuration may not start, if it may not.
    pub fn refusal(&self) -> Option<String> {
        if !self.at_keyboard {
            return Some(format!(
                "refused: this drives real apps with real input. Run it only in a time window you \
                 chose, at the keyboard, and say so with {AT_KEYBOARD_FLAG}"
            ));
        }
        if !(self.budget_usd.is_finite() && self.budget_usd > 0.0) {
            return Some("refused: give --budget-usd, a positive amount".into());
        }
        if self.repeats == 0 {
            return Some("refused: --repeats must be at least 1".into());
        }
        if self.timeout.is_zero() || self.poll.is_zero() {
            return Some("refused: the timeout and the poll interval must be positive".into());
        }
        if self.agent == AgentKind::External {
            match self.external_cost_usd {
                Some(c) if !(c.is_finite() && c >= 0.0) => {
                    return Some("refused: --external-cost-usd must be 0 or more".into());
                }
                None if !self.cost_unknown_ok => {
                    return Some(
                        "refused: give --external-cost-usd (your estimate of one task's cost) \
                         or --cost-unknown to record the cost as unknown; with an unknown cost \
                         the budget stops only on Reflex's own spend"
                            .into(),
                    );
                }
                _ => {}
            }
        }
        None
    }
}

/// Why a run failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// A setup step failed; the request was not sent.
    SetupFailed,
    /// The check already held after setup: the run was not exercised.
    CheckTrueBefore,
    /// The check could not be read (three times in a row, or before the
    /// request).
    CheckError,
    /// The agent could not start, or ended with an error before the check
    /// held.
    AgentError,
    /// The agent ended without error and the check did not hold within
    /// the settle time.
    AgentExited,
    /// The check did not hold within the timeout; the agent was stopped.
    Timeout,
    /// Every reading of the check (before the request, or every one after
    /// it) was unknown: the check could not tell, which says nothing about
    /// the agent.
    CheckUnknown,
    /// Not run: setup failed for this app too many times in a row
    /// ([`APP_SETUP_FAILURES`]), so the app counts as unavailable.
    SkippedAppUnavailable,
}

/// Setup failures in a row for one app after which its remaining tasks are
/// skipped as [`FailureKind::SkippedAppUnavailable`].
pub const APP_SETUP_FAILURES: usize = 5;

/// Readings of the check before the request while it stays unknown or
/// fails (an app that does not answer yet, as TextEdit did in run 2).
pub const BEFORE_TRIES: usize = 3;

impl FailureKind {
    /// The name in results and reports.
    pub fn name(self) -> &'static str {
        match self {
            FailureKind::SetupFailed => "setup_failed",
            FailureKind::CheckTrueBefore => "check_true_before",
            FailureKind::CheckError => "check_error",
            FailureKind::AgentError => "agent_error",
            FailureKind::AgentExited => "agent_exited",
            FailureKind::Timeout => "timeout",
            FailureKind::CheckUnknown => "check_unknown",
            FailureKind::SkippedAppUnavailable => "skipped_app_unavailable",
        }
    }

    /// The run says nothing about the agent: it was not sent, or the check
    /// could not be read or told. Reports leave these out of judged rates.
    pub fn says_nothing_about_the_agent(self) -> bool {
        matches!(
            self,
            FailureKind::SetupFailed
                | FailureKind::CheckTrueBefore
                | FailureKind::CheckError
                | FailureKind::CheckUnknown
                | FailureKind::SkippedAppUnavailable
        )
    }
}

/// Why a whole run stopped before its last task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The budget was reached, or the next task's estimate would pass it.
    Budget,
    /// A cleanup step failed (results written before cleanup failures were
    /// recorded per task; no longer used to stop a run).
    CleanupFailed,
    /// Reflex's spend ledger could not be read, so the budget could not be
    /// kept.
    SpendUnreadable,
}

/// One run of one task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    /// Task id.
    pub task: String,
    /// Its category.
    pub category: Category,
    /// Which repeat, from 1.
    pub repeat: u32,
    /// The marker of this run.
    pub mark: String,
    /// The check held within the timeout.
    pub success: bool,
    /// Seconds from the agent's start to the check reading true
    /// (millisecond resolution); `None` unless successful.
    pub seconds: Option<f64>,
    /// The agent's estimated cost: from Reflex's ledger, or the human's
    /// per-task estimate; `None` when unknown.
    pub cost_usd: Option<f64>,
    /// Reflex spend during setup and cleanup (a setup request that missed
    /// tier 1 would show here).
    pub overhead_usd: f64,
    /// Why it failed.
    pub failure: Option<FailureKind>,
    /// Every cleanup step ran without error.
    pub cleanup_ok: bool,
    /// A cleanup step failed (the opposite of `cleanup_ok`, said plainly);
    /// the run went on and the task is in `left_for_human`.
    #[serde(default)]
    pub cleanup_failed: bool,
    /// The task's area.
    #[serde(default)]
    pub area: Option<Area>,
    /// The task's difficulty.
    #[serde(default)]
    pub difficulty: Option<u8>,
    /// The app the check reads.
    #[serde(default)]
    pub app: String,
    /// The request as sent.
    #[serde(default)]
    pub request: String,
    /// When setup started and ended, Unix ms.
    #[serde(default)]
    pub setup_start_ms: Option<u64>,
    /// See `setup_start_ms`.
    #[serde(default)]
    pub setup_end_ms: Option<u64>,
    /// When the agent started, Unix ms.
    #[serde(default)]
    pub agent_start_ms: Option<u64>,
    /// When the agent ended or was stopped, Unix ms.
    #[serde(default)]
    pub agent_exit_ms: Option<u64>,
    /// When the check first held, Unix ms.
    #[serde(default)]
    pub first_true_ms: Option<u64>,
    /// Every check reading: the one before the request, then each poll.
    #[serde(default)]
    pub polls: Vec<Poll>,
    /// The agent's exit code, when it ended on its own.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// The artifacts' folder, relative to the run directory.
    #[serde(default)]
    pub artifacts: Option<String>,
    /// The state after baseline and setup, the marker written `{mark}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    /// Why the baseline failed (the run is then `setup_failed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_error: Option<String>,
    /// What the baseline left for the human (documents not the bench's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baseline_notes: Vec<String>,
    /// Reflex's token counts over the agent's window, from its spend
    /// ledger (not recorded by runners before this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// Reflex's model output file (`--keep-model-output`): its name,
    /// presence and SHA-256, never its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_output: Option<super::modelout::ModelOutputRecord>,
    /// The setup step that failed and why (the run is `setup_failed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_error: Option<String>,
}

impl RunRecord {
    /// A record of a task's run before anything happened.
    pub fn new(task: &CompareTask, repeat: u32, mark: &str) -> RunRecord {
        RunRecord {
            task: task.id.clone(),
            category: task.category,
            repeat,
            mark: mark.to_owned(),
            success: false,
            seconds: None,
            cost_usd: None,
            overhead_usd: 0.0,
            failure: None,
            cleanup_ok: true,
            cleanup_failed: false,
            area: task.area,
            difficulty: task.difficulty,
            app: task.app.clone(),
            request: task.request_for(mark),
            setup_start_ms: None,
            setup_end_ms: None,
            agent_start_ms: None,
            agent_exit_ms: None,
            first_true_ms: None,
            polls: Vec::new(),
            exit_code: None,
            artifacts: None,
            fingerprint: None,
            baseline_error: None,
            baseline_notes: Vec::new(),
            tokens: None,
            model_output: None,
            setup_error: None,
        }
    }
}

/// One check reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poll {
    /// When it returned, Unix ms.
    pub at_ms: u64,
    /// Held, did not hold, or no answer (`None`: see `unknown`).
    pub holds: Option<bool>,
    /// With `holds: None`: the check answered "unknown" (a partial read),
    /// rather than failing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unknown: bool,
}

impl Poll {
    fn of(at_ms: u64, r: &Result<Option<bool>, String>) -> Poll {
        Poll {
            at_ms,
            holds: r.as_ref().ok().copied().flatten(),
            unknown: matches!(r, Ok(None)),
        }
    }
}

/// One `compare run`, as written to its JSON file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompareResults {
    /// Format version.
    pub schema: u32,
    /// The agent.
    pub agent: AgentKind,
    /// The human's label.
    pub label: Option<String>,
    /// The agent command template, without absolute paths.
    pub agent_command: String,
    /// The check command template, without absolute paths.
    pub check_command: String,
    /// The task file.
    pub tasks_file: String,
    /// Tasks per repeat.
    pub tasks_per_repeat: usize,
    /// Repeats asked for.
    pub repeats: u32,
    /// The budget.
    pub budget_usd: f64,
    /// The external agent's per-task estimate.
    pub external_cost_usd: Option<f64>,
    /// Per-task timeout, seconds.
    pub timeout_s: f64,
    /// Poll interval, milliseconds.
    pub poll_ms: u64,
    /// Settle time, milliseconds.
    pub settle_ms: u64,
    /// The commit the runner was built from.
    pub commit: Commit,
    /// The machine.
    pub machine: Machine,
    /// The load at start and end.
    pub load: LoadRecord,
    /// Start, Unix ms.
    pub started_unix_ms: u64,
    /// End, Unix ms (0 while running).
    pub finished_unix_ms: u64,
    /// Why it stopped early.
    pub stopped: Option<StopReason>,
    /// Known spend: agent costs that are known, plus setup and cleanup.
    pub spent_usd: f64,
    /// Every run, in order.
    pub runs: Vec<RunRecord>,
    /// What the runs left for the human to tidy (created notes and the
    /// like), one line each.
    pub left_for_human: Vec<String>,
}

/// The current format version.
pub const SCHEMA: u32 = 1;

impl CompareResults {
    /// Reads a results file.
    pub fn load(path: &std::path::Path) -> Result<CompareResults, String> {
        let shown = crate::log::shown_path(path);
        let text = std::fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
        let r: CompareResults = serde_json::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
        if r.schema != SCHEMA {
            return Err(format!("{shown}: schema {} is not {SCHEMA}", r.schema));
        }
        Ok(r)
    }
}

/// The marker of one run: agent letter, repeat, session.
pub fn mark(agent: AgentKind, repeat: u32, session: &str) -> String {
    format!("{}{repeat}-{session}", agent.letter())
}

/// Runs the tasks. `after_each` sees the results after every run (the
/// binary writes the file there, so a stopped run keeps what it did).
///
/// Refuses before touching the host when [`RunConfig::refusal`] says so.
/// Order: repeat 1 of every task in file order, then repeat 2, and so on.
/// A run already in `results` (from `--resume`) is skipped.
pub fn run<'a>(
    file: &CompareFile,
    config: &'a RunConfig,
    host: &'a mut dyn Host,
    results: CompareResults,
    sink: Option<&'a mut dyn RunSink>,
    after_each: &'a mut dyn FnMut(&CompareResults),
) -> Result<CompareResults, String> {
    if let Some(why) = config.refusal() {
        return Err(why);
    }
    let tasks = config.selected(file)?;
    let mut lane = Lane::new(config, host, results, sink, after_each, tasks.len());
    'repeats: for repeat in 1..=config.repeats {
        for task in &tasks {
            if let Some(why) = lane.one(task, repeat, 0.0)? {
                lane.results.stopped = Some(why);
                break 'repeats;
            }
        }
    }
    Ok(lane.results)
}

/// One agent's side of a run: its settings, host, results and what it
/// keeps between tasks.
pub struct Lane<'a> {
    config: &'a RunConfig,
    host: &'a mut dyn Host,
    /// The results so far.
    pub results: CompareResults,
    sink: Option<&'a mut dyn RunSink>,
    after_each: &'a mut dyn FnMut(&CompareResults),
    done: std::collections::BTreeSet<(String, u32)>,
    max_reflex_cost: f64,
    // Setup failures in a row, per app; apps past the limit are skipped.
    setup_failures: std::collections::BTreeMap<String, usize>,
    unavailable: std::collections::BTreeSet<String>,
}

impl<'a> Lane<'a> {
    /// A lane over `tasks` tasks per repeat; runs already in `results`
    /// (from `--resume`) are skipped.
    pub fn new(
        config: &'a RunConfig,
        host: &'a mut dyn Host,
        mut results: CompareResults,
        sink: Option<&'a mut dyn RunSink>,
        after_each: &'a mut dyn FnMut(&CompareResults),
        tasks: usize,
    ) -> Lane<'a> {
        results.tasks_per_repeat = tasks;
        let done = results
            .runs
            .iter()
            .map(|r| (r.task.clone(), r.repeat))
            .collect();
        Lane {
            config,
            host,
            results,
            sink,
            after_each,
            done,
            max_reflex_cost: 0.0,
            setup_failures: Default::default(),
            unavailable: Default::default(),
        }
    }

    /// The host, for the tidy at the end.
    pub fn host(&mut self) -> &mut dyn Host {
        &mut *self.host
    }

    /// Runs one task once. `other_spent` is spend outside this lane that
    /// counts against the same budget (the other agent, interleaved).
    /// `Some` when the run must stop.
    fn one(
        &mut self,
        task: &CompareTask,
        repeat: u32,
        other_spent: f64,
    ) -> Result<Option<StopReason>, String> {
        let config = self.config;
        if self.done.contains(&(task.id.clone(), repeat)) {
            return Ok(None);
        }
        let m = mark(config.agent, repeat, &config.session);
        if std::iter::once(&task.app)
            .chain(&task.involves)
            .any(|a| self.unavailable.contains(a))
        {
            let mut record = RunRecord::new(task, repeat, &m);
            record.cost_usd = Some(0.0);
            record.failure = Some(FailureKind::SkippedAppUnavailable);
            record.setup_start_ms = None;
            if let Some(sink) = self.sink.as_deref_mut() {
                let rel = sink
                    .artifacts(&record, &Artifacts::default())
                    .map_err(|e| format!("run directory: {e}"))?;
                record.artifacts = Some(rel);
                sink.append(&record)
                    .map_err(|e| format!("run directory: {e}"))?;
            }
            self.results.runs.push(record);
            (self.after_each)(&self.results);
            return Ok(None);
        }
        let estimate = match config.agent {
            AgentKind::External => config.external_cost_usd.unwrap_or(0.0),
            AgentKind::Reflex => self.max_reflex_cost,
        };
        let spent = self.results.spent_usd + other_spent;
        if spent >= config.budget_usd || spent + estimate > config.budget_usd {
            return Ok(Some(StopReason::Budget));
        }
        let kept = match self.sink.as_deref_mut() {
            Some(sink) if config.keep_model_output && config.agent == AgentKind::Reflex => sink
                .model_output_path(&task.id, repeat)
                .map_err(|e| format!("run directory: {e}"))?,
            _ => None,
        };
        let path = kept.as_ref().map(|(p, _)| p.as_path());
        let outcome = run_one(task, repeat, &m, config, &mut *self.host, path);
        let ((mut record, artifacts), spend_ok) = match outcome {
            Ok(r) => (r, true),
            Err(r) => (*r, false),
        };
        if let Some((p, rel)) = kept {
            record.model_output = Some(super::modelout::ModelOutputRecord::read(&p, rel));
        }
        if let Some(sink) = self.sink.as_deref_mut() {
            match sink.artifacts(&record, &artifacts) {
                Ok(rel) => record.artifacts = Some(rel),
                Err(e) => return Err(format!("run directory: {e}")),
            }
            sink.append(&record)
                .map_err(|e| format!("run directory: {e}"))?;
        }
        let results = &mut self.results;
        if let Some(c) = record.cost_usd {
            results.spent_usd += c;
            if config.agent == AgentKind::Reflex {
                self.max_reflex_cost = self.max_reflex_cost.max(c);
            }
        }
        results.spent_usd += record.overhead_usd;
        for s in &task.cleanup {
            if let Step::Leave(w) = s {
                results.left_for_human.push(super::tasks::fill(w, &m));
            }
        }
        for n in &record.baseline_notes {
            if !results.left_for_human.contains(n) {
                results.left_for_human.push(n.clone());
            }
        }
        if record.failure == Some(FailureKind::SetupFailed) {
            results
                .left_for_human
                .push(match (&record.baseline_error, &record.setup_error) {
                    (Some(e), _) => format!("{} #{repeat}: setup failed: {e}", task.id),
                    (None, Some(e)) => format!(
                        "{} #{repeat}: setup failed: {e}; what it made may be left (cleanup ran)",
                        task.id
                    ),
                    (None, None) => format!(
                        "{} #{repeat}: setup failed; what it made may be left (cleanup ran)",
                        task.id
                    ),
                });
            let n = self.setup_failures.entry(task.app.clone()).or_default();
            *n += 1;
            if *n >= APP_SETUP_FAILURES {
                self.unavailable.insert(task.app.clone());
                results.left_for_human.push(format!(
                    "{}: setup failed {n} times in a row; its remaining tasks were skipped",
                    task.app
                ));
            }
        } else {
            self.setup_failures.insert(task.app.clone(), 0);
        }
        if !record.cleanup_ok {
            results.left_for_human.push(format!(
                "{} #{repeat}: cleanup failed; tidy by hand: {}",
                task.id,
                task.cleanup
                    .iter()
                    .map(|s| s.describe(&m))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        results.runs.push(record);
        (self.after_each)(&self.results);
        // Only the budget (above), Ctrl-C and an unreadable spend ledger
        // (which leaves the budget unkept) stop a run; a failed setup or
        // cleanup is recorded on its task and the run goes on.
        Ok((!spend_ok).then_some(StopReason::SpendUnreadable))
    }
}

/// Two agents interleaved: for each task run, one agent then the other,
/// back to back, each from the baseline. Who goes first alternates from
/// one task run to the next, so neither always goes first. The budget is
/// shared: each lane's `budget_usd` is checked against both lanes' spend.
/// When one lane must stop, both stop, with the same reason.
pub fn run_pair(
    file: &CompareFile,
    mut lanes: [Lane<'_>; 2],
) -> Result<[CompareResults; 2], String> {
    for l in &lanes {
        if let Some(why) = l.config.refusal() {
            return Err(why);
        }
        if !l.config.baseline {
            return Err("interleaved runs apply the baseline before every task".into());
        }
    }
    let tasks = lanes[0].config.selected(file)?;
    let other = lanes[1].config.selected(file)?;
    if tasks.iter().map(|t| &t.id).ne(other.iter().map(|t| &t.id))
        || lanes[0].config.repeats != lanes[1].config.repeats
    {
        return Err("the two agents must run the same tasks and repeats".into());
    }
    let mut turn = 0usize;
    'repeats: for repeat in 1..=lanes[0].config.repeats {
        for task in &tasks {
            let order = if turn % 2 == 0 { [0, 1] } else { [1, 0] };
            turn += 1;
            for i in order {
                let other_spent = lanes[1 - i].results.spent_usd;
                if let Some(why) = lanes[i].one(task, repeat, other_spent)? {
                    for l in &mut lanes {
                        l.results.stopped = Some(why);
                    }
                    break 'repeats;
                }
            }
        }
    }
    let [a, b] = lanes;
    Ok([a.results, b.results])
}

/// One run. `Err` carries the record when Reflex's ledger could not be
/// read (the whole run must stop).
fn run_one(
    task: &CompareTask,
    repeat: u32,
    mark: &str,
    config: &RunConfig,
    host: &mut dyn Host,
    model_output: Option<&std::path::Path>,
) -> Result<(RunRecord, Artifacts), Box<(RunRecord, Artifacts)>> {
    let begin_unix = host.unix_ms();
    let mut record = RunRecord::new(task, repeat, mark);
    record.setup_start_ms = Some(begin_unix);
    let mut art = Artifacts::default();
    let checks = Checks::of(task, mark);
    let mut agent_window = None;
    record.failure = 'attempt: {
        if config.baseline {
            match super::baseline::apply(host, &BASELINE, config.poll) {
                Ok(notes) => record.baseline_notes = notes,
                Err(e) => {
                    record.baseline_error = Some(e);
                    record.setup_end_ms = Some(host.unix_ms());
                    break 'attempt Some(FailureKind::SetupFailed);
                }
            }
        }
        let mut reset = None;
        if config.agent == AgentKind::External {
            match host.reset_external() {
                None => {}
                Some(Ok(0)) => reset = Some(0),
                Some(Ok(code)) => {
                    record.baseline_error = Some(format!("the external reset exited with {code}"));
                    record.setup_end_ms = Some(host.unix_ms());
                    break 'attempt Some(FailureKind::SetupFailed);
                }
                Some(Err(e)) => {
                    record.baseline_error = Some(format!("the external reset failed: {e}"));
                    record.setup_end_ms = Some(host.unix_ms());
                    break 'attempt Some(FailureKind::SetupFailed);
                }
            }
        }
        for s in &task.setup {
            if matches!(s, Step::Leave(_) | Step::RemoveBench(_)) {
                continue;
            }
            let step = s.filled(mark);
            if let Err(e) = do_step(host, &step, &task.app, config.poll) {
                record.setup_end_ms = Some(host.unix_ms());
                record.setup_error = Some(super::rundir::mask_secrets(&format!(
                    "{}: {e}",
                    step.describe(mark)
                )));
                break 'attempt Some(FailureKind::SetupFailed);
            }
        }
        record.setup_end_ms = Some(host.unix_ms());
        if config.baseline {
            record.fingerprint = host.fingerprint().ok().map(|f| {
                let mut f = f.unmarked(mark);
                f.external_reset = reset;
                f
            });
        }
        let mut tries = 0;
        let before = loop {
            let b = checks.eval(host, true);
            record.polls.push(Poll::of(host.unix_ms(), &b));
            tries += 1;
            if matches!(b, Ok(Some(_))) || tries >= BEFORE_TRIES {
                break b;
            }
            host.sleep(config.poll);
        };
        match before {
            Ok(Some(false)) => {}
            Ok(Some(true)) => break 'attempt Some(FailureKind::CheckTrueBefore),
            // Not known false before: sending would prove nothing.
            Ok(None) => break 'attempt Some(FailureKind::CheckUnknown),
            Err(_) => break 'attempt Some(FailureKind::CheckError),
        }
        art.snapshot_before = host.snapshot(&task.app);
        let start_unix = host.unix_ms();
        record.agent_start_ms = Some(start_unix);
        let t0 = host.now();
        host.set_model_output(model_output);
        let started = host.start_agent(&record.request.clone());
        host.set_model_output(None);
        if started.is_err() {
            agent_window = Some((start_unix, host.unix_ms()));
            record.agent_exit_ms = Some(host.unix_ms());
            break 'attempt Some(FailureKind::AgentError);
        }
        let failure = poll(task, &checks, t0, config, host, &mut record);
        // A finished agent gets the settle time to end on its own.
        let wait_from = host.now();
        while host.agent_status() == AgentStatus::Running
            && host.now().saturating_sub(wait_from) < config.settle
        {
            host.sleep(config.poll);
        }
        host.stop_agent();
        let end = host.unix_ms();
        record.agent_exit_ms = Some(end);
        agent_window = Some((start_unix, end));
        art.output = host.take_output();
        record.exit_code = art.output.exit_code;
        art.snapshot_after = host.snapshot(&task.app);
        failure
    };
    if config.baseline && record.fingerprint.is_none() {
        // What the failed baseline or setup left, for the human (the audit
        // compares only runs whose request was sent).
        record.fingerprint = host.fingerprint().ok().map(|f| f.unmarked(mark));
    }
    art.check_output = host.last_check_output();
    for s in &task.cleanup {
        if matches!(s, Step::Leave(_)) {
            continue;
        }
        if do_step(host, &s.filled(mark), &task.app, config.poll).is_err() {
            // The other cleanup steps still run: each undoes its own part.
            record.cleanup_ok = false;
            record.cleanup_failed = true;
        }
    }
    let end_unix = host.unix_ms();
    if let Some((a, b)) = agent_window {
        art.reflex_log = host.reflex_log(a, b);
        art.external_logs = host.external_logs(a, b);
    }
    let total = host.reflex_spend(begin_unix, end_unix);
    let agent_reflex = match (config.agent, agent_window) {
        (AgentKind::Reflex, Some((a, b))) => {
            record.tokens = host.reflex_tokens(a, b);
            Some(host.reflex_spend(a, b))
        }
        _ => None,
    };
    match (total, agent_reflex) {
        (Ok(total), None) => {
            record.overhead_usd = total;
            record.cost_usd = if agent_window.is_none() {
                // The request was never sent: it cost nothing.
                Some(0.0)
            } else {
                // Only an external agent reaches here once it was sent.
                config.external_cost_usd
            };
            Ok((record, art))
        }
        (Ok(total), Some(Ok(agent))) => {
            record.cost_usd = Some(agent);
            record.overhead_usd = (total - agent).max(0.0);
            Ok((record, art))
        }
        _ => Err(Box::new((record, art))),
    }
}

/// Runs one setup or cleanup step: `wait_until` here, by polling the
/// check, and every other step on the host.
fn do_step(host: &mut dyn Host, step: &Step, task_app: &str, poll: Duration) -> Result<(), String> {
    let Step::WaitUntil {
        check,
        app,
        timeout_ms,
    } = step
    else {
        return host.step(step);
    };
    let app = app.as_deref().unwrap_or(task_app);
    let limit = Duration::from_millis(timeout_ms.unwrap_or(super::tasks::WAIT_UNTIL_DEFAULT_MS));
    let t0 = host.now();
    loop {
        if let Ok(Some(true)) = host.check(app, check) {
            return Ok(());
        }
        if host.now().saturating_sub(t0) >= limit {
            return Err(format!(
                "wait_until {check:?}: not within {} ms",
                limit.as_millis()
            ));
        }
        host.sleep(poll.max(Duration::from_millis(100)));
    }
}

/// The checks of one run: tree predicate, bench files, expected output.
/// All given must hold.
struct Checks {
    app: String,
    tree: Option<String>,
    files: Vec<FileCheck>,
    output: Option<regex::Regex>,
}

impl Checks {
    fn of(task: &CompareTask, mark: &str) -> Checks {
        Checks {
            app: task.app.clone(),
            tree: task.check_for(mark),
            files: task.files_for(mark),
            // Validated on load; an expression that no longer compiles
            // matches nothing.
            output: task.expect_for(mark).map(|e| {
                regex::Regex::new(&e).unwrap_or_else(|_| regex::Regex::new("$^").unwrap())
            }),
        }
    }

    /// `before`: the reading before the request, when the agent has
    /// printed nothing yet. All must hold: one false decides false; else
    /// one unknown leaves it unknown.
    fn eval(&self, host: &mut dyn Host, before: bool) -> Result<Option<bool>, String> {
        if !self.files.is_empty() && !host.files(&self.files)? {
            return Ok(Some(false));
        }
        if let Some(re) = &self.output {
            let out = if before {
                String::new()
            } else {
                host.output_so_far()
            };
            if !re.is_match(&out) {
                return Ok(Some(false));
            }
        }
        match &self.tree {
            Some(t) => host.check(&self.app, t),
            None => Ok(Some(true)),
        }
    }
}

/// Polls the check until it holds, the timeout passes, or the agent has
/// ended and the settle time passed. Sets `seconds` and `success`.
fn poll(
    _task: &CompareTask,
    checks: &Checks,
    t0: Duration,
    config: &RunConfig,
    host: &mut dyn Host,
    record: &mut RunRecord,
) -> Option<FailureKind> {
    let mut errors = 0;
    let mut exited: Option<(Duration, bool)> = None;
    // A plain failure only when some reading after the start was decided.
    let mut decided = false;
    let fail = |k: FailureKind, decided: bool| {
        Some(if decided {
            k
        } else {
            FailureKind::CheckUnknown
        })
    };
    loop {
        let result = checks.eval(host, false);
        let elapsed = host.now().saturating_sub(t0);
        record.polls.push(Poll::of(host.unix_ms(), &result));
        match result {
            Ok(Some(true)) if elapsed <= config.timeout => {
                record.success = true;
                record.first_true_ms = Some(host.unix_ms());
                record.seconds = Some(elapsed.as_millis() as f64 / 1000.0);
                return None;
            }
            Ok(Some(_)) => {
                errors = 0;
                decided = true;
            }
            Ok(None) => errors = 0,
            Err(_) => {
                errors += 1;
                if errors >= 3 {
                    host.stop_agent();
                    return Some(FailureKind::CheckError);
                }
            }
        }
        if elapsed >= config.timeout {
            host.stop_agent();
            return fail(FailureKind::Timeout, decided);
        }
        if exited.is_none() {
            if let AgentStatus::Exited { ok } = host.agent_status() {
                exited = Some((host.now(), ok));
            }
        }
        if let Some((at, ok)) = exited {
            if host.now().saturating_sub(at) >= config.settle {
                return fail(
                    if ok {
                        FailureKind::AgentExited
                    } else {
                        FailureKind::AgentError
                    },
                    decided,
                );
            }
        }
        host.sleep(config.poll);
    }
}

/// What `compare check-tasks` found for one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCheck {
    /// The check is false after setup, as it must be.
    FalseBefore,
    /// The check already holds after setup: the task cannot measure.
    AlreadyTrue,
    /// The check could not tell (a partial read).
    Unknown,
    /// The check command failed.
    Error(String),
    /// A setup step failed.
    SetupFailed(String),
    /// Only an expected answer: nothing to read before the request.
    AnswerOnly,
}

impl PreCheck {
    /// The task needs a look before agents are run on it.
    pub fn is_problem(&self) -> bool {
        !matches!(self, PreCheck::FalseBefore | PreCheck::AnswerOnly)
    }

    fn word(&self) -> String {
        match self {
            PreCheck::FalseBefore => "false before (good)".into(),
            PreCheck::AlreadyTrue => "ALREADY TRUE".into(),
            PreCheck::Unknown => "UNKNOWN".into(),
            PreCheck::Error(e) => format!("ERROR: {e}"),
            PreCheck::SetupFailed(e) => format!("SETUP FAILED: {e}"),
            PreCheck::AnswerOnly => "expected answer only (nothing to read)".into(),
        }
    }
}

/// One task's result in `compare check-tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCheck {
    /// The task.
    pub task: String,
    /// The app its check reads.
    pub app: String,
    /// What was found.
    pub outcome: PreCheck,
    /// Every cleanup step ran.
    pub cleanup_ok: bool,
}

/// `compare check-tasks`: for each selected task, setup, one reading of
/// its checks (no agent is started), cleanup. Finds checks that already
/// hold, cannot be told or fail, before anything is spent on agents. It
/// runs setup steps on real apps, so it refuses without the keyboard flag.
pub fn check_tasks(
    file: &CompareFile,
    config: &RunConfig,
    host: &mut dyn Host,
    progress: &mut dyn FnMut(&TaskCheck),
) -> Result<Vec<TaskCheck>, String> {
    if !config.at_keyboard {
        return Err(format!(
            "refused: check-tasks runs setup steps on real apps. Run it only in a time window \
             you chose, at the keyboard, and say so with {AT_KEYBOARD_FLAG}"
        ));
    }
    let tasks = config.selected(file)?;
    let mut out = Vec::new();
    for task in tasks {
        let m = mark(config.agent, 1, &config.session);
        let checks = Checks::of(task, &m);
        let mut outcome = None;
        if config.baseline {
            if let Err(e) = super::baseline::apply(host, &BASELINE, config.poll) {
                outcome = Some(PreCheck::SetupFailed(e));
            }
        }
        for s in task.setup.iter().filter(|_| outcome.is_none()) {
            if matches!(s, Step::Leave(_) | Step::RemoveBench(_)) {
                continue;
            }
            if let Err(e) = do_step(host, &s.filled(&m), &task.app, config.poll) {
                outcome = Some(PreCheck::SetupFailed(format!("{}: {e}", s.describe(&m))));
                break;
            }
        }
        let outcome = match outcome {
            Some(o) => o,
            None if checks.tree.is_none() && checks.files.is_empty() => PreCheck::AnswerOnly,
            None => match checks.eval(host, true) {
                Ok(Some(false)) => PreCheck::FalseBefore,
                Ok(Some(true)) => PreCheck::AlreadyTrue,
                Ok(None) => PreCheck::Unknown,
                Err(e) => PreCheck::Error(e),
            },
        };
        let mut cleanup_ok = true;
        for s in &task.cleanup {
            if !matches!(s, Step::Leave(_))
                && do_step(host, &s.filled(&m), &task.app, config.poll).is_err()
            {
                cleanup_ok = false;
            }
        }
        let c = TaskCheck {
            task: task.id.clone(),
            app: task.app.clone(),
            outcome,
            cleanup_ok,
        };
        progress(&c);
        out.push(c);
    }
    Ok(out)
}

/// One line: how many tasks had each outcome, the failed cleanups, and
/// how many tasks the file leaves out as unverifiable.
pub fn check_tasks_summary(found: &[TaskCheck], file: &CompareFile) -> String {
    let n = |f: fn(&PreCheck) -> bool| found.iter().filter(|c| f(&c.outcome)).count();
    format!(
        "check-tasks: {} task(s): {} false before (good), {} answer only, {} already true, \
         {} unknown, {} error, {} setup failed; {} cleanup(s) failed; {} excluded as unverifiable",
        found.len(),
        n(|o| *o == PreCheck::FalseBefore),
        n(|o| *o == PreCheck::AnswerOnly),
        n(|o| *o == PreCheck::AlreadyTrue),
        n(|o| *o == PreCheck::Unknown),
        n(|o| matches!(o, PreCheck::Error(_))),
        n(|o| matches!(o, PreCheck::SetupFailed(_))),
        found.iter().filter(|c| !c.cleanup_ok).count(),
        file.tasks.iter().filter(|t| t.is_unverifiable()).count()
    )
}

/// `compare check-tasks` as Markdown: the problems first.
pub fn check_tasks_report(found: &[TaskCheck]) -> String {
    let problems = found.iter().filter(|c| c.outcome.is_problem()).count();
    let mut s = format!(
        "## Task checks before the request: {problems} problem(s) in {} task(s)\n\n\
         | task | app | check after setup | cleanup |\n|---|---|---|---|\n",
        found.len()
    );
    let mut rows: Vec<&TaskCheck> = found.iter().collect();
    rows.sort_by_key(|c| (!c.outcome.is_problem(), c.task.clone()));
    for c in rows {
        s.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            c.task,
            c.app,
            c.outcome.word().replace('|', "/"),
            if c.cleanup_ok { "ok" } else { "FAILED" }
        ));
    }
    s
}

/// Sums the estimated cost of Reflex's spend ledger lines between two
/// times (inclusive). The ledger is `reflex-plan`'s tab-separated file:
/// `v1`, time (Unix ms), model, request, four token counts, cost. A cut-off
/// last line (a crash mid-write) is skipped, as the ledger's own reader
/// does; any other damaged line is an error.
pub fn ledger_spend(text: &str, from_unix_ms: u64, to_unix_ms: u64) -> Result<f64, String> {
    let complete = text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let mut sum = 0.0;
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let parsed = (f.len() == 9 && f[0] == "v1")
            .then(|| Some((f[1].parse::<u64>().ok()?, f[8].parse::<f64>().ok()?)))
            .flatten()
            .filter(|(_, c)| c.is_finite() && *c >= 0.0);
        match parsed {
            Some((at, cost)) => {
                if (from_unix_ms..=to_unix_ms).contains(&at) {
                    sum += cost;
                }
            }
            None if i + 1 == lines.len() && !complete => {}
            None => return Err(format!("spend ledger line {} is damaged", i + 1)),
        }
    }
    Ok(sum)
}

/// Token counts of the ledger's calls that ended between two times
/// (inclusive). Damaged lines are skipped here; [`ledger_spend`] is the
/// one that refuses them.
pub fn ledger_tokens(text: &str, from_unix_ms: u64, to_unix_ms: u64) -> Tokens {
    let mut t = Tokens::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 9 || f[0] != "v1" {
            continue;
        }
        let n = |i: usize| f[i].parse::<u64>().ok();
        let (Some(at), Some(i), Some(w), Some(r), Some(o)) = (n(1), n(4), n(5), n(6), n(7)) else {
            continue;
        };
        if (from_unix_ms..=to_unix_ms).contains(&at) {
            t.add(&Tokens {
                calls: 1,
                input: i,
                cache_write: w,
                cache_read: r,
                output: o,
            });
        }
    }
    t
}

/// Splits a command template into arguments: whitespace separates, single
/// or double quotes group. No shell is involved, so a request filled into
/// an argument is never interpreted.
pub fn split_template(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                in_arg = true;
            }
            None if c.is_whitespace() => {
                if in_arg {
                    out.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            None => {
                cur.push(c);
                in_arg = true;
            }
        }
    }
    if quote.is_some() {
        return Err(format!("unclosed quote in {s:?}"));
    }
    if in_arg {
        out.push(cur);
    }
    if out.is_empty() {
        return Err("empty command".into());
    }
    Ok(out)
}

/// Replaces each `{name}` in each argument.
pub fn fill_template(argv: &[String], values: &[(&str, &str)]) -> Vec<String> {
    argv.iter()
        .map(|a| {
            values
                .iter()
                .fold(a.clone(), |acc, (k, v)| acc.replace(&format!("{{{k}}}"), v))
        })
        .collect()
}

/// A command template as recorded: an absolute path in an argument is
/// shown without the home directory or the user's name.
pub fn shown_command(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let p = std::path::Path::new(a);
            let shown = if p.is_absolute() {
                crate::log::shown_path(p)
            } else {
                a.clone()
            };
            if shown.contains(char::is_whitespace) {
                format!("{shown:?}")
            } else {
                shown
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The plan: what `compare run` would do, without doing any of it.
pub fn plan(file: &CompareFile, config: &RunConfig) -> String {
    let tasks = match config.selected(file) {
        Ok(t) => t,
        Err(e) => return format!("compare plan: {e}\n"),
    };
    let outside = file.tasks.iter().filter(|t| t.outside_d29).count();
    let skipped = if config.allow_outside_d29 { 0 } else { outside };
    let mut s = String::new();
    let m = mark(config.agent, 1, &config.session);
    s.push_str(&format!(
        "compare plan: {} task(s) from {}, {} repeat(s), {} run(s) at most, agent {}{}\n",
        tasks.len(),
        config.tasks_name,
        config.repeats,
        tasks.len() * config.repeats as usize,
        config.agent.name(),
        config
            .label
            .as_deref()
            .map(|l| format!(" ({l})"))
            .unwrap_or_default()
    ));
    if skipped > 0 {
        s.push_str(&format!(
            "{skipped} task(s) marked outside_d29 left out (add --allow-outside-d29 to run them)\n"
        ));
    }
    if config.only.is_some() || config.difficulty.is_some() {
        s.push_str(&format!(
            "filters: only {}, difficulty {}\n",
            config.only.as_ref().map_or("all".into(), |o| o.join(",")),
            config.difficulty.map_or("any".into(), |d| d.to_string())
        ));
    }
    s.push_str(&format!("agent command: {}\n", config.agent_command));
    s.push_str(&format!("check command: {}\n", config.check_command));
    s.push_str(&format!(
        "per task: timeout {} s, check every {} ms, settle {} ms; budget {}; cost per external task: {}\n",
        config.timeout.as_secs_f64(),
        config.poll.as_millis(),
        config.settle.as_millis(),
        if config.budget_usd > 0.0 {
            format!("${:.2}", config.budget_usd)
        } else {
            "not given".into()
        },
        match (config.agent, config.external_cost_usd) {
            (AgentKind::Reflex, _) => "n/a (Reflex reads its spend ledger)".into(),
            (_, Some(c)) => format!("${c:.4} (the human's estimate)"),
            (_, None) => "unknown".into(),
        }
    ));
    s.push_str(&format!(
        "order: repeat 1 of every task in file order, then repeat 2, ...; {{mark}} below is shown for repeat 1 ({m})\n\n"
    ));
    for t in &tasks {
        s.push_str(&format!(
            "{} [{}{}{}] {}{}{}\n  request: {:?}\n",
            t.id,
            t.category.name(),
            t.area
                .map(|a| format!(", {}", a.name()))
                .unwrap_or_default(),
            t.difficulty
                .map(|d| format!(", difficulty {d}"))
                .unwrap_or_default(),
            t.app,
            if t.involves.is_empty() {
                String::new()
            } else {
                format!(" + {}", t.involves.join(" + "))
            },
            if t.outside_d29 { " (outside D29)" } else { "" },
            t.request_for(&m)
        ));
        for st in &t.setup {
            s.push_str(&format!("  setup:   {}\n", st.describe(&m)));
        }
        s.push_str(&format!("  check:   {}\n", t.checks_line(&m)));
        for st in &t.cleanup {
            s.push_str(&format!("  cleanup: {}\n", st.describe(&m)));
        }
    }
    let excluded: Vec<&CompareTask> = file.tasks.iter().filter(|t| t.is_unverifiable()).collect();
    if !excluded.is_empty() {
        s.push_str(&format!(
            "\nexcluded ({} task(s), check: unverifiable):\n",
            excluded.len()
        ));
        for t in excluded {
            s.push_str(&format!(
                "  {}: {}\n",
                t.id,
                t.excluded.as_deref().unwrap_or("no reason given")
            ));
        }
    }
    s.push_str("\nNothing was run. `compare run` refuses to start without ");
    s.push_str(AT_KEYBOARD_FLAG);
    s.push_str(".\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_split_on_whitespace_and_group_quotes() {
        assert_eq!(
            split_template(r#"freefall run --mode 'live x' "{request}""#).unwrap(),
            vec!["freefall", "run", "--mode", "live x", "{request}"]
        );
        assert!(split_template("a 'b").is_err());
        assert!(split_template("   ").is_err());
        assert_eq!(split_template("a ''").unwrap(), vec!["a", ""]);
    }

    #[test]
    fn a_request_fills_one_argument_and_is_not_split() {
        let argv = split_template("agent run {request}").unwrap();
        let filled = fill_template(&argv, &[("request", "open notes; rm x")]);
        assert_eq!(filled, vec!["agent", "run", "open notes; rm x"]);
    }

    #[test]
    fn the_ledger_sums_inside_the_window() {
        use reflex_plan::anthropic::{ledger_line, SpendRecord, TurnUsage};
        let rec = |at: u64, cost: f64| SpendRecord {
            at_unix_ms: at,
            model: "m".into(),
            request: at,
            usage: TurnUsage::default(),
            cost_usd: cost,
        };
        let text: String = [rec(100, 0.01), rec(200, 0.02), rec(300, 0.04)]
            .iter()
            .map(ledger_line)
            .collect();
        let s = ledger_spend(&text, 150, 300).unwrap();
        assert!((s - 0.06).abs() < 1e-9, "{s}");
        assert_eq!(ledger_spend("", 0, 10).unwrap(), 0.0);
        // A cut-off last line is skipped; a damaged middle line is an error.
        let cut = format!("{text}v1\t400\tm");
        assert!((ledger_spend(&cut, 0, 1000).unwrap() - 0.07).abs() < 1e-9);
        let damaged = format!("garbage\n{text}");
        assert!(ledger_spend(&damaged, 0, 1000).is_err());
    }

    #[test]
    fn marks_differ_per_agent_and_repeat() {
        assert_eq!(mark(AgentKind::Reflex, 2, "4821"), "R2-4821");
        assert_eq!(mark(AgentKind::External, 2, "4821"), "E2-4821");
    }
}
