//! The correction log (D35): per request, the raw transcript, the corrected
//! transcript and each replacement, joined to the request log by
//! `request_id`. And the report on it.
//!
//! What the log can know: it sees what the corrector changed, whether the
//! request then succeeded, and whether the user undid the correction. It
//! cannot see what the user meant. So the **term error rate** is computed
//! only on requests the user reviewed in `label` (each correction marked
//! right or wrong, or the intended text typed, plus terms still wrong that
//! were not corrected). On everything else the report gives proxies, named
//! as proxies.

use crate::error::Result;
use crate::hash::{Hasher, HASH_PREFIX};
use crate::store::{describe, Log, Store};
use reflex_types::{Correction, CorrectionRecord, CorrectionRule, RequestRecord};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// How many canonical terms the report lists.
pub const TOP_CANONICAL: usize = 10;

/// The record as stored: in hashed mode `raw`, `corrected`, each `heard`
/// and each `canonical` are replaced by their salted hashes.
pub fn for_storage(record: &CorrectionRecord, hasher: Option<&Hasher>) -> CorrectionRecord {
    let Some(h) = hasher else {
        return record.clone();
    };
    CorrectionRecord {
        request_id: record.request_id.clone(),
        raw: h.hash(&record.raw),
        corrected: h.hash(&record.corrected),
        corrections: record
            .corrections
            .iter()
            .map(|c| Correction {
                heard: h.hash(&c.heard),
                canonical: h.hash(&c.canonical),
                ..c.clone()
            })
            .collect(),
        undone: record.undone,
    }
}

/// True when the stored record holds hashes, not words.
pub fn is_hashed(record: &CorrectionRecord) -> bool {
    record.raw.starts_with(HASH_PREFIX)
}

/// The correction log as read: the last record per request id, in file
/// order of first appearance, and the lines that could not be read.
#[derive(Debug, Clone, Default)]
pub struct CorrectionLog {
    records: Vec<CorrectionRecord>,
    /// Lines that could not be read: (line number, reason without content).
    pub corrupt: Vec<(usize, String)>,
}

impl CorrectionLog {
    /// Reads the correction log in `store`, under its shared lock.
    pub fn load(store: &Store) -> Result<Self> {
        let raw = store.read_locked()?;
        let mut log = CorrectionLog::default();
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let parsed = std::str::from_utf8(line)
                .map_err(|_| "not valid UTF-8".to_owned())
                .and_then(|s| {
                    serde_json::from_str::<CorrectionRecord>(s).map_err(|e| describe(&e))
                });
            match parsed {
                Ok(r) => match index.get(&r.request_id) {
                    Some(&k) => log.records[k] = r,
                    None => {
                        index.insert(r.request_id.clone(), log.records.len());
                        log.records.push(r);
                    }
                },
                Err(reason) => log.corrupt.push((i + 1, reason)),
            }
        }
        Ok(log)
    }

    /// One record per request, in order.
    pub fn records(&self) -> &[CorrectionRecord] {
        &self.records
    }

    /// The record of one request.
    pub fn get(&self, request_id: &str) -> Option<&CorrectionRecord> {
        self.records.iter().find(|r| r.request_id == request_id)
    }
}

/// The user's verdict on one term at stake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermVerdict {
    /// The raw transcript had the term right.
    pub raw_right: bool,
    /// The corrected transcript has the term right.
    pub corrected_right: bool,
}

/// The user's review of one request's corrections, kept on the request line
/// (`correction_review`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CorrectionReview {
    /// One verdict per correction, in order.
    pub verdicts: Vec<TermVerdict>,
    /// Terms still wrong that the corrector did not touch: wrong in the raw
    /// and in the corrected transcript.
    #[serde(default)]
    pub missed: u32,
    /// What the user meant, when typed. The verdicts were derived from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intended: Option<String>,
}

impl CorrectionReview {
    /// A review where every correction was right: the raw term was wrong
    /// and the corrected one right.
    pub fn all_right(n: usize, missed: u32) -> Self {
        CorrectionReview {
            verdicts: vec![
                TermVerdict {
                    raw_right: false,
                    corrected_right: true,
                };
                n
            ],
            missed,
            intended: None,
        }
    }

