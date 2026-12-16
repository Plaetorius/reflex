//! Request outcomes: why each app request ended as it did
//! (`RequestRecord::outcome`), split real vs dry run and typed vs spoken,
//! the routines that fail most, unmatched requests, and the recent failures.
//!
//! An outcome is shown only as one of [`KNOWN_OUTCOMES`], as [`UNKNOWN`] when
//! the record has none (records from before the field), or as [`OTHER`] for
//! anything else, so a stray string in a file is never printed.

use crate::record::Record;
use crate::report::{tier_name, NO_ROUTE};
use crate::store::Log;
use reflex_types::{RequestRecord, RequestSource, Tier};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The closed set of outcome kinds, kept in step with
/// `reflex_act::outcome::ALL` and `reflex_app::outcome::ALL` (this crate
/// depends only on `reflex-types`, so it cannot import them).
pub const KNOWN_OUTCOMES: &[&str] = &[
    "done",
    "dry_run",
    "goal_already_true",
    "not_confirmed",
    "stopped",
    "permission",
    "check_failed",
    "app_unreachable",
    "unlocated",
    "refused_by_gate",
    "wrong_app_in_front",
    "no_window",
    "engine_error",
    "no_match",
    "needs_slot",
    "correction_not_confirmed",
    "correction_refused",
    "permission_accessibility",
    "permission_input_monitoring",
    "planner_failed",
    "heard_differently",
    "no_speech",
    "pick_declined",
];

/// Shown for a record without an outcome.
pub const UNKNOWN: &str = "unknown";
/// Shown for an outcome that is not one of [`KNOWN_OUTCOMES`].
pub const OTHER: &str = "other";
/// The outcome of a request nothing matched.
pub const NO_MATCH: &str = "no_match";
/// Default length of [`recent_failures`].
pub const RECENT_FAILURES: usize = 20;
/// How many routines "top failing routines" lists.
pub const TOP_FAILING: usize = 10;

/// The outcome as shown: a known kind, [`UNKNOWN`] or [`OTHER`].
pub fn outcome_kind(run: &RequestRecord) -> &'static str {
    match run.outcome.as_deref() {
        None => UNKNOWN,
        Some(k) => KNOWN_OUTCOMES
            .iter()
            .copied()
            .find(|known| *known == k)
            .unwrap_or(OTHER),
    }
}

/// `typed`, `spoken` or [`UNKNOWN`].
pub fn source_kind(run: &RequestRecord) -> &'static str {
    match run.source {
        Some(RequestSource::Typed) => "typed",
        Some(RequestSource::Spoken) => "spoken",
        None => UNKNOWN,
    }
}

/// True for a real run (not a dry run) that did not succeed.
pub fn is_failure(run: &RequestRecord) -> bool {
    !run.dry_run && !run.ok
}

/// A count and its share of a total, one decimal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Count {
    /// The count.
    pub count: usize,
    /// Its share of the total, in percent, one decimal.
    pub percent: f64,
}

/// Outcome counts over one set of requests.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct OutcomeSplit {
    /// Requests in the set.
    pub requests: usize,
    /// Per outcome kind, with its share of `requests`.
    pub outcomes: BTreeMap<String, Count>,
}

impl OutcomeSplit {
    fn finish(counts: BTreeMap<&'static str, usize>) -> Self {
        let requests: usize = counts.values().sum();
        OutcomeSplit {
            requests,
            outcomes: counts
                .into_iter()
                .map(|(k, n)| {
                    let percent = (n as f64 * 1000.0 / requests as f64).round() / 10.0;
                    (k.to_owned(), Count { count: n, percent })
                })
                .collect(),
        }
    }

    /// The count of one kind, 0 when absent.
    pub fn count(&self, kind: &str) -> usize {
        self.outcomes.get(kind).map_or(0, |c| c.count)
    }
}

