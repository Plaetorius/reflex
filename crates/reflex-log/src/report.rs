//! The report: H1 and H2 inputs from labels, and what the app did from its
//! run records (per tier and route: success, time-to-done and
//! time-to-first-action).

use crate::corrections::{CorrectionLog, CorrectionsReport};
use crate::outcomes::OutcomeReport;
use crate::record::{tier_number, Source};
use crate::resolutions::{ResolutionLog, ResolutionsReport};
use crate::store::Log;
use crate::time;
use reflex_types::Tier;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// H1 claim: at least this share of labeled requests resolve at tier 1 or 2.
pub const H1_CLAIM_PERCENT: u64 = 60;
/// H1 kill criterion: under this share, the hypothesis is killed.
pub const H1_KILL_PERCENT: u64 = 30;
/// Below this many labeled requests the report gives no verdict.
pub const MIN_LABELED: usize = 20;
/// How many of the slowest app requests the report lists.
pub const SLOWEST: usize = 10;
/// Route key for app requests that ran no route.
pub const NO_ROUTE: &str = "(none)";

/// A count out of a total, with the percentage rounded to one decimal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Share {
    /// The count.
    pub numerator: usize,
    /// The total.
    pub denominator: usize,
    /// `numerator / denominator` in percent, one decimal; `None` if the total is 0.
    pub percent: Option<f64>,
}

impl Share {
    fn new(numerator: usize, denominator: usize) -> Self {
        let percent = (denominator > 0)
            .then(|| (numerator as f64 * 1000.0 / denominator as f64).round() / 10.0);
        Share {
            numerator,
            denominator,
            percent,
        }
    }

    fn render(&self) -> String {
        match self.percent {
            Some(p) => format!("{}/{} = {p:.1}%", self.numerator, self.denominator),
            None => format!("{}/{} = n/a", self.numerator, self.denominator),
        }
    }
}

/// The H1 verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Fewer than [`MIN_LABELED`] labeled requests.
    NotEnoughData,
    /// At or above the 60% claim.
    Supported,
    /// Below the claim but at or above the 30% kill threshold.
    NotSupported,
    /// Under the 30% kill threshold.
    Killed,
}

/// H1 numbers and verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct H1 {
    /// Labeled requests at tier 1 or 2, out of all labeled requests.
    pub tier1_or_2: Share,
    /// The verdict.
    pub verdict: Verdict,
    /// The verdict as one sentence.
    pub verdict_text: String,
    /// The claim threshold in percent.
    pub claim_percent: u64,
    /// The kill threshold in percent.
    pub kill_percent: u64,
    /// The minimum number of labeled requests for a verdict.
    pub min_labeled: usize,
}

/// Labeled requests per tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct TierCounts {
    /// Tier 1, reflex.
    pub reflex: usize,
    /// Tier 2, decide.
    pub decide: usize,
    /// Tier 3, plan.
    pub plan: usize,
}

/// Records per source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct SourceCounts {
    /// Spoken requests captured by hand.
    pub voice: usize,
    /// Typed requests captured by hand.
    pub typed: usize,
    /// Requests the app handled and logged.
    pub app: usize,
}

/// The time span the records cover, by UTC timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Dates {
    /// Earliest timestamp.
    pub first: Option<String>,
    /// Latest timestamp.
    pub last: Option<String>,
    /// Number of distinct UTC days with at least one record.
    pub distinct_days: usize,
}

/// Median and 95th percentile of a set of durations, nearest-rank method:
/// the p-th percentile is the smallest sample with at least p% of the
/// samples at or below it (so the median of an even count is the lower
/// middle sample).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct Latency {
    /// Number of samples.
    pub samples: usize,
    /// Median in milliseconds; `None` without samples.
    pub median_ms: Option<u64>,
    /// 95th percentile in milliseconds; `None` without samples.
    pub p95_ms: Option<u64>,
}

