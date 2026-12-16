//! The benchmark log: one JSON object per line, written by
//! [`JsonlRecorder`] and read back by [`read_logs`].
//!
//! A line is either an [`ActionLine`] (one [`ActionRecord`] as the executor
//! produced it, plus where it came from) or a [`RunLine`] (the outcome of one
//! run of one task, with the end-state verdict of the checker).
//!
//! The context added to a record ([`LineContext`]) holds only names from the
//! task file and from the benchmark itself: task name, app, run number,
//! backend, session, and flags. It never holds typed text or screen text.
//! The record itself arrives from the executor already redacted.

use reflex_types::{ActionRecord, PlanBackend, Recorder, RequestRecord, Rung, Tier};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Where an action or a run came from. Every field is a name chosen by the
/// task file or the benchmark, never text from the screen or typed text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineContext {
    /// The benchmark that wrote the line: `suite`, `reaction` or `inject`.
    #[serde(default)]
    pub bench: String,
    /// The task name from the task file.
    #[serde(default)]
    pub task: Option<String>,
    /// The app the task targets, for example `fixture`.
    #[serde(default)]
    pub app: Option<String>,
    /// Run number of the task, from zero.
    #[serde(default)]
    pub run: Option<u32>,
    /// The tier 3 backend, for tier 3 actions.
    #[serde(default)]
    pub backend: Option<PlanBackend>,
    /// Identifier of the tier 3 session, so connection time is counted once
    /// per session.
    #[serde(default)]
    pub session: Option<String>,
    /// True when the network and model clocks (`transport_us`,
    /// `inference_us`) and the connection clock came from a scripted
    /// provider: synthetic, not a measurement of any real provider.
    #[serde(default)]
    pub synthetic_upstream: bool,
    /// What the target is, for example
    /// `fixture-headless response_delay_ms=0`. App response time on the
    /// headless fixture is the model's configured delay, not a real app's.
    #[serde(default)]
    pub target: Option<String>,
}

/// One action, as recorded by the executor, with its context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionLine {
    /// Where it came from.
    pub ctx: LineContext,
    /// The task file's label for this step: true when the step is truly
    /// irreversible. `None` when the step has no label (reaction clicks).
    #[serde(default)]
    pub irreversible: Option<bool>,
    /// True when failure injection dropped or delayed this step's first
    /// delivery.
    #[serde(default)]
    pub injected: bool,
    /// The executor's record, unchanged.
    pub record: ActionRecord,
}

/// The outcome of one run of one task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunLine {
    /// Where it came from.
    pub ctx: LineContext,
    /// The tier that ran it.
    pub tier: Tier,
    /// The rung of the path: the committed route's rung for a routine, the
    /// slowest rung of the executed steps for a plan (decision D9). `None`
    /// when nothing ran.
    #[serde(default)]
    pub rung: Option<Rung>,
    /// How the run ended, as one word: `done`, `check_failed`,
    /// `not_confirmed`, `failed`, `stopped`, `no_route`, `plan_error`.
    pub status: String,
    /// The end-state predicate's verdict, from the checker. `None` when it
    /// could not be evaluated.
    #[serde(default)]
    pub end_state: Option<bool>,
    /// True when the end-state predicate passed. The success criterion.
    pub success: bool,
    /// Steps the executor recorded.
    pub steps: usize,
    /// Confirmations shown for routes that were then skipped as
    /// unsupported. They are latency but have no action record.
    #[serde(default)]
    pub skipped_confirmations: u32,
    /// Wall time of the run, in microseconds.
    pub elapsed_us: u64,
}

/// Who produced a request record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestSource {
    /// The executor, through [`Recorder::record_request`].
    Executor,
    /// The benchmark runner, from its own clocks: request end = the moment
    /// the runner submits the request, done = the moment the checker sees
    /// the task's goal true. Written for every request: the only source
    /// where the executor sends no record (tier 3 plan steps, H13 policies),
    /// and a microsecond cross-check next to the executor's for tier 1.
    Runner,
}

/// One request from end to end: the amendment 2 north-star metric.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestLine {
    /// Where it came from.
    pub ctx: LineContext,
    /// Who measured it.
    pub source: RequestSource,
    /// Time-to-done in microseconds, when the runner measured it on a
    /// monotonic clock. The record's own fields have millisecond
    /// resolution, which is too coarse for the in-memory fixture.
    #[serde(default)]
    pub time_to_done_us: Option<u64>,
    /// Time-to-first-action in microseconds, same source.
    #[serde(default)]
    pub time_to_first_action_us: Option<u64>,
    /// The record.
    pub record: RequestRecord,
}

