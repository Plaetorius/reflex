//! A `compare run` directory: everything one run did, self-contained, for
//! audit, triage, replay and regression cases.
//!
//! ```text
//! <run-dir>/manifest.json     tool, commit, task file hash, agent, commands, flags,
//!                             machine, load, times, budget, spend, parent
//! <run-dir>/tasks.yaml        the task file as run (its SHA-256 is in the manifest)
//! <run-dir>/runs.jsonl        one line per task run, appended and flushed as it ends
//! <run-dir>/results.json      the same runs as `compare report` reads them
//! <run-dir>/artifacts/<task>-<n>/
//!     stdout.txt stderr.txt   the agent's output, capped, secrets masked
//!     check.txt               the check command's last output
//!     snapshot-before.txt snapshot-after.txt   with --snapshot-cmd
//!     reflex-log.jsonl        Reflex's request log lines of the run's window
//!     external/<file>         external log files changed during the run
//! ```
//!
//! A run directory can hold text from the bench apps and the human's home
//! path. These commands never write one into the repository, and what
//! they print shows paths without the home folder.

use super::run::{
    AgentKind, Artifacts, CompareResults, FailureKind, RunRecord, RunSink, StopReason, SCHEMA,
};
use super::tasks::{Area, CompareFile, FileCheck};
use crate::log::shown_path;
use crate::provenance::{Commit, LoadRecord, Machine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Most bytes kept of one artifact.
pub const ARTIFACT_CAP: usize = 256 * 1024;

/// The manifest file.
pub const MANIFEST: &str = "manifest.json";
/// The task file copy.
pub const TASKS_COPY: &str = "tasks.yaml";
/// The run lines.
pub const RUNS: &str = "runs.jsonl";
/// The results file.
pub const RESULTS: &str = "results.json";
/// The artifacts folder.
pub const ARTIFACTS: &str = "artifacts";

/// What a run directory says about its run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// Format version.
    pub schema: u32,
    /// `reflex-bench <version>`.
    pub tool: String,
    /// This repository's commit.
    pub commit: Commit,
    /// The task file as given (shown, no home folder).
    pub tasks_file: String,
    /// SHA-256 of the task file's bytes (also of `tasks.yaml` here).
    pub tasks_sha256: String,
    /// The agent.
    pub agent: AgentKind,
    /// The human's label.
    pub label: Option<String>,
    /// The agent command template, exact.
    pub agent_command: Vec<String>,
    /// The check command template, exact.
    pub check_command: Vec<String>,
    /// The snapshot command template, exact.
    pub snapshot_command: Option<Vec<String>>,
    /// Model names, as given with `--models`.
    pub models: Vec<String>,
    /// The external agent's commit, as given with `--external-commit`.
    pub external_commit: Option<String>,
    /// The `compare run` options as given (never `--i-am-at-the-keyboard`).
    pub args: Vec<String>,
    /// The machine.
    pub machine: Machine,
    /// The load at start and end.
    pub load: LoadRecord,
    /// Start, Unix ms.
    pub started_unix_ms: u64,
    /// End, Unix ms (0 while running).
    pub finished_unix_ms: u64,
    /// The budget.
    pub budget_usd: f64,
    /// Spend so far.
    pub spent_usd: f64,
    /// Why it stopped early.
    pub stopped: Option<StopReason>,
    /// The run directory this one re-runs cases of.
    pub parent: Option<String>,
    /// The marker suffix.
    pub session: String,
}

/// Words that mark a flag or field as naming a secret. One list for the
/// text patterns of [`mask_secrets`] and the argument rule of
/// [`mask_argv`].
pub const SECRET_WORDS: &[&str] = &[
    "api-key", "api_key", "apikey", "token", "secret", "password", "passwd", "auth",
];

/// A command-line flag that names a secret (`--token`, `-H`-free forms
/// like `--auth`): the argument after it is a secret.
pub fn is_secret_flag(a: &str) -> bool {
    let a = a.to_ascii_lowercase();
    a.starts_with('-') && !a.contains('=') && SECRET_WORDS.iter().any(|w| a.contains(w))
}

/// Replaces API keys, bearer and basic credentials, and the values of
/// secret-named fields and flags with `***`, quoted or not.
pub fn mask_secrets(text: &str) -> String {
    use std::sync::OnceLock;
    static RES: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        let words = SECRET_WORDS
            .iter()
            .map(|w| regex::escape(w))
            .collect::<Vec<_>>()
            .join("|");
        [
            (r"sk-[A-Za-z0-9_\-]{8,}".to_owned(), "sk-***"),
            // `Bearer x`, `Basic x`, quoted or not.
            (
                r#"(?i)\b((?:bearer|basic)\s+["']?)[A-Za-z0-9._\-~+/=]{6,}"#.to_owned(),
                "${1}***",
            ),
            // `authorization: x`, `api_key="x"`, `token=x`, a value that is
            // not a scheme word.
            (
                format!(
                    r#"(?i)((?:x-api-key|authorization|{words})["']?\s*[:=]\s*["']?)(?:bearer\s+|basic\s+)?[^\s"',;]{{6,}}"#
                ),
                "${1}***",
            ),
            (r"AIza[0-9A-Za-z_\-]{20,}".to_owned(), "AIza***"),
            // `--token x`, `--api-key="x"`.
            (
                format!(
                    r#"(?i)(--?[a-z0-9_-]*(?:{words})[a-z0-9_-]*(?:\s+|=)["']?)[^\s"']{{6,}}"#
                ),
                "${1}***",
            ),
        ]
        .into_iter()
        .filter_map(|(p, r)| regex::Regex::new(&p).ok().map(|re| (re, r)))
        .collect()
    });
    let mut s = text.to_owned();
    for (re, rep) in res {
        s = re.replace_all(&s, *rep).into_owned();
    }
    s
}