impl Latency {
    fn of(mut v: Vec<u64>) -> Self {
        v.sort_unstable();
        let rank = |p: usize| -> Option<u64> {
            if v.is_empty() {
                return None;
            }
            // ceil(p/100 * n), at least 1.
            let r = (p * v.len()).div_ceil(100).max(1);
            v.get(r - 1).copied()
        };
        Latency {
            samples: v.len(),
            median_ms: rank(50),
            p95_ms: rank(95),
        }
    }
}

/// Outcome and timing of a group of app requests.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunStats {
    /// Requests in the group.
    pub requests: usize,
    /// Requests that reached their goal, out of `requests`.
    pub success: Share,
    /// From the end of the request to the goal being observed.
    pub time_to_done: Latency,
    /// From the end of the request to the first visible action.
    pub time_to_first_action: Latency,
}

/// One of the slowest app requests.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Slow {
    /// The request id (`reflex-log relabel <id>`).
    pub id: String,
    /// The tier that handled it.
    pub tier: Tier,
    /// The route used.
    pub route: Option<String>,
    /// The app acted on.
    pub app: Option<String>,
    /// Time-to-done in milliseconds.
    pub time_to_done_ms: u64,
    /// Whether it reached its goal.
    pub ok: bool,
    /// The request text. Shown in the table on your terminal, left out of
    /// the JSON, which is more likely to be saved or shared.
    #[serde(skip)]
    pub text: String,
}

/// What the app did with the requests it handled (`kind: run` records).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Runs {
    /// All real app requests (dry runs excluded). Success is over real
    /// runs; time-to-done over real runs that succeeded.
    pub overall: RunStats,
    /// Dry runs: nothing was delivered. Not failures, not latency samples.
    pub dry_runs: usize,
    /// Real requests whose goal was never observed true.
    pub never_done: usize,
    /// Requests that fell through to tier 3, real or dry: the candidates
    /// for new hand-written routes (`reflex-log misses` lists them).
    pub fell_through_to_tier3: usize,
    /// Per tier that handled the request, keyed `reflex`, `decide`, `plan`.
    pub per_tier: BTreeMap<String, RunStats>,
    /// Per route used, keyed by route; [`NO_ROUTE`] when none ran.
    pub per_route: BTreeMap<String, RunStats>,
    /// The slowest requests by time-to-done, slowest first, at most
    /// [`SLOWEST`].
    pub slowest: Vec<Slow>,
    /// Confirmations per task and the false-confirmation rate.
    pub confirmations: Confirmations,
}

/// The safety gate's cost and misses, over real runs (dry runs excluded).
///
/// Whether a request was reversible comes from your label, so the rates
/// cover labeled requests only. The gate's target: under 5% false
/// confirmations with zero missed irreversible requests.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Confirmations {
    /// Confirmations shown, over all real runs.
    pub total: u64,
    /// Real runs.
    pub tasks: usize,
    /// `total / tasks`, two decimals; `None` without real runs.
    pub per_task: Option<f64>,
    /// Real runs that showed at least one confirmation.
    pub tasks_confirmed: Share,
    /// False-confirmation rate: real runs labeled reversible that showed a
    /// confirmation, out of real runs labeled reversible.
    pub false_confirmations: Share,
    /// Real runs labeled irreversible that delivered an action without any
    /// confirmation: each one is a miss to investigate.
    pub missed_irreversible: usize,
}