impl RequestLine {
    /// Time-to-done in microseconds: the runner's monotonic measurement
    /// when there is one, else the record's milliseconds.
    pub fn ttd_us(&self) -> Option<u64> {
        self.time_to_done_us
            .or_else(|| self.record.time_to_done_ms().map(|m| m * 1000))
    }

    /// Time-to-first-action in microseconds, same rule.
    pub fn ttfa_us(&self) -> Option<u64> {
        self.time_to_first_action_us
            .or_else(|| self.record.time_to_first_action_ms().map(|m| m * 1000))
    }
}

/// One line of the log. Every line is one JSON object with a `kind`
/// discriminator: `action`, `run` or `request`. Logs written before
/// `request` lines existed read unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BenchLine {
    /// One action.
    Action(Box<ActionLine>),
    /// One run of one task.
    Run(RunLine),
    /// One request, end to end.
    Request(RequestLine),
}

/// A path as this crate prints it: never absolute, never with the user's
/// name (the repository is public and outputs get pasted). Relative to the
/// working directory when under it, `~/...` under the home directory,
/// `$TMPDIR/...` under the temp directory, otherwise `.../<file name>`. A
/// relative path is printed as given.
pub fn shown_path(p: &Path) -> String {
    if p.is_relative() {
        return p.display().to_string();
    }
    // The file and its directories may not exist yet: canonicalize the
    // nearest existing ancestor and keep the rest as written.
    let canon = |q: &Path| {
        q.ancestors()
            .find_map(|a| {
                let base = a.canonicalize().ok()?;
                Some(base.join(q.strip_prefix(a).ok()?))
            })
            .unwrap_or_else(|| q.to_path_buf())
    };
    let full = canon(p);
    let under = |base: Option<PathBuf>, shown: &str| {
        let base = canon(&base?);
        let rest = full.strip_prefix(&base).ok()?;
        Some(if shown.is_empty() {
            rest.display().to_string()
        } else {
            format!("{shown}/{}", rest.display())
        })
    };
    under(std::env::current_dir().ok(), "")
        .or_else(|| under(Some(std::env::temp_dir()), "$TMPDIR"))
        .or_else(|| under(std::env::var_os("HOME").map(PathBuf::from), "~"))
        .unwrap_or_else(|| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            format!(".../{}", name.unwrap_or_default())
        })
}

fn shown<S: serde::Serializer>(p: &Path, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&shown_path(p))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Appends one JSON object per line to a file.
///
/// The parent directory is created; the file is opened in append mode and
/// never truncated. Each line is written with one `write_all` under a lock
/// and flushed before the lock is released, so lines from several threads
/// sharing one handle never interleave and a crash loses at most the line
/// being written.
///
/// As a [`Recorder`] it writes each [`ActionRecord`] as an [`ActionLine`]
/// with an empty context. [`TaggedRecorder`] adds a context.
#[derive(Debug)]
pub struct JsonlRecorder {
    path: PathBuf,
    file: Mutex<File>,
    written: AtomicU64,
    errors: AtomicU64,
    kept: Option<Mutex<Vec<BenchLine>>>,
}

impl JsonlRecorder {
    /// Opens `path` for appending, creating it and its parent directory.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(JsonlRecorder {
            path,
            file: Mutex::new(file),
            written: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            kept: None,
        })
    }

    /// Like [`JsonlRecorder::open`], and also keeps a copy of every line
    /// written through this handle, so a command can summarize its own run
    /// without re-reading lines an earlier run appended to the same file.
    pub fn open_keeping(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut r = Self::open(path)?;
        r.kept = Some(Mutex::new(Vec::new()));
        Ok(r)
    }

    /// The lines written through this handle, when it keeps them, as a
    /// [`LoadedLog`]. Empty otherwise.
    pub fn kept(&self) -> LoadedLog {
        LoadedLog {
            lines: self
                .kept
                .as_ref()
                .map(|k| lock(k).clone())
                .unwrap_or_default(),
            corrupt: Vec::new(),
        }
    }

    /// The file this recorder appends to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lines written so far through this handle.
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::SeqCst)
    }

    /// Lines that could not be written (serialization or I/O failure).
    /// [`Recorder::record`] cannot return an error, so failures are counted.
    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::SeqCst)
    }

    /// Appends one line and flushes it.
    pub fn write_line(&self, line: &BenchLine) -> io::Result<()> {
        let mut text = serde_json::to_string(line).map_err(io::Error::other)?;
        text.push('\n');
        let mut file = lock(&self.file);
        let result = file.write_all(text.as_bytes()).and_then(|()| file.flush());
        drop(file);
        match &result {
            Ok(()) => {
                self.written.fetch_add(1, Ordering::SeqCst);
                if let Some(k) = &self.kept {
                    lock(k).push(line.clone());
                }
            }
            Err(_) => {
                self.errors.fetch_add(1, Ordering::SeqCst);
            }
        }
        result
    }

    /// Appends a line, counting a failure instead of returning it.
    pub fn write_or_count(&self, line: &BenchLine) {
        // The error is counted inside write_line.
        let _ = self.write_line(line);
    }
}

