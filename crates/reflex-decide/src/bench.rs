//! Benchmark harness: a labeled question set, and a runner that measures any
//! [`DecisionModel`] on it.
//!
//! The seed set lives in `data/routines.json` (a small routine catalog) and
//! `data/questions.jsonl` (labeled questions). It is a seed towards the 300
//! labeled decisions hypothesis H6 needs, not the full set.
//!
//! Metrics:
//!
//! - accuracy, overall and per question kind;
//! - wrong-fire rate: intent questions where the model picked a routine other
//!   than the expected one (instead of "none of these") with a probability at
//!   or above that routine's own `accept` threshold, over all intent
//!   questions;
//! - false-yes rate: confirmation questions labeled "no" answered "yes" at or
//!   above the routine's `accept` threshold, over confirmation questions
//!   labeled "no";
//! - latency p50, p95 and max of each `decide` call, in milliseconds.

use crate::question::{confirm_question, intent_question, slot_question, CONFIRM_YES};
use reflex_types::{
    AppId, CancelToken, DecideContext, DecideKind, DecideQuestion, DecisionModel, Route, Routine,
    RoutineId, Thresholds,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;
use thiserror::Error;

/// The seed routine catalog shipped with the crate.
pub const SEED_ROUTINES: &str = include_str!("../data/routines.json");
/// The seed labeled question set shipped with the crate.
pub const SEED_QUESTIONS: &str = include_str!("../data/questions.jsonl");

/// The expected answer label of an intent question that matches no routine.
pub const EXPECT_NONE: &str = "none";

/// The benchmark data could not be loaded.
#[derive(Debug, Error)]
pub enum BenchError {
    /// A file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// The cause.
        source: std::io::Error,
    },
    /// The routine catalog is not valid JSON of the expected shape.
    #[error("routine catalog: {0}")]
    Routines(serde_json::Error),
    /// A question line is not valid JSON of the expected shape.
    #[error("question line {line}: {source}")]
    Parse {
        /// One-based line number.
        line: usize,
        /// The cause.
        source: serde_json::Error,
    },
    /// A question is well formed but inconsistent with the catalog.
    #[error("question {id}: {message}")]
    Invalid {
        /// The question id.
        id: String,
        /// What is wrong.
        message: String,
    },
}

/// One routine of the catalog: just what tier 2 reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogRoutine {
    /// Routine id.
    pub id: String,
    /// Trigger templates.
    pub triggers: Vec<String>,
    /// Negative examples.
    #[serde(default)]
    pub negatives: Vec<String>,
    /// Opposites.
    #[serde(default)]
    pub opposites: Vec<String>,
    /// Tier 2 thresholds. Defaults when absent.
    #[serde(default)]
    pub thresholds: Option<Thresholds>,
}

impl CatalogRoutine {
    /// A [`Routine`] carrying these fields, with an empty UI route and
    /// defaults elsewhere. Only good for asking questions about it.
    pub fn to_routine(&self) -> Routine {
        Routine {
            id: self.id.as_str().into(),
            triggers: self.triggers.clone(),
            negatives: self.negatives.clone(),
            opposites: self.opposites.clone(),
            slots: Default::default(),
            reversible: true,
            routes: vec![Route::Ui { steps: vec![] }],
            stats: Default::default(),
            valid_for: None,
            source: Default::default(),
            status: Default::default(),
            thresholds: self.thresholds.unwrap_or_default(),
            promotion: Default::default(),
        }
    }
}

/// Parses a routine catalog: a JSON array of [`CatalogRoutine`].
pub fn parse_routines(json: &str) -> Result<Vec<Routine>, BenchError> {
    let list: Vec<CatalogRoutine> = serde_json::from_str(json).map_err(BenchError::Routines)?;
    Ok(list.iter().map(CatalogRoutine::to_routine).collect())
}