/// An argv masked argument by argument, before any flattening: each
/// argument through [`mask_secrets`], and an argument after a flag that
/// names a secret ([`is_secret_flag`]) replaced whole.
pub fn mask_argv(v: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(v.len());
    for (i, a) in v.iter().enumerate() {
        if i > 0 && is_secret_flag(&v[i - 1]) && !a.starts_with('-') {
            out.push("***".to_owned());
        } else {
            out.push(mask_secrets(a));
        }
    }
    out
}

/// Joins an argv so `split_template` reads it back: an argument with a
/// space or a quote is quoted.
pub fn join_argv(v: &[String]) -> String {
    v.iter()
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) || a.contains(['"', '\'']) {
                if a.contains('"') {
                    format!("'{a}'")
                } else {
                    format!("\"{a}\"")
                }
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The bytes as text, secrets masked, capped at [`ARTIFACT_CAP`].
pub fn capped(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut s = mask_secrets(&text);
    if s.len() > ARTIFACT_CAP {
        let mut cut = ARTIFACT_CAP;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str(&format!("\n[truncated at {ARTIFACT_CAP} bytes]\n"));
    }
    s
}

/// `*` and `?` in one file name.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    go(&p, &n)
}

/// The JSON lines whose top-level `*_unix_ms` field falls in the window.
pub fn lines_in_window(text: &str, from_unix_ms: u64, to_unix_ms: u64) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let Ok(serde_json::Value::Object(m)) = serde_json::from_str(line) else {
            continue;
        };
        let hit = m.iter().any(|(k, v)| {
            k.ends_with("unix_ms")
                && v.as_u64()
                    .is_some_and(|t| (from_unix_ms..=to_unix_ms).contains(&t))
        });
        if hit {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Makes a folder (and its parents) readable by the owner only (0700; a
/// parent that exists is left as it is).
pub fn private_dir(p: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        b.mode(0o700);
        b.create(p)?;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    b.create(p)
}

/// Opens a file readable by the owner only (0600), created if missing.
pub fn private_file(p: &Path, append: bool) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true);
    if append {
        o.append(true);
    } else {
        o.write(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

/// Writes a whole file, owner only.
pub fn write_private(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    private_file(p, false)?.write_all(bytes)
}

/// A run directory being written.
pub struct RunDir {
    root: PathBuf,
}

impl RunDir {
    /// Makes a new run directory; refuses one that already has a manifest
    /// unless `resume`.
    pub fn create(root: &Path, resume: bool) -> Result<RunDir, String> {
        let has = root.join(MANIFEST).exists();
        if has && !resume {
            return Err(format!(
                "{} holds a run already (give --resume to continue it)",
                shown_path(root)
            ));
        }
        if !has && resume {
            return Err(format!("{}: nothing to resume", shown_path(root)));
        }
        private_dir(root)
            .and_then(|()| private_dir(&root.join(ARTIFACTS)))
            .map_err(|e| format!("{}: {e}", shown_path(root)))?;
        Ok(RunDir {
            root: root.to_path_buf(),
        })
    }

    /// Its path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let p = self.root.join(name);
        let tmp = self.root.join(format!(".{name}.tmp"));
        write_private(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, &p))
            .map_err(|e| format!("{}: {e}", shown_path(&p)))
    }

    /// Writes the manifest.
    pub fn write_manifest(&self, m: &Manifest) -> Result<(), String> {
        self.write(
            MANIFEST,
            serde_json::to_string_pretty(m)
                .unwrap_or_default()
                .as_bytes(),
        )
    }

    /// Writes the task file copy.
    pub fn write_tasks(&self, text: &str) -> Result<(), String> {
        self.write(TASKS_COPY, text.as_bytes())
    }

    /// Writes the results file.
    pub fn write_results(&self, r: &CompareResults) -> Result<(), String> {
        self.write(
            RESULTS,
            serde_json::to_string_pretty(r)
                .unwrap_or_default()
                .as_bytes(),
        )
    }
}

/// The artifacts folder of one run, relative to the run directory.
pub fn artifacts_rel(task: &str, repeat: u32) -> String {
    format!("{ARTIFACTS}/{task}-{repeat}")
}

impl RunSink for RunDir {
    fn artifacts(&mut self, record: &RunRecord, a: &Artifacts) -> Result<String, String> {
        let rel = artifacts_rel(&record.task, record.repeat);
        let dir = self.root.join(&rel);
        private_dir(&dir).map_err(|e| format!("{}: {e}", shown_path(&dir)))?;
        let put = |name: &str, bytes: &[u8]| {
            write_private(&dir.join(name), capped(bytes).as_bytes())
                .map_err(|e| format!("{}: {e}", shown_path(&dir.join(name))))
        };
        put("stdout.txt", &a.output.stdout)?;
        put("stderr.txt", &a.output.stderr)?;
        put("check.txt", a.check_output.as_bytes())?;
        if let Some(s) = &a.snapshot_before {
            put("snapshot-before.txt", s.as_bytes())?;
        }
        if let Some(s) = &a.snapshot_after {
            put("snapshot-after.txt", s.as_bytes())?;
        }
        if let Some(s) = &a.reflex_log {
            put("reflex-log.jsonl", s.as_bytes())?;
        }
        if !a.external_logs.is_empty() {
            let ext = dir.join("external");
            private_dir(&ext).map_err(|e| e.to_string())?;
            for (name, bytes) in &a.external_logs {
                // A plain file name only.
                let safe: String = name
                    .chars()
                    .map(|c| if c == '/' || c == '\\' { '_' } else { c })
                    .collect();
                write_private(
                    &ext.join(safe.trim_start_matches('.')),
                    capped(bytes).as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(rel)
    }

    fn model_output_path(
        &mut self,
        task: &str,
        repeat: u32,
    ) -> Result<Option<(PathBuf, String)>, String> {
        let rel = artifacts_rel(task, repeat);
        let dir = self.root.join(&rel);
        private_dir(&dir).map_err(|e| format!("{}: {e}", shown_path(&dir)))?;
        // A fresh name: Reflex refuses an existing file, and nothing kept
        // from an earlier attempt is overwritten.
        for n in 1..=100u32 {
            let name = if n == 1 {
                format!("{}.json", super::modelout::FILE)
            } else {
                format!("{}-{n}.json", super::modelout::FILE)
            };
            if std::fs::symlink_metadata(dir.join(&name)).is_err() {
                return Ok(Some((dir.join(&name), format!("{rel}/{name}"))));
            }
        }
        Err(format!("{}: no free model output name", shown_path(&dir)))
    }

    fn append(&mut self, record: &RunRecord) -> Result<(), String> {
        let p = self.root.join(RUNS);
        let mut f = private_file(&p, true).map_err(|e| format!("{}: {e}", shown_path(&p)))?;
        let line = serde_json::to_string(record).map_err(|e| e.to_string())?;
        f.write_all(format!("{line}\n").as_bytes())
            .and_then(|()| f.sync_data())
            .map_err(|e| format!("{}: {e}", shown_path(&p)))
    }
}

/// A run directory read back.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// Its path.
    pub root: PathBuf,
    /// The manifest.
    pub manifest: Manifest,
    /// The runs, from `runs.jsonl`.
    pub runs: Vec<RunRecord>,
    /// Damaged lines skipped (a cut-off last line is not counted).
    pub damaged_lines: usize,
}

impl Loaded {
    /// Reads a run directory.
    pub fn read(root: &Path) -> Result<Loaded, String> {
        let shown = shown_path(root);
        let text = std::fs::read_to_string(root.join(MANIFEST))
            .map_err(|e| format!("{shown}: no readable {MANIFEST}: {e}"))?;
        let manifest: Manifest =
            serde_json::from_str(&text).map_err(|e| format!("{shown}/{MANIFEST}: {e}"))?;
        let mut runs = Vec::new();
        let mut damaged = 0;
        if let Ok(text) = std::fs::read_to_string(root.join(RUNS)) {
            let complete = text.ends_with('\n');
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if l.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<RunRecord>(l) {
                    Ok(r) => runs.push(r),
                    Err(_) if i + 1 == lines.len() && !complete => {}
                    Err(_) => damaged += 1,
                }
            }
        }
        Ok(Loaded {
            root: root.to_path_buf(),
            manifest,
            runs,
            damaged_lines: damaged,
        })
    }

    /// The task file as run.
    pub fn tasks(&self) -> Result<CompareFile, String> {
        CompareFile::load(&self.root.join(TASKS_COPY))
    }

    /// The runs as `compare report` reads them.
    pub fn results(&self) -> CompareResults {
        let m = &self.manifest;
        let tasks: std::collections::BTreeSet<&str> =
            self.runs.iter().map(|r| r.task.as_str()).collect();
        let arg = |k: &str| {
            m.args
                .iter()
                .position(|a| a == k)
                .and_then(|i| m.args.get(i + 1))
                .and_then(|v| v.parse::<f64>().ok())
        };
        CompareResults {
            schema: SCHEMA,
            agent: m.agent,
            label: m.label.clone(),
            agent_command: super::run::shown_command(&m.agent_command),
            check_command: super::run::shown_command(&m.check_command),
            tasks_file: m.tasks_file.clone(),
            tasks_per_repeat: tasks.len(),
            repeats: self.runs.iter().map(|r| r.repeat).max().unwrap_or(0),
            budget_usd: m.budget_usd,
            external_cost_usd: arg("--external-cost-usd"),
            timeout_s: arg("--timeout-s").unwrap_or(60.0),
            poll_ms: arg("--poll-ms").unwrap_or(250.0) as u64,
            settle_ms: arg("--settle-ms").unwrap_or(3000.0) as u64,
            commit: m.commit.clone(),
            machine: m.machine.clone(),
            load: m.load.clone(),
            started_unix_ms: m.started_unix_ms,
            finished_unix_ms: m.finished_unix_ms,
            stopped: m.stopped,
            spent_usd: m.spent_usd,
            runs: self.runs.clone(),
            left_for_human: Vec::new(),
        }
    }

    /// A run's artifacts folder, as printed.
    pub fn shown_artifacts(&self, r: &RunRecord) -> String {
        let rel = r
            .artifacts
            .clone()
            .unwrap_or_else(|| artifacts_rel(&r.task, r.repeat));
        shown_path(&self.root.join(rel))
    }

    /// The name printed for this run directory.
    pub fn name(&self) -> String {
        shown_path(&self.root)
    }
}

/// Task runs two run directories share (same task, same repeat) whose
/// start fingerprints differ, or that have one on one side only. Runs
/// skipped, or whose baseline or setup failed, never started and are left
/// out.
pub fn start_differences(a: &Loaded, b: &Loaded) -> Vec<String> {
    let mut out = Vec::new();
    for ra in &a.runs {
        let Some(rb) = b
            .runs
            .iter()
            .find(|r| r.task == ra.task && r.repeat == ra.repeat)
        else {
            continue;
        };
        // A failed baseline or setup (or a skipped task) never reached its
        // start: it is in the failures, not a start that differs.
        let never = |r: &RunRecord| {
            matches!(
                r.failure,
                Some(FailureKind::SetupFailed | FailureKind::SkippedAppUnavailable)
            )
        };
        if never(ra) || never(rb) {
            continue;
        }
        match (&ra.fingerprint, &rb.fingerprint) {
            (Some(fa), Some(fb)) if !fa.same_ground(fb) => out.push(format!(
                "{} #{}: {}: {} | {}: {}",
                ra.task,
                ra.repeat,
                a.manifest.agent.name(),
                fa.describe(),
                b.manifest.agent.name(),
                fb.describe()
            )),
            (Some(_), None) | (None, Some(_)) => out.push(format!(
                "{} #{}: a fingerprint on one side only",
                ra.task, ra.repeat
            )),
            _ => {}
        }
    }
    out
}

/// Every problem `compare audit` finds; empty when the directory is sound.
pub fn audit(root: &Path) -> Vec<String> {
    let mut p = Vec::new();
    let d = match Loaded::read(root) {
        Ok(d) => d,
        Err(e) => return vec![e],
    };
    match std::fs::read(root.join(TASKS_COPY)) {
        Ok(bytes) => {
            if super::sha256::hex(&bytes) != d.manifest.tasks_sha256 {
                p.push(format!(
                    "{TASKS_COPY} does not match the manifest's SHA-256"
                ));
            }
        }
        Err(_) => p.push(format!("{TASKS_COPY} is missing")),
    }
    let ids: Vec<String> = d
        .tasks()
        .map(|f| f.tasks.into_iter().map(|t| t.id).collect())
        .unwrap_or_default();
    if d.damaged_lines > 0 {
        p.push(format!("{RUNS}: {} damaged line(s)", d.damaged_lines));
    }
    let mut seen = std::collections::BTreeSet::new();
    for r in &d.runs {
        let who = format!("{} #{}", r.task, r.repeat);
        if !seen.insert((r.task.clone(), r.repeat)) {
            p.push(format!("{who}: recorded twice"));
        }
        if !ids.is_empty() && !ids.contains(&r.task) {
            p.push(format!("{who}: not in the task file"));
        }
        match &r.artifacts {
            None => p.push(format!("{who}: no artifacts recorded")),
            Some(rel) => {
                let dir = root.join(rel);
                if !dir.is_dir() {
                    p.push(format!("{who}: artifacts folder {rel} is missing"));
                } else if r.agent_start_ms.is_some() {
                    for f in ["stdout.txt", "stderr.txt", "check.txt"] {
                        if !dir.join(f).is_file() {
                            p.push(format!("{who}: {rel}/{f} is missing"));
                        }
                    }
                }
            }
        }
        if let (Some(start), Some(end)) = (r.agent_start_ms, r.setup_end_ms) {
            if start < end {
                p.push(format!("{who}: the agent started before setup ended"));
            }
        }
        if let (Some(a), Some(b)) = (r.setup_start_ms, r.setup_end_ms) {
            if b < a {
                p.push(format!("{who}: setup ended before it started"));
            }
        }
        if r.success {
            let start = r.agent_start_ms.unwrap_or(u64::MAX);
            let false_before = r
                .polls
                .iter()
                .any(|x| x.at_ms <= start && x.holds == Some(false));
            let true_after = r
                .polls
                .iter()
                .any(|x| x.at_ms >= start && x.holds == Some(true));
            if !false_before || !true_after || r.first_true_ms.is_none() || r.seconds.is_none() {
                p.push(format!(
                    "{who}: a success needs a reading false before the request and true after it"
                ));
            }
        }
    }
    let spent: f64 = d
        .runs
        .iter()
        .map(|r| r.cost_usd.unwrap_or(0.0) + r.overhead_usd)
        .sum();
    let budget = d.manifest.budget_usd;
    if spent > budget + 1e-9 || d.manifest.spent_usd > budget + 1e-9 {
        p.push(format!(
            "spend ${:.4} (runs) / ${:.4} (manifest) is over the budget ${budget:.4}",
            spent, d.manifest.spent_usd
        ));
    }
    if (spent - d.manifest.spent_usd).abs() > 1e-6 && d.manifest.finished_unix_ms > 0 {
        p.push(format!(
            "the runs add up to ${spent:.4} but the manifest says ${:.4}",
            d.manifest.spent_usd
        ));
    }
    p
}

/// Per task: all runs passed, none did, or some.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every run passed.
    Pass,
    /// No run passed.
    Fail,
    /// Some did.
    Flaky,
}

/// Each task's verdict and median seconds of its successes.
pub fn verdicts(runs: &[RunRecord]) -> BTreeMap<String, (Verdict, Option<f64>)> {
    let mut by: BTreeMap<String, Vec<&RunRecord>> = BTreeMap::new();
    for r in runs {
        by.entry(r.task.clone()).or_default().push(r);
    }
    by.into_iter()
        .map(|(k, rs)| {
            let ok = rs.iter().filter(|r| r.success).count();
            let v = if ok == rs.len() {
                Verdict::Pass
            } else if ok == 0 {
                Verdict::Fail
            } else {
                Verdict::Flaky
            };
            let mut ms: Vec<u64> = rs
                .iter()
                .filter_map(|r| r.seconds)
                .map(|s| (s * 1000.0).round() as u64)
                .collect();
            ms.sort_unstable();
            let med = crate::stats::nearest_rank(&ms, 50.0).map(|m| m as f64 / 1000.0);
            (k, (v, med))
        })
        .collect()
}

fn area_name(a: Option<Area>) -> &'static str {
    a.map_or("unrated", Area::name)
}