/// Everything the report states. Serializes to the `--json` output.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    /// Valid records in the file.
    pub records: usize,
    /// Records with a label.
    pub labeled: usize,
    /// Records without a label.
    pub unlabeled: usize,
    /// Lines that are not valid records.
    pub corrupt_lines: usize,
    /// Records per source.
    pub sources: SourceCounts,
    /// The H1 numbers and verdict.
    pub h1: H1,
    /// Labeled requests per tier.
    pub tiers: TierCounts,
    /// H2 input: labeled requests per routine id.
    pub routines: BTreeMap<String, usize>,
    /// H2 input: number of distinct routine ids.
    pub distinct_routines: usize,
    /// Labeled requests with no routine id.
    pub labeled_without_routine: usize,
    /// Labeled requests marked reversible, out of all labeled.
    pub reversible: Share,
    /// Time span of all records.
    pub dates: Dates,
    /// What the app did.
    pub runs: Runs,
    /// Why app requests ended as they did.
    pub outcomes: OutcomeReport,
    /// Transcript corrections (D35).
    pub corrections: CorrectionsReport,
    /// Resolved intents, slot names and retries (v2 section 12). Counts and
    /// names only, never a slot value.
    pub resolutions: ResolutionsReport,
}

/// The tier's name as written in files: `reflex`, `decide` or `plan`.
pub fn tier_name(t: Tier) -> &'static str {
    match t {
        Tier::Reflex => "reflex",
        Tier::Decide => "decide",
        Tier::Plan => "plan",
    }
}

#[derive(Default)]
struct Acc {
    requests: usize,
    ok: usize,
    done: Vec<u64>,
    first: Vec<u64>,
}

impl Acc {
    fn finish(self) -> RunStats {
        RunStats {
            requests: self.requests,
            success: Share::new(self.ok, self.requests),
            time_to_done: Latency::of(self.done),
            time_to_first_action: Latency::of(self.first),
        }
    }
}

impl Report {
    /// Computes the report from a loaded log, without a correction log.
    pub fn build(log: &Log) -> Report {
        Self::build_with(log, &CorrectionLog::default())
    }

    /// Computes the report from a loaded log and the correction log beside
    /// it.
    pub fn build_with(log: &Log, corrections: &CorrectionLog) -> Report {
        Self::build_full(log, corrections, &ResolutionLog::default())
    }

