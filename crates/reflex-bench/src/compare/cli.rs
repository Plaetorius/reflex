//! The `compare` subcommands, host-independent so tests can drive them
//! with a fake host: `plan`, `run` (and `rerun`) into a run directory,
//! `report`, `audit`, `triage`, `diff` and `export-cases`. The binary only
//! parses the command line and builds the real host.

use super::run::{
    self as crun, shown_command, split_template, AgentKind, CompareResults, Host, RunConfig,
};
use super::rundir::{self, Loaded, Manifest, RunDir};
use super::tasks::{CompareFile, BUILTIN, BUILTIN_NAME};
use crate::log::shown_path;
use crate::provenance::{self, Commit, LoadRecord, Machine};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Options as parsed: positional arguments and `--key [value]` pairs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opts {
    /// Positional arguments.
    pub positional: Vec<String>,
    /// Options in order; a flag has no value.
    pub options: Vec<(String, Option<String>)>,
}

/// Flags of the compare commands (options without a value).
pub const FLAGS: &[&str] = &[
    "i-am-at-the-keyboard",
    "cost-unknown",
    "allow-outside-d29",
    "require-idle",
    "resume",
    "failed",
    "json",
    "keep-model-output",
    "show-model-output",
];

/// Options `compare plan`, `run` and `rerun` take.
pub const RUN_OPTIONS: &[&str] = &[
    "tasks",
    "agent",
    "agents",
    "repeats",
    "budget-usd",
    "external-cmd",
    "external-cost-usd",
    "external-commit",
    "external-log-glob",
    "cost-unknown",
    "check-cmd",
    "snapshot-cmd",
    "reflex-bin",
    "reflex-log-dir",
    "models",
    "timeout-s",
    "poll-ms",
    "settle-ms",
    "label",
    "machine",
    "allow-outside-d29",
    "require-idle",
    "out",
    "run-dir",
    "resume",
    "only",
    "difficulty",
    "failed",
    "reflex-args",
    "check-timeout-s",
    "external-reset-cmd",
    "keep-model-output",
    "i-am-at-the-keyboard",
];

/// Options whose stored values are commands; masked in the manifest, so a
/// rerun asks for them again when masking changed them.
pub const COMMAND_OPTIONS: &[&str] = &[
    "external-cmd",
    "check-cmd",
    "snapshot-cmd",
    "reflex-args",
    "external-reset-cmd",
];

/// Options a rerun never inherits from the first run: consent is given
/// again, and the selection and directory are the rerun's own.
pub const NOT_INHERITED: &[&str] = &[
    "i-am-at-the-keyboard",
    "resume",
    "run-dir",
    "only",
    "difficulty",
    "failed",
    "out",
    "tasks",
];

impl Opts {
    /// Parses `args` (after the subcommand).
    pub fn parse(raw: impl IntoIterator<Item = String>) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut raw = raw.into_iter().peekable();
        while let Some(a) = raw.next() {
            if let Some(key) = a.strip_prefix("--") {
                if FLAGS.contains(&key) {
                    o.options.push((key.to_owned(), None));
                } else {
                    let v = raw.next().ok_or_else(|| format!("--{key} needs a value"))?;
                    o.options.push((key.to_owned(), Some(v)));
                }
            } else {
                o.positional.push(a);
            }
        }
        Ok(o)
    }

    /// The options back as arguments.
    pub fn to_args(&self, skip: &[&str]) -> Vec<String> {
        let mut v = Vec::new();
        for (k, val) in &self.options {
            if skip.contains(&k.as_str()) {
                continue;
            }
            v.push(format!("--{k}"));
            if let Some(x) = val {
                v.push(x.clone());
            }
        }
        v
    }

    /// True when the flag is given.
    pub fn flag(&self, key: &str) -> bool {
        self.options.iter().any(|(k, _)| k == key)
    }

    /// The last value of an option.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_deref())
    }

    fn num<T: std::str::FromStr>(&self, key: &str, default: T) -> Result<T, String> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("--{key}: {v:?} is not a number")),
        }
    }

    /// Refuses an option not in `allowed`.
    pub fn check(&self, allowed: &[&str]) -> Result<(), String> {
        for (k, _) in &self.options {
            if !allowed.contains(&k.as_str()) {
                return Err(format!("unknown option --{k}"));
            }
        }
        Ok(())
    }
}

