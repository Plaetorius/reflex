//! The results files: one JSON file for machines and one Markdown file for
//! the docs, with the commit, the machine and the settings, and the
//! comparison of two JSON files.
//!
//! Every number is a [`Metric`] with a [`Basis`]: `measured` on this
//! machine, `synthetic` when part of it comes from a scripted provider, or
//! `simulated` when a cost model stands in for an app. The checks that
//! need real apps, the user's recordings or Freefall are listed as
//! [`Pending`] with what they need, never with a number.

use crate::provenance::{Commit, LoadRecord, Machine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// Version of the results format. A reader refuses newer versions.
/// Version 2 added [`Results::load`]; a version 1 file reads with an
/// unknown load, so its latencies are not quotable.
pub const SCHEMA: u32 = 2;

/// The unit of a metric's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// Percent, 0 to 100.
    Percent,
    /// A count.
    Count,
    /// Milliseconds.
    Ms,
    /// Microseconds.
    Us,
    /// A mean per task run.
    PerRequest,
}

impl Unit {
    fn format(self, v: f64) -> String {
        match self {
            Unit::Count => format!("{v:.0}"),
            Unit::Percent => format!("{v:.1}%"),
            Unit::Ms => format!("{v:.3} ms"),
            Unit::Us => format!("{v:.1} us"),
            Unit::PerRequest => format!("{v:.3}"),
        }
    }
}

/// Which direction is an improvement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Better {
    /// Smaller is better (latency, wrong matches).
    Lower,
    /// Larger is better (hit rate, success).
    Higher,
    /// Neither: a size or a count of inputs.
    Neither,
}

/// Where a number comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Measured on this machine by this command.
    Measured,
    /// Measured, but part of it is supplied by a scripted provider (tier 3
    /// network and model time): not a real provider's number.
    Synthetic,
    /// From a stated cost model, not from an app.
    Simulated,
}

/// One number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    /// Stable key, unique in its section, used by `compare`.
    pub id: String,
    /// What it is, in words.
    pub label: String,
    /// The value; `None` when there was nothing to measure.
    pub value: Option<f64>,
    /// Its unit.
    pub unit: Unit,
    /// Which way is better.
    pub better: Better,
    /// Samples or denominator behind the value.
    pub n: Option<usize>,
    /// `k/n` for a rate, when useful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Where the number comes from.
    pub basis: Basis,
}

impl Metric {
    /// A measured metric.
    pub fn new(id: &str, label: &str, value: Option<f64>, unit: Unit, better: Better) -> Metric {
        Metric {
            id: id.into(),
            label: label.into(),
            value,
            unit,
            better,
            n: None,
            detail: None,
            basis: Basis::Measured,
        }
    }

    /// A count.
    pub fn count(id: &str, label: &str, v: usize, better: Better) -> Metric {
        Metric::new(id, label, Some(v as f64), Unit::Count, better)
    }

    /// A rate `k` of `of`, in percent; `None` when `of` is zero.
    pub fn rate(id: &str, label: &str, k: usize, of: usize, better: Better) -> Metric {
        let v = (of > 0).then(|| 100.0 * k as f64 / of as f64);
        Metric {
            n: Some(of),
            detail: Some(format!("{k}/{of}")),
            ..Metric::new(id, label, v, Unit::Percent, better)
        }
    }

    /// Sets the sample count.
    pub fn with_n(mut self, n: usize) -> Metric {
        self.n = Some(n);
        self
    }

    /// Sets the basis.
    pub fn basis(mut self, b: Basis) -> Metric {
        self.basis = b;
        self
    }

    /// True for a time: its value depends on how busy the machine was.
    pub fn is_latency(&self) -> bool {
        matches!(self.unit, Unit::Ms | Unit::Us)
    }

    /// The value with its unit, or `n/a`.
    pub fn shown(&self) -> String {
        match self.value {
            Some(v) => self.unit.format(v),
            None => "n/a".into(),
        }
    }
}