/// `compare triage`: failed runs by kind and area, and with a second run
/// directory the tasks one passed and the other failed.
pub fn triage(a: &Loaded, b: Option<&Loaded>) -> String {
    triage_with(a, b, false)
}

/// The words Reflex prints when its planner ran and proposed nothing.
pub const NO_ACTION: &str = "proposed no action";

/// The failed runs whose output says the planner proposed no action.
fn no_action_runs(d: &Loaded) -> Vec<&RunRecord> {
    d.runs
        .iter()
        .filter(|r| !r.success)
        .filter(|r| {
            let Some(rel) = &r.artifacts else {
                return false;
            };
            ["stdout.txt", "stderr.txt"].iter().any(|f| {
                std::fs::read(d.root.join(rel).join(f))
                    .is_ok_and(|b| String::from_utf8_lossy(&b).contains(NO_ACTION))
            })
        })
        .collect()
}

/// The runs that proposed no action, classified by their kept model
/// output; the model's text only with `show`.
fn no_action_section(d: &Loaded, show: bool) -> String {
    use super::modelout::{classify_kept, NoActionKind};
    let runs = no_action_runs(d);
    if runs.is_empty() {
        return String::new();
    }
    let mut s = format!(
        "### Proposed no action: {} run(s), by the model's last turn\n\n",
        runs.len()
    );
    let rows: Vec<_> = runs
        .iter()
        .map(|r| {
            let (k, out) = classify_kept(&d.root, r.model_output.as_ref());
            (r, k, out)
        })
        .collect();
    let mut by: BTreeMap<NoActionKind, usize> = BTreeMap::new();
    for (_, k, _) in &rows {
        *by.entry(*k).or_default() += 1;
    }
    s.push_str("| kind | runs |\n|---|---:|\n");
    for (k, n) in &by {
        s.push_str(&format!("| {} | {n} |\n", k.name()));
    }
    s.push_str("\n| task | repeat | kind | turns |\n|---|---:|---|---:|\n");
    for (r, k, out) in &rows {
        let turns = out.as_ref().map_or("-".into(), |o| {
            format!(
                "{}{}",
                o.turns.len(),
                if o.truncated { " (truncated)" } else { "" }
            )
        });
        s.push_str(&format!(
            "| `{}` | {} | {} | {turns} |\n",
            r.task,
            r.repeat,
            k.name()
        ));
    }
    s.push('\n');
    if show {
        s.push_str("The model's text (--show-model-output; it may quote the screen):\n\n");
        for (r, _, out) in &rows {
            let Some(out) = out else { continue };
            for (i, t) in out.turns.iter().enumerate() {
                s.push_str(&format!(
                    "`{}` #{} turn {}:\n\n~~~~text\n{}\n~~~~\n\n",
                    r.task,
                    r.repeat,
                    i + 1,
                    t.replace("~~~~", "~ ~ ~ ~")
                ));
            }
        }
    }
    s
}

