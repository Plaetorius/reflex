//! `compare report`: one or two results files as a Markdown table.

use super::run::{AgentKind, CompareResults, FailureKind, StopReason, Tokens};
use super::tasks::{Area, Category};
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
    /// Runs that say something about the agent: all but those not sent,
    /// skipped, or whose check could not be read or told
    /// ([`FailureKind::says_nothing_about_the_agent`]).
    pub judged: usize,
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
            judged: 0,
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
            if !r
                .failure
                .is_some_and(FailureKind::says_nothing_about_the_agent)
            {
                f.judged += 1;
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

    /// "k of n (x%)" over judged runs only.
    pub fn judged_rate(&self) -> String {
        if self.judged == 0 {
            return "no judged run".into();
        }
        format!(
            "{} of {} ({:.1}%)",
            self.successes,
            self.judged,
            100.0 * self.successes as f64 / self.judged as f64
        )
    }

    /// The runs that say nothing about the agent, by kind.
    pub fn not_judged(&self) -> String {
        let v: Vec<String> = self
            .failures
            .iter()
            .filter(|(k, _)| k.says_nothing_about_the_agent())
            .map(|(k, n)| format!("{} {n}", k.name()))
            .collect();
        if v.is_empty() {
            "none".into()
        } else {
            v.join(", ")
        }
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
        Some(StopReason::CleanupFailed) => {
            "yes: a cleanup step failed (older runner; now recorded per task)".into()
        }
        Some(StopReason::SpendUnreadable) => "yes: the spend ledger could not be read".into(),
    }
}

/// One area's success rate in one file over judged runs, `None` when it
/// had no judged run.
fn area_rate(r: &CompareResults, a: Option<Area>) -> Option<(f64, Figures)> {
    let f = Figures::of(r.runs.iter().filter(|x| {
        x.area == a
            && !x
                .failure
                .is_some_and(FailureKind::says_nothing_about_the_agent)
    }));
    (f.runs > 0).then(|| (f.successes as f64 / f.runs as f64, f))
}

/// The per-area table. With two files it is sorted by the gap: the other
/// agent's success rate minus Reflex's (or the second file's minus the
/// first's when neither or both are Reflex), biggest lead of the other
/// agent first. With one file, weakest area first.
pub fn area_table(files: &[(String, CompareResults)]) -> String {
    let mut areas: Vec<Option<Area>> = files
        .iter()
        .flat_map(|(_, r)| r.runs.iter().map(|x| x.area))
        .collect();
    areas.sort_unstable();
    areas.dedup();
    if areas.iter().all(Option::is_none) {
        return String::new();
    }
    let name = |a: Option<Area>| a.map_or("unrated", Area::name);
    let mut s = String::new();
    match files {
        [(_, one)] => {
            s.push_str(
                "\n### By area (weakest first; judged runs only)\n\n| area | success | median s |\n|---|---:|---:|\n",
            );
            let mut rows: Vec<(Option<Area>, f64, Figures)> = areas
                .into_iter()
                .filter_map(|a| area_rate(one, a).map(|(r, f)| (a, r, f)))
                .collect();
            rows.sort_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)));
            for (a, _, f) in rows {
                s.push_str(&format!(
                    "| {} | {} | {} |\n",
                    name(a),
                    f.rate(),
                    f.median()
                ));
            }
        }
        [(_, x), (_, y)] => {
            // `base` is Reflex when exactly one file is Reflex's.
            let (base, other) = match (x.agent, y.agent) {
                (AgentKind::External, AgentKind::Reflex) => (y, x),
                _ => (x, y),
            };
            let label = |r: &CompareResults| {
                r.label.clone().map_or(r.agent.name().to_owned(), |l| {
                    format!("{} ({l})", r.agent.name())
                })
            };
            s.push_str(&format!(
                "\n### By area, sorted by gap ({} minus {}; biggest lead of {} first; judged runs only)\n\n| area | {} | {} | gap (points) | median s {} | median s {} |\n|---|---:|---:|---:|---:|---:|\n",
                label(other),
                label(base),
                label(other),
                label(base),
                label(other),
                label(base),
                label(other)
            ));
            let mut rows: Vec<AreaRow> = areas
                .into_iter()
                .map(|a| {
                    let b = area_rate(base, a);
                    let o = area_rate(other, a);
                    let gap = match (&b, &o) {
                        (Some((rb, _)), Some((ro, _))) => Some(100.0 * (ro - rb)),
                        _ => None,
                    };
                    let rate = |v: &Option<(f64, Figures)>| {
                        v.as_ref().map_or("not run".into(), |(_, f)| f.rate())
                    };
                    let med = |v: &Option<(f64, Figures)>| {
                        v.as_ref().map_or("-".into(), |(_, f)| f.median())
                    };
                    (a, gap, rate(&b), rate(&o), med(&b), med(&o))
                })
                .collect();
            rows.sort_by(|p, q| {
                q.1.unwrap_or(f64::NEG_INFINITY)
                    .total_cmp(&p.1.unwrap_or(f64::NEG_INFINITY))
                    .then(p.0.cmp(&q.0))
            });
            for (a, gap, rb, ro, mb, mo) in rows {
                s.push_str(&format!(
                    "| {} | {rb} | {ro} | {} | {mb} | {mo} |\n",
                    name(a),
                    gap.map_or("-".into(), |g| format!("{g:+.1}"))
                ));
            }
        }
        _ => {}
    }
    s
}

/// One row of the area table: area, gap, then the rates and medians of
/// the base and the other agent.
type AreaRow = (Option<Area>, Option<f64>, String, String, String, String);

/// The report of one or two results files, given with the names to show.
pub fn report(files: &[(String, CompareResults)]) -> Result<String, String> {
    report_with_logs(files, &[])
}

