//! The comparison runner: setup, request, polled check, cleanup, per task
//! and per repeat, under a spend budget.
//!
//! Everything that touches the machine goes through [`Host`]. The real
//! host is [`super::process::ProcessHost`]; tests use a fake. The runner
//! itself starts nothing.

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
    /// Reads the app's tree and evaluates the predicate.
    fn check(&mut self, app: &str, predicate: &str) -> Result<bool, String>;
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
}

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
        }
    }
}

/// Why a whole run stopped before its last task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The budget was reached, or the next task's estimate would pass it.
    Budget,
    /// A cleanup step failed: later tasks could start from a wrong state.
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
}

/// One check reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poll {
    /// When it returned, Unix ms.
    pub at_ms: u64,
    /// Held, did not hold, or could not be read.
    pub holds: Option<bool>,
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
pub fn run(
    file: &CompareFile,
    config: &RunConfig,
    host: &mut dyn Host,
    mut results: CompareResults,
    mut sink: Option<&mut dyn RunSink>,
    after_each: &mut dyn FnMut(&CompareResults),
) -> Result<CompareResults, String> {
    if let Some(why) = config.refusal() {
        return Err(why);
    }
    let tasks = config.selected(file)?;
    results.tasks_per_repeat = tasks.len();
    let done: std::collections::BTreeSet<(String, u32)> = results
        .runs
        .iter()
        .map(|r| (r.task.clone(), r.repeat))
        .collect();
    let mut max_reflex_cost = 0.0_f64;
    'repeats: for repeat in 1..=config.repeats {
        for task in &tasks {
            if done.contains(&(task.id.clone(), repeat)) {
                continue;
            }
            let estimate = match config.agent {
                AgentKind::External => config.external_cost_usd.unwrap_or(0.0),
                AgentKind::Reflex => max_reflex_cost,
            };
            if results.spent_usd >= config.budget_usd
                || results.spent_usd + estimate > config.budget_usd
            {
                results.stopped = Some(StopReason::Budget);
                break 'repeats;
            }
            let m = mark(config.agent, repeat, &config.session);
            let outcome = run_one(task, repeat, &m, config, host);
            let ((mut record, artifacts), spend_ok) = match outcome {
                Ok(r) => (r, true),
                Err(r) => (*r, false),
            };
            if let Some(sink) = sink.as_deref_mut() {
                match sink.artifacts(&record, &artifacts) {
                    Ok(rel) => record.artifacts = Some(rel),
                    Err(e) => return Err(format!("run directory: {e}")),
                }
                sink.append(&record)
                    .map_err(|e| format!("run directory: {e}"))?;
            }
            if let Some(c) = record.cost_usd {
                results.spent_usd += c;
                if config.agent == AgentKind::Reflex {
                    max_reflex_cost = max_reflex_cost.max(c);
                }
            }
            results.spent_usd += record.overhead_usd;
            for s in &task.cleanup {
                if let Step::Leave(w) = s {
                    results.left_for_human.push(super::tasks::fill(w, &m));
                }
            }
            let cleanup_ok = record.cleanup_ok;
            results.runs.push(record);
            after_each(&results);
            if !spend_ok {
                results.stopped = Some(StopReason::SpendUnreadable);
                break 'repeats;
            }
            if !cleanup_ok {
                results.stopped = Some(StopReason::CleanupFailed);
                break 'repeats;
            }
        }
    }
    Ok(results)
}

/// One run. `Err` carries the record when Reflex's ledger could not be
/// read (the whole run must stop).
fn run_one(
    task: &CompareTask,
    repeat: u32,
    mark: &str,
    config: &RunConfig,
    host: &mut dyn Host,
) -> Result<(RunRecord, Artifacts), Box<(RunRecord, Artifacts)>> {
    let begin_unix = host.unix_ms();
    let mut record = RunRecord {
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
        area: task.area,
        difficulty: task.difficulty,
        app: task.app.clone(),
        request: task.request_for(mark),
        setup_start_ms: Some(begin_unix),
        setup_end_ms: None,
        agent_start_ms: None,
        agent_exit_ms: None,
        first_true_ms: None,
        polls: Vec::new(),
        exit_code: None,
        artifacts: None,
    };
    let mut art = Artifacts::default();
    let checks = Checks::of(task, mark);
    let mut agent_window = None;
    record.failure = 'attempt: {
        for s in &task.setup {
            if matches!(s, Step::Leave(_) | Step::RemoveBench(_)) {
                continue;
            }
            if host.step(&s.filled(mark)).is_err() {
                record.setup_end_ms = Some(host.unix_ms());
                break 'attempt Some(FailureKind::SetupFailed);
            }
        }
        record.setup_end_ms = Some(host.unix_ms());
        let before = checks.eval(host, true);
        record.polls.push(Poll {
            at_ms: host.unix_ms(),
            holds: before.as_ref().ok().copied(),
        });
        match before {
            Ok(false) => {}
            Ok(true) => break 'attempt Some(FailureKind::CheckTrueBefore),
            Err(_) => break 'attempt Some(FailureKind::CheckError),
        }
        art.snapshot_before = host.snapshot(&task.app);
        let start_unix = host.unix_ms();
        record.agent_start_ms = Some(start_unix);
        let t0 = host.now();
        if host.start_agent(&record.request.clone()).is_err() {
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
    art.check_output = host.last_check_output();
    for s in &task.cleanup {
        if matches!(s, Step::Leave(_)) {
            continue;
        }
        if host.step(&s.filled(mark)).is_err() {
            record.cleanup_ok = false;
            break;
        }
    }
    let end_unix = host.unix_ms();
    if let Some((a, b)) = agent_window {
        art.reflex_log = host.reflex_log(a, b);
        art.external_logs = host.external_logs(a, b);
    }
    let total = host.reflex_spend(begin_unix, end_unix);
    let agent_reflex = match (config.agent, agent_window) {
        (AgentKind::Reflex, Some((a, b))) => Some(host.reflex_spend(a, b)),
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
    /// printed nothing yet.
    fn eval(&self, host: &mut dyn Host, before: bool) -> Result<bool, String> {
        if let Some(t) = &self.tree {
            if !host.check(&self.app, t)? {
                return Ok(false);
            }
        }
        if !self.files.is_empty() && !host.files(&self.files)? {
            return Ok(false);
        }
        if let Some(re) = &self.output {
            let out = if before {
                String::new()
            } else {
                host.output_so_far()
            };
            if !re.is_match(&out) {
                return Ok(false);
            }
        }
        Ok(true)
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
    loop {
        let result = checks.eval(host, false);
        let elapsed = host.now().saturating_sub(t0);
        record.polls.push(Poll {
            at_ms: host.unix_ms(),
            holds: result.as_ref().ok().copied(),
        });
        match result {
            Ok(true) if elapsed <= config.timeout => {
                record.success = true;
                record.first_true_ms = Some(host.unix_ms());
                record.seconds = Some(elapsed.as_millis() as f64 / 1000.0);
                return None;
            }
            Ok(_) => errors = 0,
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
            return Some(FailureKind::Timeout);
        }
        if exited.is_none() {
            if let AgentStatus::Exited { ok } = host.agent_status() {
                exited = Some((host.now(), ok));
            }
        }
        if let Some((at, ok)) = exited {
            if host.now().saturating_sub(at) >= config.settle {
                return Some(if ok {
                    FailureKind::AgentExited
                } else {
                    FailureKind::AgentError
                });
            }
        }
        host.sleep(config.poll);
    }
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