    /// Computes the report from a loaded log and the correction and
    /// resolution logs beside it.
    pub fn build_full(
        log: &Log,
        corrections: &CorrectionLog,
        resolutions: &ResolutionLog,
    ) -> Report {
        let mut records = 0;
        let mut labeled = 0;
        let mut sources = SourceCounts::default();
        let mut tiers = TierCounts::default();
        let mut routines = BTreeMap::new();
        let mut without_routine = 0;
        let mut reversible = 0;
        let mut days = BTreeSet::new();
        let mut first: Option<&str> = None;
        let mut last: Option<&str> = None;

        let mut overall = Acc::default();
        let mut per_tier: BTreeMap<String, Acc> = BTreeMap::new();
        let mut per_route: BTreeMap<String, Acc> = BTreeMap::new();
        let mut never_done = 0;
        let mut tier3 = 0;
        let mut dry_runs = 0;
        let mut slow = Vec::new();
        let (mut conf_total, mut conf_tasks) = (0u64, 0usize);
        let (mut reversible_runs, mut false_conf, mut missed) = (0, 0, 0);

        for r in log.records() {
            records += 1;
            match r.source {
                Source::Voice => sources.voice += 1,
                Source::Typed => sources.typed += 1,
                Source::App => sources.app += 1,
            }
            days.insert(time::day_of(&r.ts));
            // Compare on the seconds part: fraction lengths may differ.
            let key = |ts: &str| ts.get(..19).unwrap_or(ts).to_owned();
            if first.is_none_or(|f| key(&r.ts) < key(f)) {
                first = Some(&r.ts);
            }
            if last.is_none_or(|l| key(&r.ts) > key(l)) {
                last = Some(&r.ts);
            }

            if let Some(run) = &r.run {
                if run.tier == Tier::Plan {
                    tier3 += 1;
                }
                // A dry run delivers nothing: `ok` is false by construction.
                // It is never a failure and never a latency sample.
                dry_runs += usize::from(run.dry_run);
            }
            if let Some(run) = r.run.as_ref().filter(|run| !run.dry_run) {
                let route = run.route.clone().unwrap_or_else(|| NO_ROUTE.to_owned());
                for acc in [
                    &mut overall,
                    per_tier.entry(tier_name(run.tier).to_owned()).or_default(),
                    per_route.entry(route).or_default(),
                ] {
                    acc.requests += 1;
                    acc.ok += usize::from(run.ok);
                    // Time-to-done over real runs that succeeded only.
                    if run.ok {
                        acc.done.extend(run.time_to_done_ms());
                    }
                    acc.first.extend(run.time_to_first_action_ms());
                }
                if run.done_unix_ms.is_none() {
                    never_done += 1;
                }
                conf_total += u64::from(run.confirmations);
                conf_tasks += usize::from(run.confirmations > 0);
                match r.label.as_ref().map(|l| l.reversible) {
                    Some(true) => {
                        reversible_runs += 1;
                        false_conf += usize::from(run.confirmations > 0);
                    }
                    Some(false) => {
                        let acted = run.first_action_unix_ms.is_some() || run.steps_run > 0;
                        missed += usize::from(acted && run.confirmations == 0);
                    }
                    None => {}
                }
                if let Some(ms) = run.time_to_done_ms().filter(|_| run.ok) {
                    slow.push(Slow {
                        id: r.id.clone(),
                        tier: run.tier,
                        route: run.route.clone(),
                        app: run.app.as_ref().map(|a| a.as_str().to_owned()),
                        time_to_done_ms: ms,
                        ok: run.ok,
                        text: r.text.clone(),
                    });
                }
            }

            let Some(label) = &r.label else { continue };
            labeled += 1;
            match label.tier {
                Tier::Reflex => tiers.reflex += 1,
                Tier::Decide => tiers.decide += 1,
                Tier::Plan => tiers.plan += 1,
            }
            match &label.routine {
                Some(id) => *routines.entry(id.as_str().to_owned()).or_insert(0) += 1,
                None => without_routine += 1,
            }
            if label.reversible {
                reversible += 1;
            }
        }

        slow.sort_by(|a, b| {
            b.time_to_done_ms
                .cmp(&a.time_to_done_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        slow.truncate(SLOWEST);

        let real_runs = overall.requests;
        let fast = tiers.reflex + tiers.decide;
        let share = Share::new(fast, labeled);
        let (verdict, verdict_text) = verdict(&share);
        Report {
            records,
            labeled,
            unlabeled: records - labeled,
            corrupt_lines: log.corrupt().count(),
            sources,
            h1: H1 {
                tier1_or_2: share,
                verdict,
                verdict_text,
                claim_percent: H1_CLAIM_PERCENT,
                kill_percent: H1_KILL_PERCENT,
                min_labeled: MIN_LABELED,
            },
            tiers,
            distinct_routines: routines.len(),
            routines,
            labeled_without_routine: without_routine,
            reversible: Share::new(reversible, labeled),
            dates: Dates {
                first: first.map(str::to_owned),
                last: last.map(str::to_owned),
                distinct_days: days.len(),
            },
            runs: Runs {
                overall: overall.finish(),
                dry_runs,
                never_done,
                fell_through_to_tier3: tier3,
                per_tier: per_tier.into_iter().map(|(k, a)| (k, a.finish())).collect(),
                per_route: per_route
                    .into_iter()
                    .map(|(k, a)| (k, a.finish()))
                    .collect(),
                slowest: slow,
                confirmations: Confirmations {
                    total: conf_total,
                    tasks: real_runs,
                    per_task: (real_runs > 0)
                        .then(|| (conf_total as f64 * 100.0 / real_runs as f64).round() / 100.0),
                    tasks_confirmed: Share::new(conf_tasks, real_runs),
                    false_confirmations: Share::new(false_conf, reversible_runs),
                    missed_irreversible: missed,
                },
            },
            outcomes: OutcomeReport::build(log),
            corrections: CorrectionsReport::build(corrections, log),
            resolutions: ResolutionsReport::build(resolutions),
        }
    }

    /// The report as pretty-printed JSON.
    pub fn to_json(&self) -> String {
        // Serializing plain structs, maps and finite floats cannot fail.
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

/// Requests the app sent to tier 3, grouped by text, most frequent first:
/// the candidates for new hand-written routes. Prints request text, so it is
/// for the user's own terminal.
pub fn misses(log: &Log) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for r in log.records() {
        if r.run.as_ref().is_some_and(|run| run.tier == Tier::Plan) {
            *counts.entry(r.text.as_str()).or_insert(0) += 1;
        }
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().map(|(t, n)| (t.to_owned(), n)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

fn verdict(share: &Share) -> (Verdict, String) {
    let (n, d) = (share.numerator as u64, share.denominator as u64);
    if share.denominator < MIN_LABELED {
        return (
            Verdict::NotEnoughData,
            format!(
                "not enough data: {} labeled, at least {MIN_LABELED} needed for a verdict",
                share.denominator
            ),
        );
    }
    let p = share.percent.unwrap_or(0.0);
    // Integer comparisons, so the thresholds are exact.
    if n * 100 >= H1_CLAIM_PERCENT * d {
        (
            Verdict::Supported,
            format!("supported: {p:.1}% at tier 1 or 2 meets the {H1_CLAIM_PERCENT}% claim"),
        )
    } else if n * 100 < H1_KILL_PERCENT * d {
        (
            Verdict::Killed,
            format!(
                "killed: {p:.1}% at tier 1 or 2 is under the {H1_KILL_PERCENT}% kill threshold"
            ),
        )
    } else {
        (
            Verdict::NotSupported,
            format!(
                "not supported: {p:.1}% at tier 1 or 2 is below the {H1_CLAIM_PERCENT}% claim \
                 but not under the {H1_KILL_PERCENT}% kill threshold"
            ),
        )
    }
}

fn ms(v: Option<u64>) -> String {
    v.map_or_else(|| "-".to_owned(), |x| x.to_string())
}

fn pct(s: &Share) -> String {
    s.percent
        .map_or_else(|| "-".to_owned(), |p| format!("{p:.1}"))
}

fn stats_row(s: &mut String, name: &str, width: usize, r: &RunStats) {
    let _ = writeln!(
        s,
        "{name:<width$} {:>6} {:>6} {:>9} {:>9} {:>10} {:>10}",
        r.requests,
        pct(&r.success),
        ms(r.time_to_done.median_ms),
        ms(r.time_to_done.p95_ms),
        ms(r.time_to_first_action.median_ms),
        ms(r.time_to_first_action.p95_ms),
    );
}

fn stats_header(s: &mut String, name: &str, width: usize) {
    let _ = writeln!(
        s,
        "{name:<width$} {:>6} {:>6} {:>9} {:>9} {:>10} {:>10}",
        "reqs", "ok%", "done p50", "done p95", "first p50", "first p95"
    );
}

/// The report as a plain-text table.
pub fn render_text(r: &Report) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "Reflex request log report");
    let _ = writeln!(
        s,
        "records            {} (labeled {}, unlabeled {}, corrupt lines {})",
        r.records, r.labeled, r.unlabeled, r.corrupt_lines
    );
    let _ = writeln!(
        s,
        "sources            voice {}, typed {}, app {}",
        r.sources.voice, r.sources.typed, r.sources.app
    );
    match (&r.dates.first, &r.dates.last) {
        (Some(f), Some(l)) => {
            let _ = writeln!(
                s,
                "dates (UTC)        {f} to {l}, {} distinct day(s)",
                r.dates.distinct_days
            );
        }
        _ => {
            let _ = writeln!(s, "dates (UTC)        none, 0 distinct day(s)");
        }
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "H1  tier 1 or 2    {}", r.h1.tier1_or_2.render());
    let _ = writeln!(s, "    verdict        {}", r.h1.verdict_text);
    let _ = writeln!(
        s,
        "    thresholds     claim >= {}%, kill < {}%, verdict from {} labeled",
        r.h1.claim_percent, r.h1.kill_percent, r.h1.min_labeled
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "{:<18} {:>6}", "labeled tier", "count");
    let _ = writeln!(s, "{:<18} {:>6}", "1 reflex", r.tiers.reflex);
    let _ = writeln!(s, "{:<18} {:>6}", "2 decide", r.tiers.decide);
    let _ = writeln!(s, "{:<18} {:>6}", "3 plan", r.tiers.plan);
    let _ = writeln!(s);
    let _ = writeln!(s, "reversible         {}", r.reversible.render());
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "H2 inputs (the matcher harness in reflex-match measures H2)"
    );
    let width = r
        .routines
        .keys()
        .map(|k| k.chars().count())
        .max()
        .unwrap_or(0)
        .max(18);
    let _ = writeln!(s, "{:<width$} {:>6}", "routine", "count");
    for (routine, count) in &r.routines {
        let _ = writeln!(s, "{routine:<width$} {count:>6}");
    }
    let _ = writeln!(s, "{:<width$} {:>6}", NO_ROUTE, r.labeled_without_routine);
    let _ = writeln!(s, "distinct routines  {}", r.distinct_routines);

    render_runs(&mut s, &r.runs);
    r.outcomes.render(&mut s);
    r.corrections.render(&mut s);
    r.resolutions.render(&mut s);
    s
}

fn render_runs(s: &mut String, runs: &Runs) {
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "App runs (times in ms; time-to-done over real runs that succeeded)"
    );
    if runs.overall.requests == 0 && runs.dry_runs == 0 {
        let _ = writeln!(s, "no requests handled by the app yet");
        return;
    }
    let _ = writeln!(
        s,
        "succeeded          {}, never done {} (real runs)",
        runs.overall.success.render(),
        runs.never_done
    );
    let _ = writeln!(
        s,
        "dry runs           {} (not failures, not in the times below)",
        runs.dry_runs
    );
    let _ = writeln!(
        s,
        "fell to tier 3     {} (candidates for new routes: `reflex-log misses`)",
        runs.fell_through_to_tier3
    );
    let c = &runs.confirmations;
    let _ = writeln!(
        s,
        "confirmations      {} in {} real runs, {} per task; runs that asked {}",
        c.total,
        c.tasks,
        c.per_task.map_or("n/a".to_owned(), |p| format!("{p:.2}")),
        c.tasks_confirmed.render()
    );
    let _ = writeln!(
        s,
        "false confirmations {} (labeled reversible; target under 5%), missed irreversible {}",
        c.false_confirmations.render(),
        c.missed_irreversible
    );
    let _ = writeln!(s);
    let width = runs
        .per_route
        .keys()
        .map(|k| k.chars().count())
        .max()
        .unwrap_or(0)
        .max(18);
    stats_header(s, "by tier", width);
    for t in [Tier::Reflex, Tier::Decide, Tier::Plan] {
        if let Some(st) = runs.per_tier.get(tier_name(t)) {
            stats_row(
                s,
                &format!("tier {} {}", tier_number(t), tier_name(t)),
                width,
                st,
            );
        }
    }
    stats_row(s, "all", width, &runs.overall);
    let _ = writeln!(s);
    stats_header(s, "by route", width);
    for (route, st) in &runs.per_route {
        stats_row(s, route, width, st);
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "slowest {} by time-to-done", runs.slowest.len());
    for x in &runs.slowest {
        let _ = writeln!(
            s,
            "{:>9}  {} {:<6}  {:<width$}  {:<6}  {}  {}",
            x.time_to_done_ms,
            tier_number(x.tier),
            tier_name(x.tier),
            x.route.as_deref().unwrap_or(NO_ROUTE),
            if x.ok { "ok" } else { "failed" },
            x.id,
            x.text,
        );
    }
}