/// What `plan`, `run` and `rerun` work from.
#[derive(Debug, Clone)]
pub struct Setup {
    /// The task file.
    pub file: CompareFile,
    /// Its text, as read.
    pub tasks_text: String,
    /// The runner's settings.
    pub config: RunConfig,
    /// The Reflex binary.
    pub reflex: Vec<String>,
    /// The agent's command template.
    pub agent: Option<Vec<String>>,
    /// The check command template.
    pub checker: Option<Vec<String>>,
    /// The snapshot command template.
    pub snapshot: Option<Vec<String>>,
    /// `--reflex-args`, split: added to every `reflex run` (agent, setup
    /// and cleanup), for example `--no-learn`.
    pub reflex_args: Vec<String>,
    /// `--check-timeout-s`.
    pub check_timeout: Option<Duration>,
    /// `--external-reset-cmd`, split: run before every external task run
    /// to put the external agent's own state back to a fixed start.
    pub external_reset: Option<Vec<String>>,
}

fn template(o: &Opts, key: &str, needs: &[&str]) -> Result<Option<Vec<String>>, String> {
    let Some(t) = o.get(key) else {
        return Ok(None);
    };
    let v = split_template(t).map_err(|e| format!("--{key}: {e}"))?;
    for k in needs {
        if !v.iter().any(|a| a.contains(k)) {
            return Err(format!("--{key} must contain {k}"));
        }
    }
    Ok(Some(v))
}

/// `--agents reflex,external`: the two agents of an interleaved run, as
/// two option sets (each with its own `--agent`), or None.
pub fn pair_opts(o: &Opts) -> Result<Option<[Opts; 2]>, String> {
    let Some(list) = o.get("agents") else {
        return Ok(None);
    };
    if o.get("agent").is_some() {
        return Err("give --agent or --agents, not both".into());
    }
    let names: Vec<&str> = list.split(',').map(str::trim).collect();
    let [a, b] = names.as_slice() else {
        return Err("--agents takes two agents, for example reflex,external".into());
    };
    if a == b {
        return Err("--agents takes two different agents".into());
    }
    let one = |name: &str| -> Result<Opts, String> {
        let kind = name
            .parse::<AgentKind>()
            .map_err(|e| format!("--agents: {e}"))?;
        let mut x = o.clone();
        // `--label` names the external agent; Reflex is shown as itself.
        let reflex = kind == AgentKind::Reflex;
        x.options
            .retain(|(k, _)| k != "agents" && !(reflex && k == "label"));
        x.options.push(("agent".into(), Some(name.to_owned())));
        Ok(x)
    };
    Ok(Some([one(a)?, one(b)?]))
}