/// [`triage`], and with `show_model_output` the kept model text of the
/// runs that proposed no action.
pub fn triage_with(a: &Loaded, b: Option<&Loaded>, show_model_output: bool) -> String {
    let mut s = String::new();
    for d in std::iter::once(a).chain(b) {
        let failed: Vec<&RunRecord> = d.runs.iter().filter(|r| !r.success).collect();
        s.push_str(&format!(
            "## Failures: {} ({}), {} of {} run(s)\n\n",
            d.manifest
                .label
                .as_deref()
                .unwrap_or(d.manifest.agent.name()),
            d.name(),
            failed.len(),
            d.runs.len()
        ));
        let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
        let mut by_area: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &failed {
            *by_kind
                .entry(r.failure.map_or("unknown", FailureKind::name))
                .or_default() += 1;
            *by_area.entry(area_name(r.area)).or_default() += 1;
        }
        s.push_str("| failure kind | runs |\n|---|---:|\n");
        for (k, n) in &by_kind {
            s.push_str(&format!("| {k} | {n} |\n"));
        }
        s.push_str("\n| area | failed runs |\n|---|---:|\n");
        let mut areas: Vec<_> = by_area.into_iter().collect();
        areas.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(y.0)));
        for (k, n) in areas {
            s.push_str(&format!("| {k} | {n} |\n"));
        }
        s.push_str("\n| task | repeat | area | difficulty | failure | artifacts |\n|---|---:|---|---:|---|---|\n");
        let mut sorted = failed.clone();
        sorted.sort_by_key(|r| (r.failure, r.task.clone(), r.repeat));
        for r in sorted {
            s.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | `{}` |\n",
                r.task,
                r.repeat,
                area_name(r.area),
                r.difficulty.map_or("-".into(), |d| d.to_string()),
                r.failure.map_or("unknown", FailureKind::name),
                d.shown_artifacts(r)
            ));
        }
        s.push('\n');
        s.push_str(&no_action_section(d, show_model_output));
    }
    if let Some(b) = b {
        let va = verdicts(&a.runs);
        let vb = verdicts(&b.runs);
        let name = |d: &Loaded| {
            d.manifest
                .label
                .clone()
                .unwrap_or_else(|| d.manifest.agent.name().to_owned())
        };
        for (x, y, vx, vy) in [(a, b, &va, &vb), (b, a, &vb, &va)] {
            s.push_str(&format!(
                "## {} passed, {} failed\n\n| task | area | {} artifacts | {} artifacts |\n|---|---|---|---|\n",
                name(x),
                name(y),
                name(x),
                name(y)
            ));
            for (task, (v, _)) in vx {
                if *v == Verdict::Pass && vy.get(task).is_some_and(|(w, _)| *w == Verdict::Fail) {
                    let first = |d: &Loaded| {
                        d.runs
                            .iter()
                            .find(|r| &r.task == task)
                            .map(|r| d.shown_artifacts(r))
                            .unwrap_or_default()
                    };
                    let area = x.runs.iter().find(|r| &r.task == task).and_then(|r| r.area);
                    s.push_str(&format!(
                        "| `{task}` | {} | `{}` | `{}` |\n",
                        area_name(area),
                        first(x),
                        first(y)
                    ));
                }
            }
            s.push('\n');
        }
        let flaky: Vec<&String> = va
            .iter()
            .chain(vb.iter())
            .filter(|(_, (v, _))| *v == Verdict::Flaky)
            .map(|(k, _)| k)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !flaky.is_empty() {
            s.push_str(&format!(
                "Flaky in at least one run directory (some repeats passed): {}\n",
                flaky
                    .iter()
                    .map(|t| format!("`{t}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    s
}

/// One task's change between two run directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Failed (some or all) in A, passed every run in B.
    Fixed,
    /// Passed every run in A, failed some in B.
    Regressed,
    /// Failed in both.
    StillFailing,
    /// Passed in both.
    StillPassing,
    /// Run in only one of them.
    OnlyOne,
}

impl Change {
    fn name(self) -> &'static str {
        match self {
            Change::Fixed => "fixed",
            Change::Regressed => "regressed",
            Change::StillFailing => "still failing",
            Change::StillPassing => "still passing",
            Change::OnlyOne => "in one run only",
        }
    }
}

/// Per task: its change and the median time change (B - A), seconds.
pub fn diff_tasks(a: &[RunRecord], b: &[RunRecord]) -> BTreeMap<String, (Change, Option<f64>)> {
    let va = verdicts(a);
    let vb = verdicts(b);
    let mut out = BTreeMap::new();
    for task in va.keys().chain(vb.keys()) {
        let (x, y) = (va.get(task), vb.get(task));
        let change = match (x, y) {
            (Some((p, _)), Some((q, _))) => match (*p == Verdict::Pass, *q == Verdict::Pass) {
                (false, true) => Change::Fixed,
                (true, false) => Change::Regressed,
                (false, false) => Change::StillFailing,
                (true, true) => Change::StillPassing,
            },
            _ => Change::OnlyOne,
        };
        let dt = match (x.and_then(|v| v.1), y.and_then(|v| v.1)) {
            (Some(p), Some(q)) => Some(q - p),
            _ => None,
        };
        out.insert(task.clone(), (change, dt));
    }
    out
}

/// One run's mark in `compare flaky`: `P` passed, `F` failed (judged),
/// `n` not judged (setup, check before the request, skipped), `-` not run.
fn mark_of(runs: &[&RunRecord]) -> String {
    if runs.is_empty() {
        return "-".into();
    }
    runs.iter()
        .map(|r| {
            if r.success {
                'P'
            } else if r
                .failure
                .is_some_and(FailureKind::says_nothing_about_the_agent)
            {
                'n'
            } else {
                'F'
            }
        })
        .collect()
}

/// `compare flaky`: per task and agent, the pass/fail pattern across run
/// directories (in the order given), so a task that flips from one run to
/// the next without a code change behind it shows. One attempt per task
/// and run makes a swing of a few tasks noise; a task that flips is noise
/// until several runs agree.
pub fn flaky(dirs: &[Loaded]) -> String {
    let mut agents: Vec<AgentKind> = dirs.iter().map(|d| d.manifest.agent).collect();
    agents.sort_by_key(|a| a.name());
    agents.dedup();
    let mut s = format!(
        "## Pass/fail per task across {} run directories\n\n",
        dirs.len()
    );
    for (i, d) in dirs.iter().enumerate() {
        s.push_str(&format!(
            "{}. {} ({})\n",
            i + 1,
            d.name(),
            d.manifest.agent.name()
        ));
    }
    s.push_str(
        "\nP passed, F failed, n not judged (setup, check before the request, skipped), - not run; \
         one mark per repeat, run directories in the order above, per agent.\n\n",
    );
    let tasks: std::collections::BTreeSet<&String> = dirs
        .iter()
        .flat_map(|d| d.runs.iter().map(|r| &r.task))
        .collect();
    // Per task and agent: the marks of that agent's directories.
    let pattern = |task: &str, agent: AgentKind| -> Vec<String> {
        dirs.iter()
            .filter(|d| d.manifest.agent == agent)
            .map(|d| {
                let runs: Vec<&RunRecord> = d.runs.iter().filter(|r| r.task == task).collect();
                mark_of(&runs)
            })
            .collect()
    };
    let flips = |p: &[String]| {
        let all: String = p.concat();
        all.contains('P') && all.contains('F')
    };
    let mut rows: Vec<(bool, &String, Vec<Vec<String>>)> = tasks
        .iter()
        .map(|t| {
            let ps: Vec<Vec<String>> = agents.iter().map(|a| pattern(t, *a)).collect();
            (ps.iter().any(|p| flips(p)), *t, ps)
        })
        .collect();
    rows.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(y.1)));
    s.push_str("| task |");
    for a in &agents {
        s.push_str(&format!(" {} |", a.name()));
    }
    s.push_str(" flips |\n|---|");
    for _ in &agents {
        s.push_str("---|");
    }
    s.push_str("---|\n");
    for (flip, t, ps) in &rows {
        s.push_str(&format!("| `{t}` |"));
        for p in ps {
            s.push_str(&format!(" {} |", p.join(" ")));
        }
        s.push_str(if *flip { " yes |\n" } else { " |\n" });
    }
    s.push('\n');
    for (i, a) in agents.iter().enumerate() {
        let (mut always, mut never, mut flip) = (0, 0, 0);
        for (_, _, ps) in &rows {
            let all = ps[i].concat();
            if flips(&ps[i]) {
                flip += 1;
            } else if all.contains('P') {
                always += 1;
            } else if all.contains('F') {
                never += 1;
            }
        }
        s.push_str(&format!(
            "- {}: {flip} task(s) both passed and failed, {always} passed whenever judged, {never} failed whenever judged.\n",
            a.name()
        ));
    }
    s
}

/// `compare diff` as Markdown.
pub fn diff(a: &Loaded, b: &Loaded) -> String {
    let d = diff_tasks(&a.runs, &b.runs);
    let mut s = format!("## Diff: {} -> {}\n\n", a.name(), b.name());
    let mut counts: BTreeMap<Change, usize> = BTreeMap::new();
    for (c, _) in d.values() {
        *counts.entry(*c).or_default() += 1;
    }
    for (c, n) in &counts {
        s.push_str(&format!("- {}: {n}\n", c.name()));
    }
    s.push_str("\n| task | change | median time change (s) |\n|---|---|---:|\n");
    let mut rows: Vec<_> = d.iter().collect();
    rows.sort_by_key(|(t, (c, _))| (*c, (*t).clone()));
    for (t, (c, dt)) in rows {
        s.push_str(&format!(
            "| `{t}` | {} | {} |\n",
            c.name(),
            dt.map_or("-".into(), |x| format!("{x:+.3}"))
        ));
    }
    s
}

/// One case for offline replay against Reflex's matcher and planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Case {
    /// Format version.
    pub schema: u32,
    /// `<task>-<repeat>`.
    pub id: String,
    /// The task id.
    pub task: String,
    /// The request as sent.
    pub request: String,
    /// The app the check reads.
    pub app: String,
    /// Other apps involved.
    #[serde(default)]
    pub involves: Vec<String>,
    /// The area.
    pub area: Option<Area>,
    /// The difficulty.
    pub difficulty: Option<u8>,
    /// The expected tree check, marker filled.
    pub check: Option<String>,
    /// The expected file checks, marker filled.
    #[serde(default)]
    pub files: Vec<FileCheck>,
    /// The expected output expression, marker filled.
    pub expect_output: Option<String>,
    /// The tree before the request, when captured.
    pub before_snapshot: Option<String>,
    /// What happened in the run.
    pub outcome: CaseOutcome,
}