/// [`report`], with what each input's external agent logs say about its
/// model spend (one entry per file, None where there is none).
pub fn report_with_logs(
    files: &[(String, CompareResults)],
    logs: &[Option<super::logcost::LogCost>],
) -> Result<String, String> {
    report_with_extras(files, logs, &[])
}

/// The median seconds of each file's successful runs, over the tasks every
/// file passed at least once, and how many tasks that is. `None` for one
/// file or no task passed by both.
pub fn both_passed_medians(files: &[(String, CompareResults)]) -> Option<(usize, Vec<String>)> {
    if files.len() != 2 {
        return None;
    }
    let passed = |r: &CompareResults| -> std::collections::BTreeSet<String> {
        r.runs
            .iter()
            .filter(|x| x.success)
            .map(|x| x.task.clone())
            .collect()
    };
    let both: Vec<String> = passed(&files[0].1)
        .intersection(&passed(&files[1].1))
        .cloned()
        .collect();
    if both.is_empty() {
        return None;
    }
    let cells = files
        .iter()
        .map(|(_, r)| {
            let mut ms: Vec<u64> = r
                .runs
                .iter()
                .filter(|x| x.success && both.contains(&x.task))
                .filter_map(|x| x.seconds)
                .map(|x| (x * 1000.0).round() as u64)
                .collect();
            ms.sort_unstable();
            crate::stats::nearest_rank(&ms, 50.0)
                .map_or("-".into(), |m| format!("{:.3}", m as f64 / 1000.0))
        })
        .collect();
    Some((both.len(), cells))
}

/// [`report_with_logs`], with Reflex's phase timings of each input (one
/// entry per file, None where there are none).
pub fn report_with_extras(
    files: &[(String, CompareResults)],
    logs: &[Option<super::logcost::LogCost>],
    timings: &[Option<super::timing::Timing>],
) -> Result<String, String> {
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
        "success, judged runs only",
        figs.iter().map(Figures::judged_rate).collect(),
    );
    row(
        &mut s,
        "not judged (say nothing about the agent)",
        figs.iter().map(Figures::not_judged).collect(),
    );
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
    if let Some((n, cells)) = both_passed_medians(files) {
        row(
            &mut s,
            &format!("median seconds, the {n} task(s) both passed"),
            cells,
        );
    }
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
    // Token counts next to cost, for both sides: Reflex's from the spend
    // ledger lines its runs recorded, the external agent's from its logs.
    let tokens: Vec<String> = files
        .iter()
        .enumerate()
        .map(|(i, (_, r))| {
            let recorded: Vec<&Tokens> = r.runs.iter().filter_map(|x| x.tokens.as_ref()).collect();
            if !recorded.is_empty() {
                let mut t = Tokens::default();
                for x in &recorded {
                    t.add(x);
                }
                format!(
                    "from its spend ledger: {} call(s); input {} uncached, {} cache write, {} cache read; output {}",
                    t.calls, t.input, t.cache_write, t.cache_read, t.output
                )
            } else if let Some(c) = logs.get(i).and_then(Option::as_ref) {
                format!("from its logs: {}", c.tokens_cell())
            } else if r.agent == AgentKind::Reflex {
                "not recorded in these run records (runner older than token recording)".into()
            } else {
                "not recorded (no external logs kept)".into()
            }
        })
        .collect();
    row(&mut s, "tokens", tokens);
    if logs.iter().any(Option::is_some) {
        let cell = |f: fn(&super::logcost::LogCost) -> String| -> Vec<String> {
            (0..files.len())
                .map(|i| logs.get(i).and_then(Option::as_ref).map_or("-".into(), f))
                .collect()
        };
        row(
            &mut s,
            "agent cost, total, from its logs (lower bound; listed prices)",
            cell(|c| c.total_cell()),
        );
        row(
            &mut s,
            "agent cost per run, from its logs (lower bound)",
            cell(|c| c.per_run().map_or("unknown".into(), |u| format!("${u:.4}"))),
        );
    }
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

    if timings.iter().any(Option::is_some) {
        s.push_str(
            "\n### Reflex's own timings by phase\n\nMedian ms (runs with that phase) over passed runs that ran a plan, \
             from the `timing ms` and `plan ms` lines `reflex run` prints. A phase that did not happen is left out of its median.\n\n",
        );
        header(&mut s, "phase");
        for (key, what) in super::timing::PHASES {
            s.push_str(&format!("| {what} |"));
            for i in 0..files.len() {
                let cell = timings
                    .get(i)
                    .and_then(Option::as_ref)
                    .map_or("-".into(), |t| t.cell(key));
                s.push_str(&format!(" {cell} |"));
            }
            s.push('\n');
        }
        s.push_str(&format!(
            "| passed runs with a plan |{}\n",
            (0..files.len())
                .map(|i| format!(
                    " {} |",
                    timings
                        .get(i)
                        .and_then(Option::as_ref)
                        .map_or(0, |t| t.runs)
                ))
                .collect::<String>()
        ));
    }

    s.push_str(&area_table(files));

    s.push_str("\n### By difficulty\n\n");
    header(&mut s, "difficulty");
    let mut diffs: Vec<Option<u8>> = files
        .iter()
        .flat_map(|(_, r)| r.runs.iter().map(|x| x.difficulty))
        .collect();
    diffs.sort_unstable();
    diffs.dedup();
    for d in diffs {
        let cells = files
            .iter()
            .map(|(_, r)| {
                let f = Figures::of(r.runs.iter().filter(|x| x.difficulty == d));
                format!("{}, median {} s", f.rate(), f.median())
            })
            .collect();
        row(
            &mut s,
            &d.map_or("unrated".into(), |d| d.to_string()),
            cells,
        );
    }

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