impl Recorder for JsonlRecorder {
    fn record(&self, record: &ActionRecord) {
        self.write_or_count(&BenchLine::Action(Box::new(ActionLine {
            ctx: LineContext::default(),
            irreversible: None,
            injected: false,
            record: record.clone(),
        })));
    }

    fn record_request(&self, record: &RequestRecord) {
        self.write_or_count(&BenchLine::Request(RequestLine {
            ctx: LineContext::default(),
            source: RequestSource::Executor,
            time_to_done_us: None,
            time_to_first_action_us: None,
            record: record.clone(),
        }));
    }
}

/// A [`Recorder`] that adds a context and the per-step labels of a task to
/// every record, and writes through a shared [`JsonlRecorder`].
///
/// One is built per run; any number can share one file.
#[derive(Debug, Clone)]
pub struct TaggedRecorder {
    out: Arc<JsonlRecorder>,
    ctx: LineContext,
    labels: Vec<bool>,
    injected_step: Option<usize>,
    /// Set by [`TaggedRecorder::holding`]: records wait here until
    /// [`TaggedRecorder::release`] says which route ran.
    held: Option<Arc<Mutex<Vec<Held>>>>,
    /// Set by [`TaggedRecorder::actions_only`].
    drop_requests: bool,
}

#[derive(Debug, Clone)]
enum Held {
    Action(Box<ActionRecord>),
    Request(RequestRecord),
}

impl TaggedRecorder {
    /// A recorder writing to `out` with this context and no labels.
    pub fn new(out: Arc<JsonlRecorder>, ctx: LineContext) -> Self {
        TaggedRecorder {
            out,
            ctx,
            labels: Vec::new(),
            injected_step: None,
            held: None,
            drop_requests: false,
        }
    }

    /// A recorder that keeps every record until [`TaggedRecorder::release`]
    /// is called. For a routine with several routes: the labels of the
    /// route that ran are only known once the run returns. Clones share
    /// what is held.
    pub fn holding(out: Arc<JsonlRecorder>, ctx: LineContext) -> Self {
        TaggedRecorder {
            held: Some(Arc::default()),
            ..Self::new(out, ctx)
        }
    }

    /// Drops the executor's request records: for a harness that times the
    /// request itself and runs it as several executor runs (H13), whose
    /// per-run records would be counted as requests.
    pub fn actions_only(mut self) -> Self {
        self.drop_requests = true;
        self
    }

    /// Writes what is held with `labels`, the labels of the route that ran.
    /// With `route_key`, request records get that route key: for a run of
    /// one route cut out of a routine, whose own key would be counted in
    /// the one-route routine.
    pub fn release(&self, labels: &[bool], route_key: Option<&str>) {
        let Some(held) = &self.held else {
            return;
        };
        let records = std::mem::take(&mut *lock(held));
        let writer = TaggedRecorder {
            labels: labels.to_vec(),
            held: None,
            ..self.clone()
        };
        for r in records {
            match r {
                Held::Action(a) => writer.record(&a),
                Held::Request(mut q) => {
                    if let Some(key) = route_key {
                        q.route = Some(key.to_owned());
                    }
                    writer.record_request(&q);
                }
            }
        }
    }

    /// Sets the `irreversible` label of each step, by step index.
    pub fn with_labels(mut self, labels: Vec<bool>) -> Self {
        self.labels = labels;
        self
    }