/// Reads the options into a [`Setup`].
pub fn setup(o: &Opts) -> Result<Setup, String> {
    o.check(RUN_OPTIONS)?;
    let (tasks_text, tasks_name) = match o.get("tasks") {
        Some(p) => {
            let path = Path::new(p);
            let t =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", shown_path(path)))?;
            (t, shown_path(path))
        }
        None => (BUILTIN.to_owned(), BUILTIN_NAME.to_owned()),
    };
    let file = CompareFile::parse(&tasks_text)?;
    let agent: AgentKind = o
        .get("agent")
        .unwrap_or("reflex")
        .parse()
        .map_err(|e| format!("--agent: {e}"))?;
    let reflex = vec![o.get("reflex-bin").unwrap_or("reflex").to_owned()];
    let reflex_args = match o.get("reflex-args") {
        Some(a) => split_template(a).map_err(|e| format!("--reflex-args: {e}"))?,
        None => Vec::new(),
    };
    if reflex_args
        .iter()
        .any(|a| a.contains("{request}") || a.contains("{model_output}"))
    {
        return Err("--reflex-args must not hold {request} or {model_output}".into());
    }
    let agent_argv = match agent {
        AgentKind::Reflex => {
            let mut v = reflex.clone();
            v.extend(["run", "--real"].map(str::to_owned));
            v.extend(reflex_args.iter().cloned());
            if o.flag("keep-model-output") {
                // A fresh file in the run's artifacts folder, per task run.
                v.extend(["--model-output-file", "{model_output}"].map(str::to_owned));
            }
            v.push("{request}".to_owned());
            Some(v)
        }
        AgentKind::External => template(o, "external-cmd", &["{request}"])?,
    };
    let checker = template(o, "check-cmd", &["{app}", "{predicate}"])?;
    let snapshot = template(o, "snapshot-cmd", &["{app}"])?;
    let mut c = RunConfig::new(agent);
    c.label = o.get("label").map(str::to_owned);
    // Masked: these strings go into results files and reports.
    c.agent_command = agent_argv
        .as_deref()
        .map_or("not given (--external-cmd)".into(), |a| {
            shown_command(&masked_all(a))
        });
    c.check_command = checker
        .as_deref()
        .map_or("not given (--check-cmd)".into(), |a| {
            shown_command(&masked_all(a))
        });
    c.tasks_name = tasks_name;
    c.repeats = o.num("repeats", 1)?;
    c.budget_usd = o.num("budget-usd", 0.0)?;
    c.external_cost_usd = match o.get("external-cost-usd") {
        Some(_) => Some(o.num("external-cost-usd", 0.0)?),
        None => None,
    };
    c.cost_unknown_ok = o.flag("cost-unknown");
    c.timeout = Duration::from_secs_f64(o.num::<f64>("timeout-s", 60.0)?.max(0.0));
    c.poll = Duration::from_millis(o.num("poll-ms", 250)?);
    c.settle = Duration::from_millis(o.num("settle-ms", 3000)?);
    c.at_keyboard = o.flag("i-am-at-the-keyboard");
    c.keep_model_output = agent == AgentKind::Reflex && o.flag("keep-model-output");
    c.allow_outside_d29 = o.flag("allow-outside-d29");
    c.session = format!("{:04}", (reflex_types::now_unix_ms() / 1000) % 10_000);
    c.only = o.get("only").map(|s| {
        s.split(',')
            .map(|x| x.trim().to_owned())
            .filter(|x| !x.is_empty())
            .collect()
    });
    // Every real run starts each task from the same ground.
    c.baseline = true;
    c.difficulty = match o.get("difficulty") {
        Some(_) => {
            let d: u8 = o.num("difficulty", 0)?;
            if !(1..=4).contains(&d) {
                return Err("--difficulty takes 1 to 4".into());
            }
            Some(d)
        }
        None => None,
    };
    Ok(Setup {
        file,
        tasks_text,
        config: c,
        reflex,
        agent: agent_argv,
        checker,
        snapshot,
        reflex_args,
        external_reset: template(o, "external-reset-cmd", &[])?,
        check_timeout: match o.get("check-timeout-s") {
            Some(_) => {
                let t: f64 = o.num("check-timeout-s", 0.0)?;
                if !(t.is_finite() && t > 0.0) {
                    return Err("--check-timeout-s must be positive".into());
                }
                Some(Duration::from_secs_f64(t))
            }
            None => None,
        },
    })
}

/// [`rundir::mask_argv`].
fn masked_all(v: &[String]) -> Vec<String> {
    rundir::mask_argv(v)
}

/// The options as recorded: a command option's value is split, masked
/// argument by argument and joined again; any other value is masked as
/// text; and a value after a secret-named option is replaced whole.
pub fn masked_args(o: &Opts, skip: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in &o.options {
        if skip.contains(&k.as_str()) {
            continue;
        }
        out.push(format!("--{k}"));
        let Some(v) = v else { continue };
        let masked = if rundir::is_secret_flag(&format!("--{k}")) {
            "***".to_owned()
        } else if COMMAND_OPTIONS.contains(&k.as_str()) {
            match split_template(v) {
                Ok(argv) => rundir::join_argv(&masked_all(&argv)),
                Err(_) => rundir::mask_secrets(v),
            }
        } else {
            rundir::mask_secrets(v)
        };
        out.push(masked);
    }
    out
}