/// A routine and how its real runs failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailingRoutine {
    /// The routine id, or [`NO_ROUTE`] when none ran.
    pub routine: String,
    /// Real runs that did not succeed.
    pub failures: usize,
    /// Those failures per outcome kind.
    pub by_outcome: BTreeMap<String, usize>,
}

/// The outcome part of the report. Holds no request text in its JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct OutcomeReport {
    /// All app requests.
    pub all: OutcomeSplit,
    /// Real runs only.
    pub real: OutcomeSplit,
    /// Dry runs only. Never failures, never in latency numbers.
    pub dry_run: OutcomeSplit,
    /// Typed requests.
    pub typed: OutcomeSplit,
    /// Spoken requests.
    pub spoken: OutcomeSplit,
    /// Requests whose source was not recorded.
    pub source_unknown: OutcomeSplit,
    /// Routines with the most failed real runs, most first.
    pub top_failing_routines: Vec<FailingRoutine>,
    /// Requests nothing matched (outcome `no_match`), real or dry.
    pub no_match: usize,
    /// The unmatched requests' texts with counts, most first. Your own
    /// words (or their hashes in hashed mode): shown in the local table,
    /// left out of the JSON.
    #[serde(skip)]
    pub unmatched_texts: Vec<(String, usize)>,
}

impl OutcomeReport {
    /// Computes the outcome part from the app's run records in `log`.
    pub fn build(log: &Log) -> Self {
        let mut maps: [BTreeMap<&'static str, usize>; 6] = Default::default();
        let mut failing: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        let mut unmatched: BTreeMap<&str, usize> = BTreeMap::new();
        let mut no_match = 0;
        for r in log.records() {
            let Some(run) = &r.run else { continue };
            let kind = outcome_kind(run);
            let real_or_dry = if run.dry_run { 2 } else { 1 };
            let source = match run.source {
                Some(RequestSource::Typed) => 3,
                Some(RequestSource::Spoken) => 4,
                None => 5,
            };
            for i in [0, real_or_dry, source] {
                *maps[i].entry(kind).or_default() += 1;
            }
            if is_failure(run) {
                let routine = run
                    .routine
                    .as_ref()
                    .map_or_else(|| NO_ROUTE.to_owned(), |x| x.as_str().to_owned());
                *failing
                    .entry(routine)
                    .or_default()
                    .entry(kind.to_owned())
                    .or_default() += 1;
            }
            if kind == NO_MATCH {
                no_match += 1;
                *unmatched.entry(r.text.as_str()).or_default() += 1;
            }
        }
        let [all, real, dry, typed, spoken, unknown] = maps;
        let mut top: Vec<FailingRoutine> = failing
            .into_iter()
            .map(|(routine, by_outcome)| FailingRoutine {
                failures: by_outcome.values().sum(),
                routine,
                by_outcome,
            })
            .collect();
        top.sort_by(|a, b| {
            b.failures
                .cmp(&a.failures)
                .then_with(|| a.routine.cmp(&b.routine))
        });
        top.truncate(TOP_FAILING);
        let mut unmatched_texts: Vec<(String, usize)> = unmatched
            .into_iter()
            .map(|(t, n)| (t.to_owned(), n))
            .collect();
        unmatched_texts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        OutcomeReport {
            all: OutcomeSplit::finish(all),
            real: OutcomeSplit::finish(real),
            dry_run: OutcomeSplit::finish(dry),
            typed: OutcomeSplit::finish(typed),
            spoken: OutcomeSplit::finish(spoken),
            source_unknown: OutcomeSplit::finish(unknown),
            top_failing_routines: top,
            no_match,
            unmatched_texts,
        }
    }

    /// The outcome part as plain text. Lists the unmatched requests' texts,
    /// marked as local.
    pub fn render(&self, s: &mut String) {
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "Outcomes (app requests; \"unknown\" = not recorded, \"other\" = not a known kind)"
        );
        if self.all.requests == 0 {
            let _ = writeln!(s, "no requests handled by the app yet");
            return;
        }
        let _ = writeln!(
            s,
            "{:<28} {:>6} {:>7} {:>6} {:>8} {:>6} {:>7} {:>8}",
            "outcome", "all", "share", "real", "dry run", "typed", "spoken", "src unk"
        );
        for (kind, c) in &self.all.outcomes {
            let _ = writeln!(
                s,
                "{kind:<28} {:>6} {:>6.1}% {:>6} {:>8} {:>6} {:>7} {:>8}",
                c.count,
                c.percent,
                self.real.count(kind),
                self.dry_run.count(kind),
                self.typed.count(kind),
                self.spoken.count(kind),
                self.source_unknown.count(kind),
            );
        }
        let _ = writeln!(
            s,
            "{:<28} {:>6} {:>7} {:>6} {:>8} {:>6} {:>7} {:>8}",
            "total",
            self.all.requests,
            "",
            self.real.requests,
            self.dry_run.requests,
            self.typed.requests,
            self.spoken.requests,
            self.source_unknown.requests
        );
        let _ = writeln!(s);
        if self.top_failing_routines.is_empty() {
            let _ = writeln!(s, "top failing routines: none (real runs only)");
        } else {
            let _ = writeln!(s, "top failing routines (real runs only)");
            for f in &self.top_failing_routines {
                let kinds: Vec<String> = f
                    .by_outcome
                    .iter()
                    .map(|(k, n)| format!("{k} {n}"))
                    .collect();
                let _ = writeln!(
                    s,
                    "  {:<26} {:>5}  {}",
                    f.routine,
                    f.failures,
                    kinds.join(", ")
                );
            }
        }
        let _ = writeln!(s, "requests with no match  {}", self.no_match);
        if !self.unmatched_texts.is_empty() {
            let _ = writeln!(
                s,
                "  unmatched requests (local only: your own words, never in --json)"
            );
            for (text, n) in &self.unmatched_texts {
                let _ = writeln!(s, "  {n:>5}  {text}");
            }
        }
    }
}