/// One labeled question as written in the JSONL file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LabeledQuestion {
    /// Which routine among `shortlist` the request means.
    Intent {
        /// Unique id.
        id: String,
        /// The request.
        request: String,
        /// Routine ids offered, in order.
        shortlist: Vec<String>,
        /// The expected routine id, or [`EXPECT_NONE`].
        expected: String,
        /// Frontmost app.
        #[serde(default)]
        frontmost_app: Option<String>,
        /// Screen text.
        #[serde(default)]
        tree_text: Option<String>,
        /// Why this case is in the set.
        #[serde(default)]
        note: Option<String>,
    },
    /// Which candidate fills a slot.
    Slot {
        /// Unique id.
        id: String,
        /// The request.
        request: String,
        /// Slot name.
        slot: String,
        /// Candidates, in order.
        candidates: Vec<String>,
        /// The expected candidate, verbatim.
        expected: String,
        /// Frontmost app.
        #[serde(default)]
        frontmost_app: Option<String>,
        /// Screen text.
        #[serde(default)]
        tree_text: Option<String>,
        /// Why this case is in the set.
        #[serde(default)]
        note: Option<String>,
    },
    /// Whether a routine's trigger really matches.
    Confirm {
        /// Unique id.
        id: String,
        /// The request.
        request: String,
        /// The routine id.
        routine: String,
        /// Which trigger, by index. The first when absent.
        #[serde(default)]
        trigger: Option<usize>,
        /// `yes` or `no`.
        expected: String,
        /// Frontmost app.
        #[serde(default)]
        frontmost_app: Option<String>,
        /// Screen text.
        #[serde(default)]
        tree_text: Option<String>,
        /// Why this case is in the set.
        #[serde(default)]
        note: Option<String>,
    },
}

/// A question ready to run, with its expected option.
#[derive(Debug, Clone)]
pub struct PreparedQuestion {
    /// Unique id.
    pub id: String,
    /// The question.
    pub question: DecideQuestion,
    /// Index of the expected option.
    pub expected: usize,
    /// For intent questions, the routine behind each option (`None` for
    /// "none of these"); for confirmation questions, the routine confirmed.
    pub option_routines: Vec<Option<RoutineId>>,
    /// Accept threshold of the routine behind each option, where there is one.
    pub accept: Vec<Option<f32>>,
}

fn ctx(app: &Option<String>, tree: &Option<String>) -> DecideContext {
    DecideContext {
        request: String::new(),
        frontmost_app: app.as_deref().map(AppId::from),
        now_unix_ms: None,
        tree_text: tree.clone(),
    }
}