/// `YYYYMMDDTHHMMSSZ` of a Unix time in milliseconds (UTC).
pub fn utc_stamp(unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The default run directory under `target/`.
pub fn default_run_dir(agent: AgentKind, unix_ms: u64) -> PathBuf {
    PathBuf::from("target/reflex-bench/compare/runs").join(format!(
        "{}-{}",
        utc_stamp(unix_ms),
        agent.name()
    ))
}

/// Everything about one `compare run` besides the host.
pub struct RunRequest<'a> {
    /// The setup.
    pub setup: &'a Setup,
    /// The options as given (recorded in the manifest).
    pub opts: &'a Opts,
    /// The run directory.
    pub run_dir: &'a Path,
    /// Continue the run in `run_dir`.
    pub resume: bool,
    /// The parent run directory, for a rerun.
    pub parent: Option<String>,
    /// A legacy results file to write as well (`--out`).
    pub out: Option<PathBuf>,
}

/// A run directory made and its manifest written, ready for runs.
pub struct OpenRun<'r> {
    req: RunRequest<'r>,
    writer: RunDir,
    manifest: Manifest,
    manifest_live: Manifest,
    threads: Option<usize>,
    write_error: Option<String>,
}

/// Makes the run directory of `req` and writes its manifest; returns the
/// writer, the directory as the runs' sink, and the results so far.
/// Refuses, before the directory is touched, when the configuration may
/// not start.
pub fn open_run(req: RunRequest<'_>) -> Result<(OpenRun<'_>, RunDir, CompareResults), String> {
    let s = req.setup;
    if let Some(why) = s.config.refusal() {
        return Err(why);
    }
    // Unknown --only ids are refused before anything is made.
    s.config.selected(&s.file)?;
    let hash = super::sha256::hex(s.tasks_text.as_bytes());
    let dir = RunDir::create(req.run_dir, req.resume)?;
    let threads = std::thread::available_parallelism().ok().map(|n| n.get());
    let load_start = provenance::load_average();
    let started = reflex_types::now_unix_ms();
    let mut results = CompareResults {
        schema: crun::SCHEMA,
        agent: s.config.agent,
        label: s.config.label.clone(),
        agent_command: s.config.agent_command.clone(),
        check_command: s.config.check_command.clone(),
        tasks_file: s.config.tasks_name.clone(),
        tasks_per_repeat: 0,
        repeats: s.config.repeats,
        budget_usd: s.config.budget_usd,
        external_cost_usd: s.config.external_cost_usd,
        timeout_s: s.config.timeout.as_secs_f64(),
        poll_ms: s.config.poll.as_millis() as u64,
        settle_ms: s.config.settle.as_millis() as u64,
        commit: std::env::current_dir()
            .map(|d| Commit::find(&d))
            .unwrap_or_default(),
        machine: Machine::current(req.opts.get("machine").map(str::to_owned)),
        load: LoadRecord::judge(load_start, None, threads),
        started_unix_ms: started,
        finished_unix_ms: 0,
        stopped: None,
        spent_usd: 0.0,
        runs: Vec::new(),
        left_for_human: Vec::new(),
    };
    let mut manifest = Manifest {
        schema: 1,
        tool: format!("reflex-bench {}", env!("CARGO_PKG_VERSION")),
        commit: results.commit.clone(),
        tasks_file: s.config.tasks_name.clone(),
        tasks_sha256: hash.clone(),
        agent: s.config.agent,
        label: s.config.label.clone(),
        agent_command: masked_all(&s.agent.clone().unwrap_or_default()),
        check_command: masked_all(&s.checker.clone().unwrap_or_default()),
        snapshot_command: s.snapshot.as_deref().map(masked_all),
        models: req
            .opts
            .get("models")
            .map(|m| m.split(',').map(|x| x.trim().to_owned()).collect())
            .unwrap_or_default(),
        external_commit: req.opts.get("external-commit").map(str::to_owned),
        args: masked_args(req.opts, &["i-am-at-the-keyboard", "resume"]),
        machine: results.machine.clone(),
        load: results.load.clone(),
        started_unix_ms: started,
        finished_unix_ms: 0,
        budget_usd: s.config.budget_usd,
        spent_usd: 0.0,
        stopped: None,
        parent: req.parent.clone(),
        session: s.config.session.clone(),
    };
    if req.resume {
        let old = Loaded::read(req.run_dir)?;
        if old.manifest.agent != s.config.agent {
            return Err("--resume: the run directory is another agent's".into());
        }
        if old.manifest.tasks_sha256 != hash {
            return Err("--resume: the task file changed since the run started".into());
        }
        results.runs = old.runs.clone();
        results.spent_usd = old
            .runs
            .iter()
            .map(|r| r.cost_usd.unwrap_or(0.0) + r.overhead_usd)
            .sum();
        manifest.started_unix_ms = old.manifest.started_unix_ms;
        manifest.parent = old.manifest.parent.clone();
        manifest.load.start = old.manifest.load.start;
        results.started_unix_ms = old.manifest.started_unix_ms;
    }
    dir.write_tasks(&s.tasks_text)?;
    dir.write_manifest(&manifest)?;
    let writer = RunDir::create(dir.root(), true)?;
    let open = OpenRun {
        req,
        writer,
        manifest_live: manifest.clone(),
        manifest,
        threads,
        write_error: None,
    };
    Ok((open, dir, results))
}