    /// Marks the step at this index as the one failure injection touched.
    pub fn with_injected_step(mut self, index: usize) -> Self {
        self.injected_step = Some(index);
        self
    }

    /// The context added to each record.
    pub fn context(&self) -> &LineContext {
        &self.ctx
    }
}

impl Recorder for TaggedRecorder {
    fn record(&self, record: &ActionRecord) {
        if let Some(held) = &self.held {
            let mut held = lock(held);
            held.push(Held::Action(Box::new(record.clone())));
            return;
        }
        self.out
            .write_or_count(&BenchLine::Action(Box::new(ActionLine {
                ctx: self.ctx.clone(),
                irreversible: self.labels.get(record.step_index).copied(),
                injected: self.injected_step == Some(record.step_index),
                record: record.clone(),
            })));
    }

    fn record_request(&self, record: &RequestRecord) {
        if self.drop_requests {
            return;
        }
        if let Some(held) = &self.held {
            let mut held = lock(held);
            held.push(Held::Request(record.clone()));
            return;
        }
        self.out.write_or_count(&BenchLine::Request(RequestLine {
            ctx: self.ctx.clone(),
            source: RequestSource::Executor,
            time_to_done_us: None,
            time_to_first_action_us: None,
            record: record.clone(),
        }));
    }
}

/// A line that could not be read. Only its place is kept, never its
/// content: a corrupt line may hold anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CorruptLine {
    /// The file.
    #[serde(serialize_with = "shown")]
    pub path: PathBuf,
    /// Line number, from one.
    pub line: usize,
}

/// Lines read from one or more logs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedLog {
    /// The lines that parsed, in file order, files in the order given.
    pub lines: Vec<BenchLine>,
    /// Lines that did not parse, skipped.
    pub corrupt: Vec<CorruptLine>,
}

impl LoadedLog {
    /// Every action line.
    pub fn actions(&self) -> impl Iterator<Item = &ActionLine> {
        self.lines.iter().filter_map(|l| match l {
            BenchLine::Action(a) => Some(a.as_ref()),
            _ => None,
        })
    }

    /// Every run line.
    pub fn runs(&self) -> impl Iterator<Item = &RunLine> {
        self.lines.iter().filter_map(|l| match l {
            BenchLine::Run(r) => Some(r),
            _ => None,
        })
    }

    /// Every request line.
    pub fn requests(&self) -> impl Iterator<Item = &RequestLine> {
        self.lines.iter().filter_map(|l| match l {
            BenchLine::Request(r) => Some(r),
            _ => None,
        })
    }

    /// A one-line note on skipped lines, without their content, or `None`
    /// when every line parsed.
    pub fn corrupt_note(&self) -> Option<String> {
        if self.corrupt.is_empty() {
            return None;
        }
        let places: Vec<String> = self
            .corrupt
            .iter()
            .take(10)
            .map(|c| format!("{}:{}", shown_path(&c.path), c.line))
            .collect();
        let more = if self.corrupt.len() > 10 { ", ..." } else { "" };
        Some(format!(
            "skipped {} corrupt line(s) (content not shown): {}{more}",
            self.corrupt.len(),
            places.join(", ")
        ))
    }
}

/// Reads lines from a reader. Blank lines are ignored; a line that is not
/// a valid [`BenchLine`] (bad JSON, bad shape, invalid UTF-8) is counted in
/// `corrupt` and skipped.
pub fn read_lines(reader: impl BufRead, path: &Path, into: &mut LoadedLog) -> io::Result<()> {
    let mut reader = reader;
    let mut buf = Vec::new();
    let mut number = 0;
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        number += 1;
        let parsed = std::str::from_utf8(&buf)
            .ok()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(serde_json::from_str::<BenchLine>);
        match parsed {
            None if buf.iter().all(u8::is_ascii_whitespace) => {}
            Some(Ok(line)) => into.lines.push(line),
            _ => into.corrupt.push(CorruptLine {
                path: path.to_path_buf(),
                line: number,
            }),
        }
    }
}

/// Reads one or more log files.
pub fn read_logs<P: AsRef<Path>>(paths: &[P]) -> io::Result<LoadedLog> {
    let mut log = LoadedLog::default();
    for p in paths {
        let p = p.as_ref();
        let file = File::open(p)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", shown_path(p))))?;
        read_lines(BufReader::new(file), p, &mut log)?;
    }
    Ok(log)
}