/// The recorded outcome of a case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseOutcome {
    /// The agent.
    pub agent: AgentKind,
    /// The check held.
    pub success: bool,
    /// Why not.
    pub failure: Option<FailureKind>,
    /// Seconds, when successful.
    pub seconds: Option<f64>,
}

/// The current case format.
pub const CASE_SCHEMA: u32 = 1;

/// `compare export-cases`: one case file per run. Returns how many.
pub fn export_cases(d: &Loaded, out: &Path) -> Result<usize, String> {
    let tasks = d.tasks()?;
    private_dir(out).map_err(|e| format!("{}: {e}", shown_path(out)))?;
    let mut n = 0;
    for r in &d.runs {
        let Some(t) = tasks.tasks.iter().find(|t| t.id == r.task) else {
            continue;
        };
        let before = r.artifacts.as_ref().and_then(|rel| {
            std::fs::read_to_string(d.root.join(rel).join("snapshot-before.txt")).ok()
        });
        let case = Case {
            schema: CASE_SCHEMA,
            id: format!("{}-{}", r.task, r.repeat),
            task: r.task.clone(),
            request: if r.request.is_empty() {
                t.request_for(&r.mark)
            } else {
                r.request.clone()
            },
            app: t.app.clone(),
            involves: t.involves.clone(),
            area: t.area,
            difficulty: t.difficulty,
            check: t.check_for(&r.mark),
            files: t.files_for(&r.mark),
            expect_output: t.expect_for(&r.mark),
            before_snapshot: before,
            outcome: CaseOutcome {
                agent: d.manifest.agent,
                success: r.success,
                failure: r.failure,
                seconds: r.seconds,
            },
        };
        let p = out.join(format!("{}.json", case.id));
        write_private(
            &p,
            serde_json::to_string_pretty(&case)
                .unwrap_or_default()
                .as_bytes(),
        )
        .map_err(|e| format!("{}: {e}", shown_path(&p)))?;
        n += 1;
    }
    Ok(n)
}