/// One group of numbers from one corpus and one configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Stable key, used by `compare`.
    pub id: String,
    /// Heading.
    pub title: String,
    /// The corpus or task file, by its path in the repository.
    pub corpus: String,
    /// How it was run, in one sentence.
    pub setup: String,
    /// The hypothesis or target it informs, when any, for example `H2`.
    #[serde(default)]
    pub informs: Vec<String>,
    /// The numbers.
    pub metrics: Vec<Metric>,
    /// What the numbers do not say.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// A benchmark that is specified but not built, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// The subcommand that will run it.
    pub id: String,
    /// What it will measure.
    pub measures: String,
    /// The hypotheses or milestones it serves.
    pub informs: Vec<String>,
    /// What it needs that this run does not have.
    pub needs: String,
    /// What already exists to build it on.
    pub builds_on: String,
}

/// The settings of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// The command line, without the program's path and without `--out`.
    pub command: String,
    /// Runs per fixture task, per tier and backend.
    pub runs: u32,
    /// The fixture model's response delay, in milliseconds.
    pub response_delay_ms: u64,
    /// Faulted runs per fault, at most (one per checked tier 1 step).
    pub failures: usize,
    /// Other settings by name.
    #[serde(default)]
    pub other: BTreeMap<String, String>,
}

/// A whole results file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Results {
    /// [`SCHEMA`].
    pub schema: u32,
    /// When the run started, Unix milliseconds.
    pub started_unix_ms: u64,
    /// Wall time of the run, in milliseconds.
    pub wall_ms: u64,
    /// The commit.
    pub commit: Commit,
    /// The machine.
    pub machine: Machine,
    /// The load average at the start and the end, and whether latencies
    /// may be quoted.
    #[serde(default)]
    pub load: LoadRecord,
    /// The settings.
    pub settings: Settings,
    /// The numbers.
    pub sections: Vec<Section>,
    /// What is specified but not built.
    pub pending: Vec<Pending>,
    /// Errors met during the run (a section that could not run).
    #[serde(default)]
    pub errors: Vec<String>,
}

/// File names written into the output directory.
pub const JSON_FILE: &str = "results.json";
/// The Markdown file.
pub const MARKDOWN_FILE: &str = "results.md";

impl Results {
    /// Reads a results file.
    pub fn load(path: &Path) -> Result<Results, String> {
        let shown = crate::log::shown_path(path);
        let text = std::fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
        let r: Results = serde_json::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
        if r.schema == 0 || r.schema > SCHEMA {
            return Err(format!(
                "{shown}: results schema {} (this build reads {SCHEMA})",
                r.schema
            ));
        }
        Ok(r)
    }