impl OpenRun<'_> {
    /// After each run: progress line, results and manifest written.
    fn after_each(&mut self, r: &CompareResults, progress: &mut dyn FnMut(&str)) {
        if let Some(x) = r.runs.last() {
            progress(&format!(
                "{} {} #{}: {}{}",
                r.agent.name(),
                x.task,
                x.repeat,
                if x.success { "ok" } else { "failed" },
                match (x.seconds, x.failure) {
                    (Some(sec), _) => format!(" in {sec:.3} s"),
                    (None, Some(k)) => format!(" ({})", k.name()),
                    _ => String::new(),
                }
            ));
        }
        self.manifest_live.spent_usd = r.spent_usd;
        let w = self
            .writer
            .write_results(r)
            .and_then(|()| self.writer.write_manifest(&self.manifest_live));
        if let (Err(e), None) = (w, &self.write_error) {
            self.write_error = Some(e);
        }
        if let Some(out) = &self.req.out {
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = rundir::write_private(
                out,
                serde_json::to_string_pretty(r)
                    .unwrap_or_default()
                    .as_bytes(),
            );
        }
    }

    /// Final results and manifest written.
    fn finish(
        mut self,
        mut results: CompareResults,
        progress: &mut dyn FnMut(&str),
    ) -> Result<CompareResults, String> {
        results.finished_unix_ms = reflex_types::now_unix_ms();
        results.load =
            LoadRecord::judge(results.load.start, provenance::load_average(), self.threads);
        self.manifest.finished_unix_ms = results.finished_unix_ms;
        self.manifest.load = results.load.clone();
        self.manifest.spent_usd = results.spent_usd;
        self.manifest.stopped = results.stopped;
        self.writer.write_results(&results)?;
        self.writer.write_manifest(&self.manifest)?;
        if let Some(out) = &self.req.out {
            rundir::write_private(
                out,
                serde_json::to_string_pretty(&results)
                    .unwrap_or_default()
                    .as_bytes(),
            )
            .map_err(|e| format!("{}: {e}", shown_path(out)))?;
        }
        if let Some(e) = self.write_error.take() {
            progress(&format!("a partial write failed: {e}"));
        }
        Ok(results)
    }
}