/// Loads every case file of a folder, sorted by id.
pub fn load_cases(dir: &Path) -> Result<Vec<Case>, String> {
    let mut out = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", shown_path(dir)))?;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", shown_path(&p)))?;
        let c: Case =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", shown_path(&p)))?;
        if c.schema != CASE_SCHEMA {
            return Err(format!(
                "{}: case schema {} is not {CASE_SCHEMA}",
                shown_path(&p),
                c.schema
            ));
        }
        out.push(c);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        let s = mask_secrets(
            "key sk-ant-api03-abcdefghijkl done; Authorization: Bearer abc.def.ghijklmnop; api_key=\"zzzzzzzzzzzz\"",
        );
        assert!(!s.contains("abcdefghijkl"), "{s}");
        assert!(!s.contains("ghijklmnop"), "{s}");
        assert!(!s.contains("zzzzzzzzzzzz"), "{s}");
        assert!(s.contains("sk-***"));
        assert_eq!(mask_secrets("nothing secret"), "nothing secret");
        // Basic credentials, quoted values, and flags with their value.
        for (text, secret) in [
            (
                "Authorization: Basic dXNlcjpwYXNzd29yZA==",
                "dXNlcjpwYXNzd29yZA",
            ),
            ("-H 'Authorization: Basic dXNlcjpwYXNz'", "dXNlcjpwYXNz"),
            ("authorization=\"Bearer abcdefghij\"", "abcdefghij"),
            ("token: 'qwertyuiop'", "qwertyuiop"),
            ("--token \"zxcvbnmasd\" run", "zxcvbnmasd"),
            ("--auth=hjklhjklhjkl", "hjklhjklhjkl"),
            ("client_secret=\"s3cr3tvalue\"", "s3cr3tvalue"),
        ] {
            let m = mask_secrets(text);
            assert!(!m.contains(secret), "{text} -> {m}");
        }
    }

    #[test]
    fn argv_is_masked_argument_by_argument() {
        let v: Vec<String> = [
            "ff",
            "--token",
            "abc",
            "--auth",
            "pw12",
            "-k",
            "sk-abcdefghijkl",
            "{request}",
        ]
        .map(String::from)
        .to_vec();
        let m = mask_argv(&v);
        assert_eq!(
            m,
            [
                "ff",
                "--token",
                "***",
                "--auth",
                "***",
                "-k",
                "sk-***",
                "{request}"
            ]
        );
        // A short secret alone in its argument is caught only by the
        // argument rule, which is why masking happens before joining.
        assert!(mask_secrets(&v.join(" ")).contains("abc"));
        assert!(is_secret_flag("--API-KEY") && is_secret_flag("--authorization"));
        assert!(!is_secret_flag("--external-cmd") && !is_secret_flag("value"));
        // Joining reads back.
        let j = join_argv(&["a b".into(), "c".into(), "say \"hi\"".into()]);
        assert_eq!(
            super::super::run::split_template(&j).unwrap(),
            vec!["a b", "c", "say \"hi\""]
        );
    }

    #[test]
    fn artifacts_are_capped() {
        let big = vec![b'a'; ARTIFACT_CAP + 10];
        let s = capped(&big);
        assert!(s.len() < ARTIFACT_CAP + 100);
        assert!(s.contains("truncated"));
    }

    #[test]
    fn globs_and_windows() {
        assert!(glob_match("*.log", "freefall.log"));
        assert!(glob_match("run-??.txt", "run-12.txt"));
        assert!(!glob_match("*.log", "freefall.txt"));
        let text =
            "{\"request_end_unix_ms\": 150, \"x\": 1}\n{\"request_end_unix_ms\": 500}\nnot json\n";
        assert_eq!(
            lines_in_window(text, 100, 200),
            "{\"request_end_unix_ms\": 150, \"x\": 1}\n"
        );
    }
}