/// One recent failure. Its JSON holds no request text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    /// The request id.
    pub id: String,
    /// When the request ended, UTC.
    pub ts: String,
    /// The tier that handled it.
    pub tier: Tier,
    /// The routine, when one ran.
    pub routine: Option<String>,
    /// The route, when one ran.
    pub route: Option<String>,
    /// A known outcome kind, [`UNKNOWN`] or [`OTHER`].
    pub outcome: &'static str,
    /// The request text: shown only when asked for.
    #[serde(skip)]
    pub text: String,
}

/// The last `n` real runs that did not succeed, newest first. Dry runs are
/// never failures.
pub fn recent_failures(log: &Log, n: usize) -> Vec<Failure> {
    let failures: Vec<&Record> = log
        .records()
        .filter(|r| r.run.as_ref().is_some_and(is_failure))
        .collect();
    failures
        .into_iter()
        .rev()
        .take(n)
        .filter_map(|r| {
            let run = r.run.as_ref()?;
            Some(Failure {
                id: r.id.clone(),
                ts: r.ts.clone(),
                tier: run.tier,
                routine: run.routine.as_ref().map(|x| x.as_str().to_owned()),
                route: run.route.clone(),
                outcome: outcome_kind(run),
                text: r.text.clone(),
            })
        })
        .collect()
}

/// The recent failures as plain text, one per line. The request text is
/// added only when `with_text` is true.
pub fn render_failures(failures: &[Failure], with_text: bool) -> String {
    let mut s = String::new();
    if failures.is_empty() {
        let _ = writeln!(s, "no failed requests (dry runs are never failures)");
        return s;
    }
    for f in failures {
        let _ = write!(
            s,
            "{}  {:<6}  {:<24}  {:<26}  {}",
            f.ts,
            tier_name(f.tier),
            f.routine.as_deref().unwrap_or(NO_ROUTE),
            f.outcome,
            f.id
        );
        if with_text {
            let _ = write!(s, "  {}", f.text);
        }
        let _ = writeln!(s);
    }
    s
}