/// Builds every question through the question builders and checks that
/// each has a valid expected option.
pub fn prepare(
    routines: &[Routine],
    questions: &[LabeledQuestion],
) -> Result<Vec<PreparedQuestion>, BenchError> {
    let by_id: BTreeMap<&str, &Routine> = routines.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(questions.len());
    for q in questions {
        let invalid = |id: &str, message: String| BenchError::Invalid {
            id: id.to_owned(),
            message,
        };
        let id = match q {
            LabeledQuestion::Intent { id, .. }
            | LabeledQuestion::Slot { id, .. }
            | LabeledQuestion::Confirm { id, .. } => id,
        };
        if !seen.insert(id.clone()) {
            return Err(invalid(id, "duplicate id".into()));
        }
        let prepared = match q {
            LabeledQuestion::Intent {
                id,
                request,
                shortlist,
                expected,
                frontmost_app,
                tree_text,
                ..
            } => {
                let rs = shortlist
                    .iter()
                    .map(|r| {
                        by_id
                            .get(r.as_str())
                            .copied()
                            .ok_or_else(|| invalid(id, format!("unknown routine {r:?}")))
                    })
                    .collect::<Result<Vec<&Routine>, _>>()?;
                let iq = intent_question(request, &rs, &ctx(frontmost_app, tree_text));
                let expected = if expected == EXPECT_NONE {
                    iq.none_index
                } else {
                    shortlist
                        .iter()
                        .position(|r| r == expected)
                        .ok_or_else(|| {
                            invalid(id, format!("{expected:?} is not in the shortlist"))
                        })?
                };
                let mut option_routines: Vec<Option<RoutineId>> =
                    iq.routine_ids.iter().cloned().map(Some).collect();
                option_routines.push(None);
                let mut accept: Vec<Option<f32>> =
                    rs.iter().map(|r| Some(r.thresholds.accept)).collect();
                accept.push(None);
                PreparedQuestion {
                    id: id.clone(),
                    question: iq.question,
                    expected,
                    option_routines,
                    accept,
                }
            }
            LabeledQuestion::Slot {
                id,
                request,
                slot,
                candidates,
                expected,
                frontmost_app,
                tree_text,
                ..
            } => {
                let question =
                    slot_question(request, slot, candidates, &ctx(frontmost_app, tree_text));
                let expected = candidates
                    .iter()
                    .position(|c| c == expected)
                    .ok_or_else(|| invalid(id, format!("{expected:?} is not a candidate")))?;
                let n = candidates.len();
                PreparedQuestion {
                    id: id.clone(),
                    question,
                    expected,
                    option_routines: vec![None; n],
                    accept: vec![None; n],
                }
            }
            LabeledQuestion::Confirm {
                id,
                request,
                routine,
                trigger,
                expected,
                frontmost_app,
                tree_text,
                ..
            } => {
                let r = by_id
                    .get(routine.as_str())
                    .ok_or_else(|| invalid(id, format!("unknown routine {routine:?}")))?;
                let t = trigger.unwrap_or(0);
                let trig = r
                    .triggers
                    .get(t)
                    .ok_or_else(|| invalid(id, format!("routine has no trigger {t}")))?;
                let question = confirm_question(
                    request,
                    trig,
                    &r.negatives,
                    &r.opposites,
                    &ctx(frontmost_app, tree_text),
                );
                let expected = match expected.as_str() {
                    "yes" => CONFIRM_YES,
                    "no" => crate::question::CONFIRM_NO,
                    other => return Err(invalid(id, format!("expected {other:?}, not yes/no"))),
                };
                PreparedQuestion {
                    id: id.clone(),
                    question,
                    expected,
                    option_routines: vec![Some(r.id.clone()), None],
                    accept: vec![Some(r.thresholds.accept), None],
                }
            }
        };
        if prepared.question.options.len() < 2 {
            return Err(invalid(id, "fewer than two options".into()));
        }
        out.push(prepared);
    }
    Ok(out)
}

/// Parses JSONL questions. Blank lines and lines starting with `//` are
/// skipped.
pub fn parse_questions(jsonl: &str) -> Result<Vec<LabeledQuestion>, BenchError> {
    jsonl
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with("//"))
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|source| BenchError::Parse {
                line: i + 1,
                source,
            })
        })
        .collect()
}

/// The seed set shipped with the crate, prepared.
pub fn seed_set() -> Result<Vec<PreparedQuestion>, BenchError> {
    prepare(
        &parse_routines(SEED_ROUTINES)?,
        &parse_questions(SEED_QUESTIONS)?,
    )
}

fn read(path: &Path) -> Result<String, BenchError> {
    std::fs::read_to_string(path).map_err(|source| BenchError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Loads and prepares a set from a routine catalog and a JSONL file.
pub fn load_set(routines: &Path, questions: &Path) -> Result<Vec<PreparedQuestion>, BenchError> {
    prepare(
        &parse_routines(&read(routines)?)?,
        &parse_questions(&read(questions)?)?,
    )
}

/// Counts for one slice of the set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    /// Questions.
    pub n: usize,
    /// Correct answers.
    pub correct: usize,
    /// `correct / n`, 0 when empty.
    pub accuracy: f64,
}

/// A rate with its numerator and denominator.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    /// Numerator.
    pub count: usize,
    /// Denominator.
    pub n: usize,
    /// `count / n`, 0 when empty.
    pub rate: f64,
}

/// Latency of `decide` calls, in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Latency {
    /// Median, nearest rank.
    pub p50_ms: f64,
    /// 95th percentile, nearest rank.
    pub p95_ms: f64,
    /// Slowest call.
    pub max_ms: f64,
}