    /// Verdicts derived from the intended text: a term is right in a
    /// transcript when its words appear in the intended text as a
    /// contiguous phrase, ignoring case and punctuation.
    pub fn from_intended(record: &CorrectionRecord, intended: &str, missed: u32) -> Self {
        let target = words(intended);
        CorrectionReview {
            verdicts: record
                .corrections
                .iter()
                .map(|c| TermVerdict {
                    raw_right: contains_phrase(&target, &words(&c.heard)),
                    corrected_right: contains_phrase(&target, &words(&c.canonical)),
                })
                .collect(),
            missed,
            intended: Some(intended.to_owned()),
        }
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn contains_phrase(hay: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// A count out of a total, with the percentage rounded to one decimal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
pub struct Ratio {
    /// The count.
    pub numerator: usize,
    /// The total.
    pub denominator: usize,
    /// In percent, one decimal; `None` when the total is 0.
    pub percent: Option<f64>,
}

impl Ratio {
    fn new(numerator: usize, denominator: usize) -> Self {
        Ratio {
            numerator,
            denominator,
            percent: (denominator > 0)
                .then(|| (numerator as f64 * 1000.0 / denominator as f64).round() / 10.0),
        }
    }

    fn render(&self) -> String {
        match self.percent {
            Some(p) => format!("{}/{} = {p:.1}%", self.numerator, self.denominator),
            None => format!("{}/{} = n/a", self.numerator, self.denominator),
        }
    }
}

/// One rule's numbers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
pub struct RuleStats {
    /// Corrections made by the rule.
    pub corrections: usize,
    /// Of the corrections whose request is in the request log: those whose
    /// request succeeded and that were not undone.
    pub success: Ratio,
    /// Corrections undone by the user (the last correction of an undone
    /// request).
    pub undone: usize,
    /// Corrections whose request is not in the request log.
    pub without_request: usize,
}

/// A canonical term and how often the corrector produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CanonicalCount {
    /// The canonical form (a hash in hashed mode).
    pub canonical: String,
    /// Corrections that produced it.
    pub count: usize,
}

/// The term error rate on reviewed requests. Terms at stake are the
/// corrected spans plus the terms the user marked missed; terms that were
/// right and untouched are not counted, so this is the error rate over the
/// terms at stake, not over every word.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
pub struct TermErrorRate {
    /// Requests the user reviewed.
    pub reviewed_requests: usize,
    /// Terms wrong in the raw transcript, out of the terms at stake.
    pub before: Ratio,
    /// Terms wrong in the corrected transcript, out of the same terms.
    pub after: Ratio,
}

/// Proxies on all requests with a correction record. They are not error
/// rates: the log does not know what the user meant.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
pub struct CorrectionProxies {
    /// Corrections not undone, out of all corrections.
    pub corrections_kept: Ratio,
    /// Requests with at least one correction that succeeded and were not
    /// undone, out of those in the request log.
    pub success_with_correction: Ratio,
    /// Requests with a correction record but no correction that succeeded,
    /// out of those in the request log.
    pub success_without_correction: Ratio,
}

/// The corrections part of the report.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct CorrectionsReport {
    /// Requests with a correction record.
    pub records: usize,
    /// Of those, requests where at least one correction fired.
    pub with_correction: usize,
    /// Unreadable lines of the correction log.
    pub corrupt_lines: usize,
    /// Per rule: `alias`, `phonetic`, `fuzzy`.
    pub per_rule: BTreeMap<String, RuleStats>,
    /// The canonical terms produced most often, most first.
    pub top_canonical: Vec<CanonicalCount>,
    /// Measured on reviewed requests only.
    pub term_error_rate: TermErrorRate,
    /// Proxies on all requests. Not error rates.
    pub proxies: CorrectionProxies,
}

/// The name of a rule as written in files.
pub fn rule_name(rule: CorrectionRule) -> &'static str {
    match rule {
        CorrectionRule::Alias => "alias",
        CorrectionRule::Phonetic => "phonetic",
        CorrectionRule::Fuzzy => "fuzzy",
        CorrectionRule::Restart => "restart",
    }
}