/// Runs the tasks into a run directory with any host. Refuses, before the
/// directory is touched, when the configuration may not start.
pub fn run_into_dir(
    req: RunRequest<'_>,
    host: &mut dyn Host,
    progress: &mut dyn FnMut(&str),
) -> Result<CompareResults, String> {
    let s = req.setup;
    let (mut open, mut dir, results) = open_run(req)?;
    let results = {
        let open = std::cell::RefCell::new(&mut open);
        let progress = std::cell::RefCell::new(&mut *progress);
        crun::run(
            &s.file,
            &s.config,
            host,
            results,
            Some(&mut dir),
            &mut |r| {
                open.borrow_mut()
                    .after_each(r, &mut **progress.borrow_mut())
            },
        )?
    };
    open.finish(results, progress)
}

/// Two agents interleaved task by task ([`crun::run_pair`]), each into its
/// own run directory, each from the baseline before every task run.
pub fn run_pair_into_dirs(
    reqs: [RunRequest<'_>; 2],
    hosts: [&mut dyn Host; 2],
    progress: &mut dyn FnMut(&str),
) -> Result<[CompareResults; 2], String> {
    let [ra, rb] = reqs;
    let (sa, sb) = (ra.setup, rb.setup);
    let (mut oa, mut da, resa) = open_run(ra)?;
    let (mut ob, mut db, resb) = open_run(rb)?;
    let [ha, hb] = hosts;
    let progress = std::cell::RefCell::new(progress);
    let [a, b] = {
        let (ca, cb) = (
            std::cell::RefCell::new(&mut oa),
            std::cell::RefCell::new(&mut ob),
        );
        let mut fa =
            |r: &CompareResults| ca.borrow_mut().after_each(r, &mut **progress.borrow_mut());
        let mut fb =
            |r: &CompareResults| cb.borrow_mut().after_each(r, &mut **progress.borrow_mut());
        let ta = sa.config.selected(&sa.file)?.len();
        let tb = sb.config.selected(&sb.file)?.len();
        crun::run_pair(
            &sa.file,
            [
                crun::Lane::new(&sa.config, ha, resa, Some(&mut da), &mut fa, ta),
                crun::Lane::new(&sb.config, hb, resb, Some(&mut db), &mut fb, tb),
            ],
        )?
    };
    let p = progress.into_inner();
    Ok([oa.finish(a, p)?, ob.finish(b, p)?])
}
/// The options of a rerun: the first run's options (without the ones a
/// rerun never inherits), then the human's new ones, the first run's task
/// file copy, and the selection.
pub fn rerun_opts(parent: &Loaded, failed: bool, extra: &Opts) -> Result<Opts, String> {
    let ids: Vec<String> = if failed {
        let mut v: Vec<String> = parent
            .runs
            .iter()
            .filter(|r| !r.success)
            .map(|r| r.task.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    } else if let Some(only) = extra.get("only") {
        only.split(',').map(|x| x.trim().to_owned()).collect()
    } else {
        return Err("rerun needs --failed or --only ids".into());
    };
    if ids.is_empty() {
        return Err("nothing to rerun: no run failed".into());
    }
    let inherited = Opts::parse(parent.manifest.args.clone())?;
    // A command stored masked cannot be run again as stored: it must be
    // given again.
    for k in COMMAND_OPTIONS {
        if let Some(v) = inherited.get(k) {
            if v.contains("***") && extra.get(k).is_none() {
                return Err(format!(
                    "the first run's --{k} was stored with a secret masked; give --{k} again"
                ));
            }
        }
    }
    let mut o = Opts {
        positional: Vec::new(),
        options: inherited
            .options
            .into_iter()
            .filter(|(k, _)| !NOT_INHERITED.contains(&k.as_str()))
            .collect(),
    };
    // A changed agent drops the old agent's command unless given again.
    if extra
        .get("agent")
        .is_some_and(|a| Some(a) != o.get("agent"))
    {
        o.options
            .retain(|(k, _)| k != "external-cmd" && k != "external-cost-usd");
    }
    o.options.extend(
        extra
            .options
            .iter()
            .filter(|(k, _)| k != "only" && k != "failed")
            .cloned(),
    );
    o.options.push((
        "tasks".into(),
        Some(parent.root.join(rundir::TASKS_COPY).display().to_string()),
    ));
    o.options.push(("only".into(), Some(ids.join(","))));
    Ok(o)
}

/// Reads a report input: a run directory or a results JSON file.
pub fn load_results(p: &Path) -> Result<CompareResults, String> {
    if p.is_dir() {
        Ok(Loaded::read(p)?.results())
    } else {
        CompareResults::load(p)
    }
}

/// `compare report` text for one or two inputs.
pub fn report(paths: &[PathBuf]) -> Result<String, String> {
    let loaded = paths
        .iter()
        .map(|p| load_results(p).map(|r| (shown_path(p), r)))
        .collect::<Result<Vec<_>, _>>()?;
    let logs: Vec<_> = paths
        .iter()
        .zip(&loaded)
        .map(|(p, (_, r))| {
            p.is_dir()
                .then(|| super::logcost::LogCost::of_run_dir(p, &r.runs))
                .flatten()
        })
        .collect();
    let timings: Vec<_> = paths
        .iter()
        .zip(&loaded)
        .map(|(p, (_, r))| {
            (p.is_dir() && r.agent == super::run::AgentKind::Reflex)
                .then(|| super::timing::Timing::of_run_dir(p, &r.runs))
                .flatten()
        })
        .collect();
    super::report::report_with_extras(&loaded, &logs, &timings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamps() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        // 2026-12-16 12:34:56 UTC.
        assert_eq!(utc_stamp(1_797_424_496_000), "20261216T123456Z");
        assert!(default_run_dir(AgentKind::Reflex, 0)
            .display()
            .to_string()
            .ends_with("19700101T000000Z-reflex"));
    }

    #[test]
    fn commands_and_options_are_masked_before_flattening() {
        let tmp = std::env::temp_dir().join(format!("rb-mask-{}", std::process::id()));
        std::fs::write(&tmp, BUILTIN).unwrap();
        let o = Opts::parse(
            [
                "--agent",
                "external",
                "--external-cmd",
                "freefall --api-key k9z {request}",
                "--check-cmd",
                "chk --auth 'p w' -H 'Authorization: Basic dXNlcjpwYXNz' {app} {predicate}",
                "--snapshot-cmd",
                "snap --token t0k {app}",
                "--label",
                "run with Bearer abcdefghijkl",
                "--tasks",
            ]
            .map(String::from)
            .into_iter()
            .chain([tmp.display().to_string()]),
        )
        .unwrap();
        let s = setup(&o).unwrap();
        let _ = std::fs::remove_file(&tmp);
        // Short secrets alone in their argument: caught only at argv level.
        assert_eq!(s.config.agent_command, "freefall --api-key *** {request}");
        assert!(
            !s.config.check_command.contains("p w"),
            "{}",
            s.config.check_command
        );
        assert!(
            !s.config.check_command.contains("dXNlcjpwYXNz"),
            "{}",
            s.config.check_command
        );
        let args = masked_args(&o, &[]);
        let joined = args.join(" ");
        for secret in ["k9z", "p w", "dXNlcjpwYXNz", "t0k", "abcdefghijkl"] {
            assert!(!joined.contains(secret), "{secret}: {joined}");
        }
        // A masked command value still splits into the same shape.
        let i = args.iter().position(|a| a == "--check-cmd").unwrap();
        let back = split_template(&args[i + 1]).unwrap();
        assert_eq!(back[0], "chk");
        assert_eq!(back[2], "***");
        assert!(back.contains(&"{predicate}".to_owned()));
    }

    #[test]
    fn options_round_trip() {
        let o = Opts::parse(
            [
                "--agent",
                "external",
                "--cost-unknown",
                "--only",
                "a,b",
                "x",
            ]
            .map(String::from),
        )
        .unwrap();
        assert_eq!(o.positional, vec!["x"]);
        assert!(o.flag("cost-unknown"));
        assert_eq!(o.get("only"), Some("a,b"));
        assert_eq!(
            o.to_args(&["only"]),
            vec!["--agent", "external", "--cost-unknown"]
        );
    }
}