/// One question answered wrongly or not at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Miss {
    /// Question id.
    pub id: String,
    /// Kind.
    pub kind: DecideKind,
    /// Expected option text.
    pub expected: String,
    /// Chosen option text, or the error.
    pub got: String,
    /// Probability of the chosen option.
    pub prob: Option<f32>,
}

/// Results of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    /// Model name.
    pub model: String,
    /// What produced the numbers. Fake models say so here.
    pub note: String,
    /// All questions.
    pub overall: Tally,
    /// Per kind: `intent`, `slot`, `confirm`.
    pub per_kind: BTreeMap<String, Tally>,
    /// Intent questions answered with a wrong routine at or above its
    /// accept threshold.
    pub wrong_fire: Rate,
    /// Confirmation questions labeled no, answered yes at or above the
    /// routine's accept threshold.
    pub false_yes: Rate,
    /// Calls that returned an error.
    pub errors: usize,
    /// Latency of every call, errors included.
    pub latency: Latency,
    /// The questions missed.
    pub misses: Vec<Miss>,
}

fn kind_key(kind: DecideKind) -> &'static str {
    match kind {
        DecideKind::Intent => "intent",
        DecideKind::Slot => "slot",
        DecideKind::Confirm => "confirm",
    }
}

fn ratio(a: usize, b: usize) -> f64 {
    if b == 0 {
        0.0
    } else {
        a as f64 / b as f64
    }
}

/// Nearest-rank percentile of sorted values. 0 when empty.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Runs every question once through `model` and scores the answers.
pub fn run(model: &dyn DecisionModel, set: &[PreparedQuestion], note: &str) -> BenchReport {
    let mut overall = Tally::default();
    let mut per_kind: BTreeMap<String, Tally> = BTreeMap::new();
    let mut wrong_fire = Rate::default();
    let mut false_yes = Rate::default();
    let mut errors = 0;
    let mut times = Vec::with_capacity(set.len());
    let mut misses = Vec::new();

    for pq in set {
        let kind = pq.question.kind;
        let cancel = CancelToken::new();
        let start = Instant::now();
        let result = model.decide(&pq.question, &cancel);
        times.push(start.elapsed().as_secs_f64() * 1000.0);

        let slice = per_kind.entry(kind_key(kind).to_owned()).or_default();
        slice.n += 1;
        overall.n += 1;
        if kind == DecideKind::Intent {
            wrong_fire.n += 1;
        }
        if kind == DecideKind::Confirm && pq.expected != CONFIRM_YES {
            false_yes.n += 1;
        }
        let expected_text = pq.question.options[pq.expected].clone();

        let answer = match result {
            Ok(a) if a.probs.len() == pq.question.options.len() => a,
            Ok(a) => {
                errors += 1;
                misses.push(Miss {
                    id: pq.id.clone(),
                    kind,
                    expected: expected_text,
                    got: format!("error: {} probabilities", a.probs.len()),
                    prob: None,
                });
                continue;
            }
            Err(e) => {
                errors += 1;
                misses.push(Miss {
                    id: pq.id.clone(),
                    kind,
                    expected: expected_text,
                    got: format!("error: {e}"),
                    prob: None,
                });
                continue;
            }
        };
        let Some((chosen, prob)) = answer.best() else {
            continue;
        };
        if chosen == pq.expected {
            slice.correct += 1;
            overall.correct += 1;
            continue;
        }
        let confident = pq
            .accept
            .get(chosen)
            .copied()
            .flatten()
            .is_some_and(|accept| prob >= accept);
        match kind {
            DecideKind::Intent if pq.option_routines[chosen].is_some() && confident => {
                wrong_fire.count += 1;
            }
            DecideKind::Confirm if chosen == CONFIRM_YES && confident => false_yes.count += 1,
            _ => {}
        }
        misses.push(Miss {
            id: pq.id.clone(),
            kind,
            expected: expected_text,
            got: pq.question.options[chosen].clone(),
            prob: Some(prob),
        });
    }

    overall.accuracy = ratio(overall.correct, overall.n);
    for t in per_kind.values_mut() {
        t.accuracy = ratio(t.correct, t.n);
    }
    wrong_fire.rate = ratio(wrong_fire.count, wrong_fire.n);
    false_yes.rate = ratio(false_yes.count, false_yes.n);
    times.sort_by(f64::total_cmp);
    BenchReport {
        model: model.name().to_owned(),
        note: note.to_owned(),
        overall,
        per_kind,
        wrong_fire,
        false_yes,
        errors,
        latency: Latency {
            p50_ms: percentile(&times, 50.0),
            p95_ms: percentile(&times, 95.0),
            max_ms: times.last().copied().unwrap_or(0.0),
        },
        misses,
    }
}