impl CorrectionsReport {
    /// Computes the section from the correction log, joined to `log` by
    /// request id for success and for the user's reviews.
    pub fn build(corrections: &CorrectionLog, log: &Log) -> Self {
        let runs: BTreeMap<&str, &RequestRecord> = log
            .records()
            .filter_map(|r| r.run.as_ref().map(|run| (r.id.as_str(), run)))
            .collect();
        let mut rep = CorrectionsReport {
            records: corrections.records.len(),
            corrupt_lines: corrections.corrupt.len(),
            ..Default::default()
        };
        for rule in [
            CorrectionRule::Alias,
            CorrectionRule::Phonetic,
            CorrectionRule::Fuzzy,
        ] {
            rep.per_rule
                .insert(rule_name(rule).to_owned(), RuleStats::default());
        }
        let mut rule_ok: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        let mut canon: BTreeMap<&str, usize> = BTreeMap::new();
        let (mut all, mut kept) = (0, 0);
        let (mut with_ok, mut with_n, mut without_ok, mut without_n) = (0, 0, 0, 0);

        for rec in &corrections.records {
            let run = runs.get(rec.request_id.as_str());
            let n = rec.corrections.len();
            if n > 0 {
                rep.with_correction += 1;
            }
            for (i, c) in rec.corrections.iter().enumerate() {
                let name = rule_name(c.rule);
                let undone = rec.undone && i + 1 == n;
                let st = rep.per_rule.entry(name.to_owned()).or_default();
                st.corrections += 1;
                all += 1;
                if undone {
                    st.undone += 1;
                } else {
                    kept += 1;
                }
                match run {
                    None => st.without_request += 1,
                    Some(run) => {
                        let e = rule_ok.entry(name).or_default();
                        e.1 += 1;
                        if run.ok && !undone {
                            e.0 += 1;
                        }
                    }
                }
                *canon.entry(c.canonical.as_str()).or_default() += 1;
            }
            if let Some(run) = run {
                if n > 0 {
                    with_n += 1;
                    with_ok += usize::from(run.ok && !rec.undone);
                } else {
                    without_n += 1;
                    without_ok += usize::from(run.ok);
                }
            }
        }
        for (name, (ok, total)) in rule_ok {
            if let Some(st) = rep.per_rule.get_mut(name) {
                st.success = Ratio::new(ok, total);
            }
        }
        let mut top: Vec<CanonicalCount> = canon
            .into_iter()
            .map(|(c, n)| CanonicalCount {
                canonical: c.to_owned(),
                count: n,
            })
            .collect();
        top.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.canonical.cmp(&b.canonical))
        });
        top.truncate(TOP_CANONICAL);
        rep.top_canonical = top;

        let (mut reviewed, mut terms, mut before, mut after) = (0, 0, 0, 0);
        for r in log.records() {
            let Some(review) = &r.correction_review else {
                continue;
            };
            reviewed += 1;
            let missed = review.missed as usize;
            terms += review.verdicts.len() + missed;
            before += review.verdicts.iter().filter(|v| !v.raw_right).count() + missed;
            after += review
                .verdicts
                .iter()
                .filter(|v| !v.corrected_right)
                .count()
                + missed;
        }
        rep.term_error_rate = TermErrorRate {
            reviewed_requests: reviewed,
            before: Ratio::new(before, terms),
            after: Ratio::new(after, terms),
        };
        rep.proxies = CorrectionProxies {
            corrections_kept: Ratio::new(kept, all),
            success_with_correction: Ratio::new(with_ok, with_n),
            success_without_correction: Ratio::new(without_ok, without_n),
        };
        rep
    }

    /// The section as plain text.
    pub fn render(&self, s: &mut String) {
        let _ = writeln!(s);
        let _ = writeln!(s, "Transcript corrections");
        if self.records == 0 {
            let _ = writeln!(s, "no correction records yet");
            return;
        }
        let _ = writeln!(
            s,
            "requests corrected {} of {} with a correction record (unreadable lines {})",
            self.with_correction, self.records, self.corrupt_lines
        );
        let _ = writeln!(
            s,
            "{:<10} {:>11} {:>8} {:>22}",
            "rule", "corrections", "undone", "success (ok, kept)"
        );
        for (name, st) in &self.per_rule {
            let _ = writeln!(
                s,
                "{name:<10} {:>11} {:>8} {:>22}",
                st.corrections,
                st.undone,
                st.success.render()
            );
        }
        if !self.top_canonical.is_empty() {
            let _ = writeln!(s, "most corrected terms (canonical, count)");
            for c in &self.top_canonical {
                let _ = writeln!(s, "  {:>5}  {}", c.count, c.canonical);
            }
        }
        let t = &self.term_error_rate;
        let _ = writeln!(
            s,
            "term error rate, reviewed requests only ({} reviewed; terms at stake = corrected spans + terms marked missed)",
            t.reviewed_requests
        );
        let _ = writeln!(s, "  before correction  {}", t.before.render());
        let _ = writeln!(s, "  after correction   {}", t.after.render());
        let p = &self.proxies;
        let _ = writeln!(
            s,
            "proxies on all requests (not error rates: the log does not know what you meant)"
        );
        let _ = writeln!(
            s,
            "  proxy: corrections kept (not undone)      {}",
            p.corrections_kept.render()
        );
        let _ = writeln!(
            s,
            "  proxy: success with a correction          {}",
            p.success_with_correction.render()
        );
        let _ = writeln!(
            s,
            "  proxy: success with nothing corrected     {}",
            p.success_without_correction.render()
        );
    }
}
