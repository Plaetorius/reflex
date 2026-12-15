//! The H1 and H2 report.

use crate::record::Source;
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
    /// Spoken requests.
    pub voice: usize,
    /// Typed requests.
    pub typed: usize,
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
}

impl Report {
    /// Computes the report from a loaded log.
    pub fn build(log: &Log) -> Report {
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

        for r in log.records() {
            records += 1;
            match r.source {
                Source::Voice => sources.voice += 1,
                Source::Typed => sources.typed += 1,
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
        }
    }

    /// The report as pretty-printed JSON.
    pub fn to_json(&self) -> String {
        // Serializing plain structs, maps and finite floats cannot fail.
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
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
        "sources            voice {}, typed {}",
        r.sources.voice, r.sources.typed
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
    let _ = writeln!(s, "{:<18} {:>6}", "tier", "count");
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
    let _ = writeln!(s, "{:<width$} {:>6}", "(none)", r.labeled_without_routine);
    let _ = writeln!(s, "distinct routines  {}", r.distinct_routines);
    s
}