impl BenchReport {
    /// The report as a plain-text table.
    pub fn to_table(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("model: {}\n", self.model));
        if !self.note.is_empty() {
            s.push_str(&format!("note:  {}\n", self.note));
        }
        s.push_str(&format!(
            "{:<14} {:>5} {:>8} {:>9}\n",
            "slice", "n", "correct", "accuracy"
        ));
        let row = |name: &str, t: &Tally| {
            format!(
                "{:<14} {:>5} {:>8} {:>8.1}%\n",
                name,
                t.n,
                t.correct,
                t.accuracy * 100.0
            )
        };
        s.push_str(&row("overall", &self.overall));
        for (k, t) in &self.per_kind {
            s.push_str(&row(k, t));
        }
        s.push_str(&format!(
            "wrong fires    {}/{} ({:.1}%)\n",
            self.wrong_fire.count,
            self.wrong_fire.n,
            self.wrong_fire.rate * 100.0
        ));
        s.push_str(&format!(
            "false yes      {}/{} ({:.1}%)\n",
            self.false_yes.count,
            self.false_yes.n,
            self.false_yes.rate * 100.0
        ));
        s.push_str(&format!("errors         {}\n", self.errors));
        s.push_str(&format!(
            "latency ms     p50 {:.3}  p95 {:.3}  max {:.3}\n",
            self.latency.p50_ms, self.latency.p95_ms, self.latency.max_ms
        ));
        for m in &self.misses {
            s.push_str(&format!(
                "miss {:<12} {:<8} expected {:?} got {:?}{}\n",
                m.id,
                kind_key(m.kind),
                m.expected,
                m.got,
                m.prob.map(|p| format!(" p={p:.2}")).unwrap_or_default()
            ));
        }
        s
    }

    /// The report as pretty JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
    }

    /// Writes the JSON report to `path`.
    pub fn write_json(&self, path: &Path) -> Result<(), BenchError> {
        std::fs::write(path, self.to_json()).map_err(|source| BenchError::Io {
            path: path.display().to_string(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeDecider;
    use reflex_types::{DecideAnswer, DecideError};

    const TINY_ROUTINES: &str = r#"[
        {"id": "slack.open", "triggers": ["open slack"], "opposites": ["close slack"]},
        {"id": "slack.close", "triggers": ["close slack"], "opposites": ["open slack"],
         "thresholds": {"accept": 0.9, "escalate": 0.5}}
    ]"#;

    const TINY_QUESTIONS: &str = r#"
// comment lines are skipped
{"kind":"intent","id":"i1","request":"open slack","shortlist":["slack.open","slack.close"],"expected":"slack.open"}
{"kind":"intent","id":"i2","request":"close slack","shortlist":["slack.open","slack.close"],"expected":"slack.close"}
{"kind":"intent","id":"i3","request":"weather","shortlist":["slack.open","slack.close"],"expected":"none"}
{"kind":"slot","id":"s1","request":"jack jones","slot":"person","candidates":["Jack Smith","Jack Jones"],"expected":"Jack Jones"}
{"kind":"confirm","id":"c1","request":"close slack","routine":"slack.open","expected":"no"}
"#;

    fn tiny() -> Vec<PreparedQuestion> {
        prepare(
            &parse_routines(TINY_ROUTINES).unwrap(),
            &parse_questions(TINY_QUESTIONS).unwrap(),
        )
        .unwrap()
    }

    /// Always picks option 0 with probability 0.95.
    fn first_option() -> FakeDecider {
        FakeDecider::from_fn(|q| {
            let n = q.options.len();
            let mut probs = vec![0.05 / (n - 1) as f32; n];
            probs[0] = 0.95;
            Ok(DecideAnswer { probs })
        })
        .named("first-option")
    }

    #[test]
    fn accuracy_arithmetic_on_a_tiny_set() {
        let set = tiny();
        assert_eq!(set.len(), 5);
        assert_eq!(set[2].expected, 2, "none is the last intent option");
        let r = run(&first_option(), &set, "test");
        // Right: i1 (slack.open), s1? no, expected index 1. c1? expected no
        // (1), picked yes (0). So only i1 is right.
        assert_eq!(r.overall.n, 5);
        assert_eq!(r.overall.correct, 1);
        assert!((r.overall.accuracy - 0.2).abs() < 1e-9);
        assert_eq!(r.per_kind["intent"].n, 3);
        assert_eq!(r.per_kind["intent"].correct, 1);
        assert!((r.per_kind["intent"].accuracy - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(r.per_kind["slot"].correct, 0);
        assert_eq!(r.per_kind["confirm"].correct, 0);
        // i2 and i3 picked slack.open at 0.95 >= 0.85: two wrong fires of 3.
        assert_eq!(r.wrong_fire.count, 2);
        assert_eq!(r.wrong_fire.n, 3);
        // c1 answered yes at 0.95 >= 0.85.
        assert_eq!(r.false_yes.count, 1);
        assert_eq!(r.false_yes.n, 1);
        assert_eq!(r.misses.len(), 4);
        assert_eq!(r.errors, 0);
    }

    #[test]
    fn wrong_fire_uses_the_routine_threshold() {
        let set = tiny();
        // Picks the second option at 0.88: below slack.close's 0.9 accept.
        let d = FakeDecider::from_fn(|q| {
            let n = q.options.len();
            let mut probs = vec![0.12 / (n - 1) as f32; n];
            probs[1] = 0.88;
            Ok(DecideAnswer { probs })
        });
        let r = run(&d, &set, "");
        // i1 picks slack.close at 0.88 < 0.9 and i3 likewise: shaky, not fires.
        assert_eq!(r.wrong_fire.count, 0);
        assert_eq!(r.per_kind["intent"].correct, 1);
        assert_eq!(r.per_kind["slot"].correct, 1);
        assert_eq!(r.per_kind["confirm"].correct, 1);
    }

    #[test]
    fn errors_count_as_misses() {
        let d = FakeDecider::from_fn(|_| Err(DecideError::Unavailable("x".into())));
        let r = run(&d, &tiny(), "");
        assert_eq!(r.errors, 5);
        assert_eq!(r.overall.correct, 0);
        assert_eq!(r.misses.len(), 5);
    }

    #[test]
    fn json_round_trips_and_parses() {
        let r = run(&FakeDecider::new(), &tiny(), "fake model");
        let v: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(v["model"], "fake-decider");
        assert!(v["latency"]["p95_ms"].as_f64().is_some());
        assert_eq!(v["overall"]["n"], 5);
        let back: BenchReport = serde_json::from_str(&r.to_json()).unwrap();
        // serde_json does not round-trip every f64 to the last bit, so the
        // latency fields are compared within a tolerance.
        let same = |a: &BenchReport, b: &BenchReport| {
            for (x, y) in [
                (a.latency.p50_ms, b.latency.p50_ms),
                (a.latency.p95_ms, b.latency.p95_ms),
                (a.latency.max_ms, b.latency.max_ms),
            ] {
                assert!((x - y).abs() < 1e-9, "{x} {y}");
            }
            let mut a = a.clone();
            a.latency = b.latency.clone();
            assert_eq!(&a, b);
        };
        same(&back, &r);
        let dir = std::env::temp_dir().join(format!("reflex-decide-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("report.json");
        r.write_json(&path).unwrap();
        let read: BenchReport =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        same(&read, &r);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.to_table().contains("overall"));
    }

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 50.0), 50.0);
        assert_eq!(percentile(&v, 95.0), 95.0);
        assert_eq!(percentile(&[7.0], 95.0), 7.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
    }

    #[test]
    fn invalid_questions_are_rejected() {
        let routines = parse_routines(TINY_ROUTINES).unwrap();
        for bad in [
            r#"{"kind":"intent","id":"x","request":"r","shortlist":["nope"],"expected":"none"}"#,
            r#"{"kind":"intent","id":"x","request":"r","shortlist":["slack.open"],"expected":"slack.close"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"c"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a"],"expected":"a"}"#,
            r#"{"kind":"confirm","id":"x","request":"r","routine":"slack.open","expected":"maybe"}"#,
            r#"{"kind":"confirm","id":"x","request":"r","routine":"slack.open","trigger":3,"expected":"no"}"#,
        ] {
            let qs = parse_questions(bad).unwrap();
            assert!(prepare(&routines, &qs).is_err(), "{bad}");
        }
        let dup = format!(
            "{}\n{}",
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"a"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"a"}"#
        );
        assert!(prepare(&routines, &parse_questions(&dup).unwrap()).is_err());
        assert!(matches!(
            parse_questions("{not json"),
            Err(BenchError::Parse { line: 1, .. })
        ));
    }

    #[test]
    fn seed_set_loads_and_is_well_formed() {
        let routines = parse_routines(SEED_ROUTINES).unwrap();
        for r in &routines {
            assert!(!r.negatives.is_empty(), "{} has no negative", r.id);
            assert!(!r.opposites.is_empty(), "{} has no opposite", r.id);
        }
        let raw = parse_questions(SEED_QUESTIONS).unwrap();
        let set = seed_set().unwrap();
        assert_eq!(raw.len(), set.len());
        assert!(set.len() >= 60, "only {} questions", set.len());
        let count = |k: DecideKind| set.iter().filter(|q| q.question.kind == k).count();
        assert!(count(DecideKind::Intent) >= 20);
        assert!(count(DecideKind::Slot) >= 10);
        assert!(count(DecideKind::Confirm) >= 15);
        for q in &set {
            assert!(q.expected < q.question.options.len(), "{}", q.id);
            assert!(q.question.options.len() >= 2 && q.question.options.len() <= 26);
        }
        // The set exercises the cases the specification names.
        let has = |pred: &dyn Fn(&LabeledQuestion) -> bool| raw.iter().any(pred);
        assert!(has(
            &|q| matches!(q, LabeledQuestion::Intent { expected, .. } if expected == EXPECT_NONE)
        ));
        assert!(has(
            &|q| matches!(q, LabeledQuestion::Intent { request, .. } if request.contains("don't"))
        ));
        assert!(has(
            &|q| matches!(q, LabeledQuestion::Confirm { request, routine, expected, .. }
            if routine == "slack.open" && request.contains("close") && expected == "no")
        ));
        assert!(has(
            &|q| matches!(q, LabeledQuestion::Slot { candidates, .. }
            if candidates.iter().filter(|c| c.starts_with("Jack")).count() >= 2)
        ));
    }

    #[test]
    fn harness_runs_end_to_end_on_the_fake() {
        let set = seed_set().unwrap();
        let r = run(
            &FakeDecider::new(),
            &set,
            "fake model, not a real measurement",
        );
        assert_eq!(r.overall.n, set.len());
        assert_eq!(r.errors, 0);
        assert!(r.latency.p95_ms >= r.latency.p50_ms);
        // The fake is a keyword heuristic, so it is not perfect; it must still
        // beat chance clearly, or the set or the fake is broken.
        assert!(r.overall.accuracy > 0.6, "{}", r.to_table());
    }
}
