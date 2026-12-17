//! `compare report`: one or two results files as a Markdown table.

use super::run::{CompareResults, FailureKind, StopReason};
use super::tasks::Category;
use crate::stats::{nearest_rank, LOW_SAMPLE_MARK};
use std::collections::BTreeMap;

/// Fewest samples for a p90 printed without a mark (below 10 samples the
/// nearest-rank p90 is the maximum).
pub const MIN_SAMPLES_P90: usize = 10;

/// The figures of one set of runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    /// Runs.
    pub runs: usize,
    /// Runs whose check held.
    pub successes: usize,
    /// Nearest-rank median of the successful runs' times, milliseconds.
    pub median_ms: Option<u64>,
    /// Nearest-rank 90th percentile of the same, milliseconds.
    pub p90_ms: Option<u64>,
    /// Sum of the known agent costs.
    pub cost_known_usd: f64,
    /// Runs whose agent cost is unknown.
    pub cost_unknown_runs: usize,
    /// Setup and cleanup spend.
    pub overhead_usd: f64,
    /// Failures by kind.
    pub failures: BTreeMap<FailureKind, usize>,
}

impl Figures {
    /// The figures of these runs.
    pub fn of<'a>(runs: impl IntoIterator<Item = &'a super::run::RunRecord>) -> Figures {
        let mut f = Figures {
            runs: 0,
            successes: 0,
            median_ms: None,
            p90_ms: None,
            cost_known_usd: 0.0,
            cost_unknown_runs: 0,
            overhead_usd: 0.0,
            failures: BTreeMap::new(),
        };
        let mut ms: Vec<u64> = Vec::new();
        for r in runs {
            f.runs += 1;
            if r.success {
                f.successes += 1;
                if let Some(s) = r.seconds {
                    ms.push((s * 1000.0).round().max(0.0) as u64);
                }
            }
            match r.cost_usd {
                Some(c) => f.cost_known_usd += c,
                None => f.cost_unknown_runs += 1,
            }
            f.overhead_usd += r.overhead_usd;
            if let Some(k) = r.failure {
                *f.failures.entry(k).or_default() += 1;
            }
        }
        ms.sort_unstable();
        f.median_ms = nearest_rank(&ms, 50.0);
        f.p90_ms = nearest_rank(&ms, 90.0);
        f
    }

    /// Successful runs with a time.
    fn timed(&self) -> usize {
        self.successes
    }

    /// "k of n (x%)".
    pub fn rate(&self) -> String {
        if self.runs == 0 {
            return "no run".into();
        }
        format!(
            "{} of {} ({:.1}%)",
            self.successes,
            self.runs,
            100.0 * self.successes as f64 / self.runs as f64
        )
    }

    /// The median in seconds, marked when it rests on too few samples.
    pub fn median(&self) -> String {
        secs(self.median_ms, self.timed() < crate::stats::MIN_SAMPLES_P50)
    }

    /// The p90 in seconds, marked when it rests on too few samples.
    pub fn p90(&self) -> String {
        secs(self.p90_ms, self.timed() < MIN_SAMPLES_P90)
    }

    /// The agent's cost, with the unknown runs said.
    pub fn cost(&self) -> String {
        match (self.cost_unknown_runs, self.runs) {
            (_, 0) => "-".into(),
            (u, n) if u == n => "unknown".into(),
            (0, _) => format!("${:.4}", self.cost_known_usd),
            (u, _) => format!("${:.4} + {u} run(s) unknown", self.cost_known_usd),
        }
    }

    /// The agent's mean cost per run, over runs with a known cost.
    pub fn cost_per_run(&self) -> String {
        let known = self.runs - self.cost_unknown_runs;
        if known == 0 {
            "unknown".into()
        } else {
            format!("${:.4}", self.cost_known_usd / known as f64)
        }
    }

    /// Failures, by kind.
    pub fn failure_list(&self) -> String {
        if self.failures.is_empty() {
            return "none".into();
        }
        self.failures
            .iter()
            .map(|(k, n)| format!("{} {n}", k.name()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn secs(ms: Option<u64>, low: bool) -> String {
    match ms {
        None => "-".into(),
        Some(ms) => format!(
            "{}.{:03}{}",
            ms / 1000,
            ms % 1000,
            if low { LOW_SAMPLE_MARK } else { "" }
        ),
    }
}

fn column_name(r: &CompareResults) -> String {
    match &r.label {
        Some(l) => format!("{} ({l})", r.agent.name()),
        None => r.agent.name().to_owned(),
    }
}

fn machine(r: &CompareResults) -> String {
    let m = &r.machine;
    format!(
        "{} {}, {}, {} threads, {} build{}",
        m.os,
        m.os_version.as_deref().unwrap_or("?"),
        m.arch,
        m.parallelism.map_or("?".into(), |n| n.to_string()),
        m.build,
        m.label
            .as_deref()
            .map(|l| format!(", {l}"))
            .unwrap_or_default()
    )
}

fn load(r: &CompareResults) -> String {
    let one =
        |l: Option<crate::provenance::Load>| l.map_or("?".into(), |l| format!("{:.2}", l.one));
    format!(
        "start {}, end {}: {}",
        one(r.load.start),
        one(r.load.end),
        r.load.reason
    )
}

fn stopped(r: &CompareResults) -> String {
    match r.stopped {
        None => "no".into(),
        Some(StopReason::Budget) => "yes: budget reached".into(),
        Some(StopReason::CleanupFailed) => "yes: a cleanup step failed".into(),
        Some(StopReason::SpendUnreadable) => "yes: the spend ledger could not be read".into(),
    }
}

/// The report of one or two results files, given with the names to show.
pub fn report(files: &[(String, CompareResults)]) -> Result<String, String> {
    if files.is_empty() || files.len() > 2 {
        return Err("report takes one or two results files".into());
    }
    let mut s = String::new();
    let names: Vec<String> = files.iter().map(|(_, r)| column_name(r)).collect();
    s.push_str(&format!("## Comparison: {}\n\n", names.join(" against ")));
    for (path, r) in files {
        s.push_str(&format!(
            "- `{}`: {} run(s) of {} task(s) x {} repeat(s) from `{}`; agent command `{}`; check command `{}`; timeout {} s, check every {} ms.\n",
            path,
            r.runs.len(),
            r.tasks_per_repeat,
            r.repeats,
            r.tasks_file,
            r.agent_command,
            r.check_command,
            r.timeout_s,
            r.poll_ms
        ));
    }
    s.push('\n');
    let mut warnings = Vec::new();
    if files.iter().any(|(_, r)| !r.load.latency_quotable) {
        warnings.push(
            "**Times are not quotable**: the machine was busy or its load could not be read \
             during at least one run (load row). Success rates and costs do not depend on load."
                .to_owned(),
        );
    }
    if let [(_, a), (_, b)] = files {
        if a.machine != b.machine {
            warnings.push("The two files come from different machines or builds.".into());
        }
        if a.tasks_file != b.tasks_file || a.tasks_per_repeat != b.tasks_per_repeat {
            warnings.push("The two files ran different task lists.".into());
        }
        if a.timeout_s != b.timeout_s || a.poll_ms != b.poll_ms {
            warnings.push("The two files used different timeouts or check intervals.".into());
        }
    }
    for w in &warnings {
        s.push_str(w);
        s.push_str("\n\n");
    }

    let figs: Vec<Figures> = files.iter().map(|(_, r)| Figures::of(&r.runs)).collect();
    let header = |s: &mut String, first: &str| {
        s.push_str(&format!("| {first} |"));
        for n in &names {
            s.push_str(&format!(" {n} |"));
        }
        s.push_str("\n|---|");
        for _ in &names {
            s.push_str("---:|");
        }
        s.push('\n');
    };
    header(&mut s, "");
    let row = |s: &mut String, label: &str, cells: Vec<String>| {
        s.push_str(&format!("| {label} |"));
        for c in cells {
            s.push_str(&format!(" {c} |"));
        }
        s.push('\n');
    };
    row(&mut s, "success", figs.iter().map(Figures::rate).collect());
    row(
        &mut s,
        "median seconds (successful runs)",
        figs.iter().map(Figures::median).collect(),
    );
    row(
        &mut s,
        "p90 seconds (successful runs)",
        figs.iter().map(Figures::p90).collect(),
    );
    row(
        &mut s,
        "agent cost, total (estimate)",
        figs.iter().map(Figures::cost).collect(),
    );
    row(
        &mut s,
        "agent cost per run (estimate)",
        figs.iter().map(Figures::cost_per_run).collect(),
    );
    row(
        &mut s,
        "Reflex spend in setup and cleanup",
        figs.iter()
            .map(|f| format!("${:.4}", f.overhead_usd))
            .collect(),
    );
    row(
        &mut s,
        "failures",
        figs.iter().map(Figures::failure_list).collect(),
    );
    row(
        &mut s,
        "stopped early",
        files.iter().map(|(_, r)| stopped(r)).collect(),
    );
    row(
        &mut s,
        "machine",
        files.iter().map(|(_, r)| machine(r)).collect(),
    );
    row(
        &mut s,
        "load average, 1 min",
        files.iter().map(|(_, r)| load(r)).collect(),
    );

    s.push_str("\n### By category\n\n");
    header(&mut s, "category");
    for c in Category::ALL {
        let cells = files
            .iter()
            .map(|(_, r)| {
                let f = Figures::of(r.runs.iter().filter(|x| x.category == c));
                format!("{}, median {} s", f.rate(), f.median())
            })
            .collect();
        row(&mut s, c.name(), cells);
    }

    s.push_str("\n### By task\n\n");
    header(&mut s, "task");
    let mut ids: Vec<&str> = Vec::new();
    for (_, r) in files {
        for x in &r.runs {
            if !ids.contains(&x.task.as_str()) {
                ids.push(&x.task);
            }
        }
    }
    for id in ids {
        let cells = files
            .iter()
            .map(|(_, r)| {
                let f = Figures::of(r.runs.iter().filter(|x| x.task == id));
                if f.runs == 0 {
                    "not run".to_owned()
                } else {
                    format!("{}/{}, median {} s", f.successes, f.runs, f.median())
                }
            })
            .collect();
        row(&mut s, &format!("`{id}`"), cells);
    }

    s.push_str(&format!(
        "\nSeconds run from the agent's process start to the check command first answering \
         \"holds\"; they include the agent's own start-up and the check command's run time, the \
         same for both agents. Percentiles: nearest-rank, over successful runs only; \
         {LOW_SAMPLE_MARK} = fewer than {} samples for the median or {MIN_SAMPLES_P90} for p90. \
         Costs are estimates: Reflex's from its spend ledger, the external agent's from the \
         human's per-task figure, or unknown.\n",
        crate::stats::MIN_SAMPLES_P50
    ));
    let left: usize = files.iter().map(|(_, r)| r.left_for_human.len()).sum();
    if left > 0 {
        s.push_str(&format!(
            "\n{left} item(s) were left for the human to tidy (listed in the results files, `left_for_human`).\n"
        ));
    }
    Ok(s)
}