    /// Writes `results.json` and `results.md` into `dir`, creating it.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        let shown = crate::log::shown_path(dir);
        std::fs::create_dir_all(dir).map_err(|e| format!("{shown}: {e}"))?;
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(JSON_FILE), json + "\n").map_err(|e| format!("{shown}: {e}"))?;
        std::fs::write(dir.join(MARKDOWN_FILE), self.to_markdown())
            .map_err(|e| format!("{shown}: {e}"))?;
        Ok(())
    }

    /// A metric by section and metric id.
    pub fn metric(&self, section: &str, id: &str) -> Option<&Metric> {
        self.sections
            .iter()
            .find(|s| s.id == section)?
            .metrics
            .iter()
            .find(|m| m.id == id)
    }

    /// The results as Markdown, for the docs.
    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "# Reflex benchmark results\n");
        let _ = writeln!(
            s,
            "Produced by `{}`. Every number below is measured by that command on the machine \
             listed, unless its basis says `synthetic` or `simulated`. Nothing here was \
             measured on a real app, on the user's voice, or against Freefall: those are \
             listed under \"Not measured\".\n",
            self.settings.command
        );
        let _ = writeln!(s, "| | |\n|---|---|");
        let _ = writeln!(s, "| commit | {} |", commit_text(&self.commit));
        let _ = writeln!(s, "| machine | {} |", machine_text(&self.machine));
        let _ = writeln!(s, "| build | {} |", self.machine.build);
        let _ = writeln!(s, "| wall time | {:.1} s |", self.wall_ms as f64 / 1000.0);
        let _ = writeln!(
            s,
            "| fixture runs per task | {} |\n| fixture response delay | {} ms |\n| faulted runs per fault, at most | {} |",
            self.settings.runs, self.settings.response_delay_ms, self.settings.failures
        );
        for (k, v) in &self.settings.other {
            let _ = writeln!(s, "| {k} | {v} |");
        }
        let _ = writeln!(
            s,
            "| load average (1, 5, 15 min) | start {}, end {} |",
            load_text(self.load.start),
            load_text(self.load.end)
        );
        s.push('\n');
        if self.load.latency_quotable {
            let _ = writeln!(s, "Latencies are quotable: {}.\n", self.load.reason);
        } else {
            let _ = writeln!(
                s,
                "**Latencies are not quotable** ({}): every time below is marked. Counts and \
                 rates do not depend on load. Re-run on an idle machine, or with \
                 `--require-idle`, before quoting a time.\n",
                self.load.reason
            );
        }
        for e in &self.errors {
            let _ = writeln!(s, "**Error:** {e}\n");
        }
        for sec in &self.sections {
            let _ = writeln!(s, "## {}\n", sec.title);
            let _ = writeln!(s, "Corpus: `{}`. {}", sec.corpus, sec.setup);
            if !sec.informs.is_empty() {
                let _ = writeln!(s, "Informs: {}.", sec.informs.join(", "));
            }
            let _ = writeln!(s, "\n| metric | value | n | basis |\n|---|---:|---:|---|");
            for m in &sec.metrics {
                let shown = match &m.detail {
                    Some(d) => format!("{} ({d})", m.shown()),
                    None => m.shown(),
                };
                let shown = if m.is_latency() && !self.load.latency_quotable {
                    format!("{shown} **not quotable**")
                } else {
                    shown
                };
                let _ = writeln!(
                    s,
                    "| {} | {} | {} | {} |",
                    m.label,
                    shown,
                    m.n.map_or("-".into(), |n| n.to_string()),
                    basis_word(m.basis)
                );
            }
            if !sec.notes.is_empty() {
                s.push('\n');
                for n in &sec.notes {
                    let _ = writeln!(s, "- {n}");
                }
            }
            s.push('\n');
        }
        let _ = writeln!(s, "## Not measured\n");
        let _ = writeln!(
            s,
            "Specified, not built. Each subcommand exists and exits with status 3, saying what it needs.\n"
        );
        let _ = writeln!(
            s,
            "| subcommand | measures | informs | needs | builds on |\n|---|---|---|---|---|"
        );
        for p in &self.pending {
            let _ = writeln!(
                s,
                "| `{}` | {} | {} | {} | {} |",
                p.id,
                p.measures,
                p.informs.join(", "),
                p.needs,
                p.builds_on
            );
        }
        s.push('\n');
        let _ = writeln!(s, "{}", crate::stats::legend());
        s
    }
}

fn load_text(l: Option<crate::provenance::Load>) -> String {
    l.map_or("unknown".into(), |l| {
        format!("{:.2} {:.2} {:.2}", l.one, l.five, l.fifteen)
    })
}

fn basis_word(b: Basis) -> &'static str {
    match b {
        Basis::Measured => "measured",
        Basis::Synthetic => "synthetic",
        Basis::Simulated => "simulated",
    }
}

fn commit_text(c: &Commit) -> String {
    match &c.hash {
        Some(h) => format!(
            "`{}`{} (uncommitted changes not checked)",
            &h[..h.len().min(12)],
            c.branch
                .as_ref()
                .map(|b| format!(" on `{b}`"))
                .unwrap_or_default()
        ),
        None => format!("unknown: {}", c.note),
    }
}

fn machine_text(m: &Machine) -> String {
    let mut parts = Vec::new();
    if let Some(l) = &m.label {
        parts.push(l.clone());
    }
    parts.push(format!(
        "{} {}",
        m.os,
        m.os_version.as_deref().unwrap_or("(version unknown)")
    ));
    parts.push(m.arch.clone());
    if let Some(p) = m.parallelism {
        parts.push(format!("{p} threads"));
    }
    parts.join(", ")
}

/// One row of a comparison.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareRow {
    /// `section/metric`.
    pub key: String,
    /// The label.
    pub label: String,
    /// Value in the first file.
    pub a: Option<f64>,
    /// Value in the second file.
    pub b: Option<f64>,
    /// `b - a`.
    pub delta: Option<f64>,
    /// `better`, `worse`, `same`, or `-` when there is no direction or no
    /// pair of values.
    pub verdict: String,
    /// The unit.
    pub unit: Unit,
}

/// The comparison of two results files.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    /// Differences in setup that make a pair of numbers not comparable.
    pub warnings: Vec<String>,
    /// One row per metric present in either file.
    pub rows: Vec<CompareRow>,
}

/// Compares `b` against `a` metric by metric. A change is `better` or
/// `worse` by the metric's direction; nothing here says whether it is
/// larger than run-to-run noise.
pub fn compare(a: &Results, b: &Results) -> Comparison {
    let mut warnings = Vec::new();
    if a.machine != b.machine {
        warnings.push(format!(
            "different machines or builds: {} ({}) against {} ({})",
            machine_text(&a.machine),
            a.machine.build,
            machine_text(&b.machine),
            b.machine.build
        ));
    }
    if a.settings.runs != b.settings.runs
        || a.settings.response_delay_ms != b.settings.response_delay_ms
        || a.settings.failures != b.settings.failures
        || a.settings.other != b.settings.other
    {
        warnings.push("different settings: see the settings of each file".into());
    }
    for (name, r) in [("A", a), ("B", b)] {
        if !r.load.latency_quotable {
            warnings.push(format!(
                "{name}'s latencies are not quotable ({}): time changes may be load",
                r.load.reason
            ));
        }
    }
    if a.commit.hash == b.commit.hash {
        warnings.push("same commit in both files".into());
    }
    let mut keys: Vec<(String, String)> = Vec::new();
    for r in [a, b] {
        for s in &r.sections {
            for m in &s.metrics {
                let k = (s.id.clone(), m.id.clone());
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
    }
    let rows = keys
        .into_iter()
        .map(|(sec, id)| {
            let ma = a.metric(&sec, &id);
            let mb = b.metric(&sec, &id);
            let m = ma.or(mb).expect("key comes from one of the files");
            let va = ma.and_then(|m| m.value);
            let vb = mb.and_then(|m| m.value);
            let delta = va.zip(vb).map(|(x, y)| y - x);
            let verdict = match (delta, m.better) {
                (None, _) | (_, Better::Neither) => "-",
                (Some(d), _) if d.abs() < 1e-9 => "same",
                (Some(d), Better::Lower) if d < 0.0 => "better",
                (Some(d), Better::Higher) if d > 0.0 => "better",
                (Some(_), _) => "worse",
            };
            CompareRow {
                key: format!("{sec}/{id}"),
                label: m.label.clone(),
                a: va,
                b: vb,
                delta,
                verdict: verdict.into(),
                unit: m.unit,
            }
        })
        .collect();
    Comparison { warnings, rows }
}

impl Comparison {
    /// The comparison as Markdown.
    pub fn to_markdown(&self, a_name: &str, b_name: &str) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "# Benchmark comparison\n\nA = `{a_name}`, B = `{b_name}`.\n"
        );
        for w in &self.warnings {
            let _ = writeln!(s, "- Warning: {w}");
        }
        if !self.warnings.is_empty() {
            s.push('\n');
        }
        let _ = writeln!(s, "| metric | A | B | B - A | |\n|---|---:|---:|---:|---|");
        let shown = |v: Option<f64>, u: Unit| v.map_or("n/a".into(), |v| u.format(v));
        for r in &self.rows {
            let delta = match r.delta {
                // A change of a percentage is in percentage points.
                Some(d) if r.unit == Unit::Percent => format!("{d:+.1} pp"),
                Some(d) => format!("{}{}", if d >= 0.0 { "+" } else { "" }, r.unit.format(d)),
                None => "n/a".into(),
            };
            let _ = writeln!(
                s,
                "| {} (`{}`) | {} | {} | {} | {} |",
                r.label,
                r.key,
                shown(r.a, r.unit),
                shown(r.b, r.unit),
                delta,
                r.verdict
            );
        }
        let _ = writeln!(
            s,
            "\n\"better\" and \"worse\" follow each metric's direction only. Nothing here \
             tests whether a change is larger than run-to-run noise."
        );
        s
    }
}
