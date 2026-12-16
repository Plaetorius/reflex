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
//!
//! Every run can be made twice: unrestricted, and restricted to the verb
//! frame of each question (amendment 2, see [`crate::frame`]). A question's
//! frame is the one whose verb or alias starts the request, written in the
//! data as `frame`; confirmation questions are never restricted. The
//! restricted run also reports how many options the frame removed and how
//! often the fallback to the unrestricted question fired.

use crate::frame::{
    decide_intent, decide_slot, intent_question_in, slot_question_in, Fallback, FramedIntent,
    FramedSlot, TypedCandidate,
};
use crate::question::{confirm_question, CONFIRM_YES};
use reflex_types::{
    AppId, CancelToken, DecideContext, DecideKind, DecideQuestion, DecisionModel, ObjectType,
    Route, Routine, RoutineId, Thresholds, VerbFrame,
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
/// The verb frames the seed set is labeled with: a copy of the frames that
/// ship in `reflex-match`, which this crate cannot depend on.
pub const SEED_FRAMES: &str = include_str!("../data/frames.json");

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
    /// The frame list is not valid JSON of the expected shape.
    #[error("frames: {0}")]
    Frames(serde_json::Error),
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
    /// The verb frame the routine belongs to, when it has one.
    #[serde(default)]
    pub verb: Option<String>,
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
            goal: None,
            verb: self.verb.clone(),
        }
    }
}

/// Parses a routine catalog: a JSON array of [`CatalogRoutine`].
pub fn parse_routines(json: &str) -> Result<Vec<Routine>, BenchError> {
    let list: Vec<CatalogRoutine> = serde_json::from_str(json).map_err(BenchError::Routines)?;
    Ok(list.iter().map(CatalogRoutine::to_routine).collect())
}

/// Parses a frame list: a JSON array of [`VerbFrame`].
pub fn parse_frames(json: &str) -> Result<Vec<VerbFrame>, BenchError> {
    serde_json::from_str(json).map_err(BenchError::Frames)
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
        /// The verb frame of the request's leading verb, if any.
        #[serde(default)]
        frame: Option<String>,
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
        /// The kind of object of each candidate, when known. Empty means
        /// unknown for every candidate.
        #[serde(default)]
        candidate_types: Vec<ObjectType>,
        /// Frontmost app.
        #[serde(default)]
        frontmost_app: Option<String>,
        /// Screen text.
        #[serde(default)]
        tree_text: Option<String>,
        /// Why this case is in the set.
        #[serde(default)]
        note: Option<String>,
        /// The verb frame of the request's leading verb, if any.
        #[serde(default)]
        frame: Option<String>,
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
        /// The verb frame of the request's leading verb, if any.
        #[serde(default)]
        frame: Option<String>,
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
    /// The question under its verb frame, for intent and slot questions
    /// that have one. Option indexes of the answer are those of `question`.
    pub framed: Option<Framed>,
}

/// An intent or slot question built under its verb frame.
#[derive(Debug, Clone)]
pub enum Framed {
    /// An intent question.
    Intent(FramedIntent),
    /// A slot question.
    Slot(FramedSlot),
}

impl Framed {
    /// Options of the question asked first under the frame: the restricted
    /// one, or the unrestricted one when the frame kept nothing.
    pub fn first_options(&self) -> usize {
        match self {
            Framed::Intent(f) => f
                .restricted
                .as_ref()
                .unwrap_or(&f.unrestricted)
                .question
                .options
                .len(),
            Framed::Slot(f) => f
                .restricted
                .as_ref()
                .unwrap_or(&f.unrestricted)
                .options
                .len(),
        }
    }

    /// True when the frame removed at least one option.
    pub fn narrowed(&self) -> bool {
        match self {
            Framed::Intent(f) => f.restricted.as_ref() != Some(&f.unrestricted),
            Framed::Slot(f) => f.restricted.as_ref() != Some(&f.unrestricted),
        }
    }

    /// True when the frame removed the option at `expected` (an index into
    /// the unrestricted options). "None of these" is never removed.
    pub fn hides(&self, expected: usize) -> bool {
        match self {
            Framed::Intent(f) => match f.unrestricted.routine_at(expected) {
                None => false,
                Some(id) => !f
                    .restricted
                    .as_ref()
                    .is_some_and(|r| r.routine_ids.contains(id)),
            },
            Framed::Slot(f) => !f.kept.contains(&expected),
        }
    }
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
/// each has a valid expected option. A question's `frame` must name one of
/// `frames` by its verb.
pub fn prepare(
    routines: &[Routine],
    frames: &[VerbFrame],
    questions: &[LabeledQuestion],
) -> Result<Vec<PreparedQuestion>, BenchError> {
    let by_id: BTreeMap<&str, &Routine> = routines.iter().map(|r| (r.id.as_str(), r)).collect();
    let frame_of = |id: &str, name: &Option<String>| -> Result<Option<&VerbFrame>, BenchError> {
        name.as_ref()
            .map(|n| {
                frames
                    .iter()
                    .find(|f| &f.verb == n)
                    .ok_or_else(|| BenchError::Invalid {
                        id: id.to_owned(),
                        message: format!("unknown frame {n:?}"),
                    })
            })
            .transpose()
    };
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
                frame,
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
                let fi = intent_question_in(
                    request,
                    &rs,
                    frame_of(id, frame)?,
                    &ctx(frontmost_app, tree_text),
                );
                let iq = fi.unrestricted.clone();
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
                    framed: frame.is_some().then_some(Framed::Intent(fi)),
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
                frame,
                candidate_types,
                ..
            } => {
                if !candidate_types.is_empty() && candidate_types.len() != candidates.len() {
                    return Err(invalid(
                        id,
                        "candidate_types and candidates differ in length".into(),
                    ));
                }
                let typed: Vec<TypedCandidate> = candidates
                    .iter()
                    .enumerate()
                    .map(|(i, c)| TypedCandidate {
                        text: c.clone(),
                        object: candidate_types.get(i).copied(),
                    })
                    .collect();
                let fs = slot_question_in(
                    request,
                    slot,
                    &typed,
                    frame_of(id, frame)?,
                    &ctx(frontmost_app, tree_text),
                );
                let question = fs.unrestricted.clone();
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
                    framed: frame.is_some().then_some(Framed::Slot(fs)),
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
                    framed: None,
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
        &parse_frames(SEED_FRAMES)?,
        &parse_questions(SEED_QUESTIONS)?,
    )
}

fn read(path: &Path) -> Result<String, BenchError> {
    std::fs::read_to_string(path).map_err(|source| BenchError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Loads and prepares a set from a routine catalog, a frame list and a
/// JSONL file. With no frame list, the seed frames are used.
pub fn load_set(
    routines: &Path,
    frames: Option<&Path>,
    questions: &Path,
) -> Result<Vec<PreparedQuestion>, BenchError> {
    let frames = match frames {
        Some(p) => parse_frames(&read(p)?)?,
        None => parse_frames(SEED_FRAMES)?,
    };
    prepare(
        &parse_routines(&read(routines)?)?,
        &frames,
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
    /// How the questions were asked.
    #[serde(default)]
    pub mode: RunMode,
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
    /// Latency per kind: prompts differ in length by kind.
    #[serde(default)]
    pub latency_per_kind: BTreeMap<String, Latency>,
    /// Model load time in milliseconds, when the caller measured it.
    #[serde(default)]
    pub load_ms: Option<f64>,
    /// Time to check the model file's SHA-256 before loading, in
    /// milliseconds, when the run loaded a pinned model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_ms: Option<f64>,
    /// What a confidence floor does to the answers: how many questions
    /// would be answered locally and how many go to tier 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstention: Option<Abstention>,
    /// Untimed warm-up calls made before the run, and their total time in
    /// milliseconds (the first call pays one-off GPU setup).
    #[serde(default)]
    pub warmup: Option<Warmup>,
    /// Questions in the set (before `--repeat`).
    #[serde(default)]
    pub set_size: usize,
    /// The command that produced the report, when the caller records it.
    /// Never holds an absolute path: see [`display_path`].
    #[serde(default)]
    pub command: Option<String>,
    /// The model weights: file name, Hugging Face repository and revision,
    /// when the caller knows them. Never a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<Weights>,
    /// The questions missed.
    pub misses: Vec<Miss>,
    /// In a restricted run, what the frame did, per kind (`intent`,
    /// `slot`). Empty otherwise.
    #[serde(default)]
    pub restriction: BTreeMap<String, RestrictionStats>,
    /// The restricted run of the same model and set, when both were run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restricted: Option<Box<BenchReport>>,
}

/// Answers against a confidence floor, as tier 2 reads them in the app
/// ([`crate::read_intent`] and friends): an answer counts only at or above
/// the floor, and an intent answer of "none of these" is an abstention.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Abstention {
    /// The floor.
    pub floor: f32,
    /// Questions answered locally, of all questions (errors included).
    pub answered: Rate,
    /// Correct answers among those answered locally.
    pub answered_correct: Tally,
    /// Intent questions labeled "none of these" that abstained, of all such
    /// questions: tier 2 handing a request it must not take to tier 3.
    pub abstained_on_none: Rate,
}

/// Which weights a run used, without saying where they are on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weights {
    /// File name only.
    pub file: String,
    /// Hugging Face repository id, when known.
    #[serde(default)]
    pub repo: Option<String>,
    /// Repository revision (commit), when known.
    #[serde(default)]
    pub revision: Option<String>,
}

/// A path as it may appear in a report or a log: under the home directory
/// it is written from `~`; any other absolute path is cut to its file name.
/// Relative paths are kept. Reports are committed to a public repository,
/// and an absolute path carries the account name.
pub fn display_path(path: &str, home: Option<&str>) -> String {
    let home = home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty());
    if let Some(h) = home {
        if path == h {
            return "~".into();
        }
        if let Some(rest) = path.strip_prefix(h).filter(|r| r.starts_with('/')) {
            return format!("~{rest}");
        }
    }
    if Path::new(path).is_absolute() {
        return Path::new(path)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    path.to_owned()
}

/// `text` with every occurrence of the home directory written as `~`, for
/// messages that embed a path.
pub fn redact_home(text: &str, home: Option<&str>) -> String {
    match home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    {
        Some(h) => text.replace(h, "~"),
        None => text.to_owned(),
    }
}

/// Untimed warm-up calls.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Warmup {
    /// Calls made.
    pub calls: usize,
    /// Total time of those calls, in milliseconds.
    pub total_ms: f64,
}

/// Makes `calls` untimed calls with the first questions of `set`, so that
/// one-off setup (Metal pipeline compilation, page faults on mapped
/// weights) is not counted in the run's percentiles.
pub fn warm_up(model: &dyn DecisionModel, set: &[PreparedQuestion], calls: usize) -> Warmup {
    let start = Instant::now();
    let mut made = 0;
    let calls = if set.is_empty() { 0 } else { calls };
    for pq in set.iter().cycle().take(calls) {
        let _ = model.decide(&pq.question, &CancelToken::new());
        made += 1;
    }
    Warmup {
        calls: made,
        total_ms: start.elapsed().as_secs_f64() * 1000.0,
    }
}

fn latency_of(mut times: Vec<f64>) -> Latency {
    times.sort_by(f64::total_cmp);
    Latency {
        p50_ms: percentile(&times, 50.0),
        p95_ms: percentile(&times, 95.0),
        max_ms: times.last().copied().unwrap_or(0.0),
    }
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

/// How a run asks its questions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// Every question over all its options.
    #[default]
    Unrestricted,
    /// Intent and slot questions with a frame are restricted to it, with the
    /// fallback of [`crate::frame`]. Confirmation questions are unchanged.
    Restricted,
}

/// What the verb-frame restriction did, for one kind of question.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RestrictionStats {
    /// Questions of this kind with a frame.
    pub framed: usize,
    /// Of those, questions where the frame removed at least one option.
    pub narrowed: usize,
    /// Mean options of the unrestricted question, over framed questions.
    pub mean_options_unrestricted: f64,
    /// Mean options of the first question asked under the frame (the
    /// restricted one, "none of these" included), over framed questions.
    pub mean_options_restricted: f64,
    /// Fallbacks because the frame kept no option.
    pub fallback_empty: usize,
    /// Fallbacks because the model answered "none of these" to the
    /// restricted question.
    pub fallback_none: usize,
    /// Fallbacks over framed questions.
    pub fallback_rate: Rate,
    /// Questions whose expected option the frame removed, and how many of
    /// them were still answered correctly thanks to the fallback.
    pub hidden: Rate,
    /// Model calls made for framed questions.
    pub model_calls: usize,
}

/// Runs every question once through `model`, unrestricted, and scores the
/// answers.
pub fn run(model: &dyn DecisionModel, set: &[PreparedQuestion], note: &str) -> BenchReport {
    run_mode(model, set, note, RunMode::Unrestricted)
}

/// Runs both modes and returns the unrestricted report with the restricted
/// one attached as [`BenchReport::restricted`].
pub fn run_both(model: &dyn DecisionModel, set: &[PreparedQuestion], note: &str) -> BenchReport {
    let mut r = run_mode(model, set, note, RunMode::Unrestricted);
    r.restricted = Some(Box::new(run_mode(model, set, note, RunMode::Restricted)));
    r
}

struct Outcome {
    chosen: Result<(usize, f32), String>,
    fallback: Option<Fallback>,
    calls: usize,
}

fn ask(model: &dyn DecisionModel, pq: &PreparedQuestion, mode: RunMode) -> Outcome {
    let cancel = CancelToken::new();
    let n = pq.question.options.len();
    let framed = match mode {
        RunMode::Restricted => pq.framed.as_ref(),
        RunMode::Unrestricted => None,
    };
    let answer = match framed {
        Some(Framed::Intent(f)) => decide_intent(model, f, &cancel),
        Some(Framed::Slot(f)) => decide_slot(model, f, &cancel),
        None => {
            let chosen = match model.decide(&pq.question, &cancel) {
                Ok(a) if a.probs.len() == n => {
                    a.best().ok_or_else(|| "error: no answer".to_owned())
                }
                Ok(a) => Err(format!("error: {} probabilities", a.probs.len())),
                Err(e) => Err(format!("error: {e}")),
            };
            return Outcome {
                chosen,
                fallback: None,
                calls: 1,
            };
        }
    };
    match answer {
        Ok(a) => Outcome {
            chosen: Ok((a.option, a.prob)),
            fallback: a.fallback,
            calls: a.calls,
        },
        Err(e) => Outcome {
            chosen: Err(format!("error: {e}")),
            fallback: None,
            calls: 1,
        },
    }
}

/// Runs every question once through `model` in `mode` and scores the
/// answers. Latency is that of the whole decision, fallback included.
/// Abstention is measured at [`crate::DEFAULT_MIN_CONFIDENCE`].
pub fn run_mode(
    model: &dyn DecisionModel,
    set: &[PreparedQuestion],
    note: &str,
    mode: RunMode,
) -> BenchReport {
    run_mode_at(model, set, note, mode, crate::DEFAULT_MIN_CONFIDENCE)
}

/// [`run_mode`] with abstention measured at `floor`.
pub fn run_mode_at(
    model: &dyn DecisionModel,
    set: &[PreparedQuestion],
    note: &str,
    mode: RunMode,
    floor: f32,
) -> BenchReport {
    let mut overall = Tally::default();
    let mut per_kind: BTreeMap<String, Tally> = BTreeMap::new();
    let mut wrong_fire = Rate::default();
    let mut false_yes = Rate::default();
    let mut errors = 0;
    let mut times = Vec::with_capacity(set.len());
    let mut kind_times: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut misses = Vec::new();
    let mut restriction: BTreeMap<String, RestrictionStats> = BTreeMap::new();
    let mut abstention = Abstention {
        floor,
        ..Abstention::default()
    };

    for pq in set {
        let kind = pq.question.kind;
        let start = Instant::now();
        let outcome = ask(model, pq, mode);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        times.push(ms);
        kind_times
            .entry(kind_key(kind).to_owned())
            .or_default()
            .push(ms);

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
        let correct = matches!(outcome.chosen, Ok((c, _)) if c == pq.expected);

        abstention.answered.n += 1;
        let is_none = |c: usize| kind == DecideKind::Intent && pq.option_routines[c].is_none();
        let answered = matches!(outcome.chosen, Ok((c, p)) if p >= floor && !is_none(c));
        if answered {
            abstention.answered.count += 1;
            abstention.answered_correct.n += 1;
            abstention.answered_correct.correct += usize::from(correct);
        }
        if is_none(pq.expected) {
            abstention.abstained_on_none.n += 1;
            abstention.abstained_on_none.count += usize::from(!answered);
        }

        if let (RunMode::Restricted, Some(f)) = (mode, &pq.framed) {
            let st = restriction.entry(kind_key(kind).to_owned()).or_default();
            st.framed += 1;
            st.narrowed += usize::from(f.narrowed());
            st.mean_options_unrestricted += pq.question.options.len() as f64;
            st.mean_options_restricted += f.first_options() as f64;
            match outcome.fallback {
                Some(Fallback::EmptyRestriction) => st.fallback_empty += 1,
                Some(Fallback::AnsweredNone) => st.fallback_none += 1,
                None => {}
            }
            if f.hides(pq.expected) {
                st.hidden.n += 1;
                st.hidden.count += usize::from(correct);
            }
            st.model_calls += outcome.calls;
        }

        let (chosen, prob) = match outcome.chosen {
            Ok(c) => c,
            Err(got) => {
                errors += 1;
                misses.push(Miss {
                    id: pq.id.clone(),
                    kind,
                    expected: expected_text,
                    got,
                    prob: None,
                });
                continue;
            }
        };
        if correct {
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
    abstention.answered.rate = ratio(abstention.answered.count, abstention.answered.n);
    abstention.answered_correct.accuracy = ratio(
        abstention.answered_correct.correct,
        abstention.answered_correct.n,
    );
    abstention.abstained_on_none.rate = ratio(
        abstention.abstained_on_none.count,
        abstention.abstained_on_none.n,
    );
    for st in restriction.values_mut() {
        let n = st.framed.max(1) as f64;
        st.mean_options_unrestricted /= n;
        st.mean_options_restricted /= n;
        st.fallback_rate = Rate {
            count: st.fallback_empty + st.fallback_none,
            n: st.framed,
            rate: ratio(st.fallback_empty + st.fallback_none, st.framed),
        };
        st.hidden.rate = ratio(st.hidden.count, st.hidden.n);
    }
    BenchReport {
        model: model.name().to_owned(),
        note: note.to_owned(),
        mode,
        overall,
        per_kind,
        wrong_fire,
        false_yes,
        errors,
        latency: latency_of(times),
        latency_per_kind: kind_times
            .into_iter()
            .map(|(k, v)| (k, latency_of(v)))
            .collect(),
        restriction,
        load_ms: None,
        verify_ms: None,
        abstention: Some(abstention),
        warmup: None,
        set_size: set.len(),
        command: None,
        weights: None,
        misses,
        restricted: None,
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
        let mode = match self.mode {
            RunMode::Unrestricted => "unrestricted",
            RunMode::Restricted => "restricted to the verb frame",
        };
        s.push_str(&format!("mode:  {mode}\n"));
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
        if let Some(a) = &self.abstention {
            s.push_str(&format!(
                "floor {:.2}     answered locally {}/{} ({:.1}%), correct {:.1}% of those; \
                 \"none\" questions sent on {}/{}\n",
                a.floor,
                a.answered.count,
                a.answered.n,
                a.answered.rate * 100.0,
                a.answered_correct.accuracy * 100.0,
                a.abstained_on_none.count,
                a.abstained_on_none.n
            ));
        }
        s.push_str(&format!(
            "latency ms     p50 {:.3}  p95 {:.3}  max {:.3}\n",
            self.latency.p50_ms, self.latency.p95_ms, self.latency.max_ms
        ));
        for (k, l) in &self.latency_per_kind {
            s.push_str(&format!(
                "  {:<12} p50 {:.3}  p95 {:.3}  max {:.3}\n",
                k, l.p50_ms, l.p95_ms, l.max_ms
            ));
        }
        for (k, r) in &self.restriction {
            s.push_str(&format!(
                "frame {:<8} framed {} narrowed {} options {:.2} -> {:.2}  fallbacks {} \
                 (empty {}, none {})  hidden {} recovered {}  model calls {}\n",
                k,
                r.framed,
                r.narrowed,
                r.mean_options_unrestricted,
                r.mean_options_restricted,
                r.fallback_rate.count,
                r.fallback_empty,
                r.fallback_none,
                r.hidden.n,
                r.hidden.count,
                r.model_calls
            ));
        }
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
        if let Some(r) = &self.restricted {
            s.push('\n');
            s.push_str(&r.to_table());
            s.push_str(&self.comparison(r));
        }
        s
    }

    /// Side-by-side summary of this run and `other`.
    fn comparison(&self, other: &BenchReport) -> String {
        let pct = |t: Option<&Tally>| {
            t.map(|t| format!("{:.1}%", t.accuracy * 100.0))
                .unwrap_or_else(|| "-".into())
        };
        let mut s = format!("\n{:<22} {:>14} {:>14}\n", "", "unrestricted", "restricted");
        let mut row = |name: &str, a: String, b: String| {
            s.push_str(&format!("{name:<22} {a:>14} {b:>14}\n"));
        };
        row(
            "accuracy",
            pct(Some(&self.overall)),
            pct(Some(&other.overall)),
        );
        for k in ["intent", "slot", "confirm"] {
            row(
                &format!("accuracy {k}"),
                pct(self.per_kind.get(k)),
                pct(other.per_kind.get(k)),
            );
        }
        let rate = |r: &Rate| format!("{}/{}", r.count, r.n);
        row(
            "wrong fires",
            rate(&self.wrong_fire),
            rate(&other.wrong_fire),
        );
        row("false yes", rate(&self.false_yes), rate(&other.false_yes));
        let ms = |v: f64| format!("{v:.1} ms");
        row(
            "latency p50",
            ms(self.latency.p50_ms),
            ms(other.latency.p50_ms),
        );
        row(
            "latency p95",
            ms(self.latency.p95_ms),
            ms(other.latency.p95_ms),
        );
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
            &parse_frames(SEED_FRAMES).unwrap(),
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
            for (k, la) in &a.latency_per_kind {
                let lb = &b.latency_per_kind[k];
                assert!((la.p50_ms - lb.p50_ms).abs() < 1e-9);
                assert!((la.p95_ms - lb.p95_ms).abs() < 1e-9);
            }
            let mut a = a.clone();
            a.latency = b.latency.clone();
            a.latency_per_kind = b.latency_per_kind.clone();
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
    fn warm_up_and_per_kind_latency() {
        let set = tiny();
        let w = warm_up(&FakeDecider::new(), &set, 7);
        assert_eq!(w.calls, 7);
        assert_eq!(warm_up(&FakeDecider::new(), &[], 3).calls, 0);
        let r = run(&FakeDecider::new(), &set, "");
        assert_eq!(r.set_size, 5);
        assert_eq!(
            r.latency_per_kind.keys().collect::<Vec<_>>(),
            vec!["confirm", "intent", "slot"]
        );
        assert!(r.load_ms.is_none() && r.warmup.is_none() && r.command.is_none());
    }

    #[test]
    fn paths_are_shown_without_the_account() {
        let home = Some("/home/someone");
        assert_eq!(display_path("/home/someone/m/a.gguf", home), "~/m/a.gguf");
        assert_eq!(display_path("/home/someone", home), "~");
        assert_eq!(display_path("/home/someone2/a.gguf", home), "a.gguf");
        assert_eq!(display_path("/tmp/x/a.gguf", None), "a.gguf");
        assert_eq!(display_path("results/a.json", home), "results/a.json");
        assert_eq!(
            redact_home("/home/someone/a.gguf: not found", home),
            "~/a.gguf: not found"
        );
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
        let frames = parse_frames(SEED_FRAMES).unwrap();
        for bad in [
            r#"{"kind":"intent","id":"x","request":"r","shortlist":["nope"],"expected":"none"}"#,
            r#"{"kind":"intent","id":"x","request":"r","shortlist":["slack.open"],"expected":"slack.close"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"c"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a"],"expected":"a"}"#,
            r#"{"kind":"confirm","id":"x","request":"r","routine":"slack.open","expected":"maybe"}"#,
            r#"{"kind":"confirm","id":"x","request":"r","routine":"slack.open","trigger":3,"expected":"no"}"#,
            r#"{"kind":"intent","id":"x","request":"r","shortlist":["slack.open"],"expected":"none","frame":"juggle"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"a","candidate_types":["app"]}"#,
        ] {
            let qs = parse_questions(bad).unwrap();
            assert!(prepare(&routines, &frames, &qs).is_err(), "{bad}");
        }
        let dup = format!(
            "{}\n{}",
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"a"}"#,
            r#"{"kind":"slot","id":"x","request":"r","slot":"p","candidates":["a","b"],"expected":"a"}"#
        );
        assert!(prepare(&routines, &frames, &parse_questions(&dup).unwrap()).is_err());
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
        assert!(set.len() >= 300, "only {} questions", set.len());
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
        // Every routine of a frame names a known frame, and the frame data
        // covers the verbs the specification requires.
        let frames = parse_frames(SEED_FRAMES).unwrap();
        for v in [
            "open",
            "show",
            "switch to",
            "close",
            "quit",
            "search",
            "find",
            "play",
            "pause",
            "type",
            "message",
            "send",
            "reply",
            "delete",
        ] {
            assert!(frames.iter().any(|f| f.verb == v), "{v}");
        }
        for r in &routines {
            if let Some(v) = &r.verb {
                assert!(frames.iter().any(|f| &f.verb == v), "{}: {v}", r.id);
            }
        }
        // Some slot questions mix object types, so the frame narrows them.
        assert!(set
            .iter()
            .filter(|q| q.question.kind == DecideKind::Slot)
            .any(|q| q.framed.as_ref().is_some_and(Framed::narrowed)));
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

    const FRAMED_ROUTINES: &str = r#"[
        {"id": "slack.open", "triggers": ["open slack"], "verb": "open"},
        {"id": "slack.close", "triggers": ["close slack"], "verb": "close"},
        {"id": "system.mute", "triggers": ["mute"]}
    ]"#;

    const FRAMED_QUESTIONS: &str = r##"
{"kind":"intent","id":"i1","request":"open slack","shortlist":["slack.close","slack.open","system.mute"],"expected":"slack.open","frame":"open"}
{"kind":"intent","id":"i2","request":"mute","shortlist":["slack.open","system.mute"],"expected":"system.mute"}
{"kind":"intent","id":"i3","request":"open slack","shortlist":["slack.close","system.mute"],"expected":"none","frame":"open"}
{"kind":"slot","id":"s1","request":"quit slack","slot":"object","candidates":["#slack","Slack"],"candidate_types":["conversation","app"],"expected":"Slack","frame":"quit"}
{"kind":"slot","id":"s2","request":"find the song","slot":"object","candidates":["song.mp3","song.txt"],"candidate_types":["media","file"],"expected":"song.mp3","frame":"find"}
{"kind":"confirm","id":"c1","request":"open slack","routine":"slack.open","expected":"yes","frame":"open"}
"##;

    fn framed_set() -> Vec<PreparedQuestion> {
        prepare(
            &parse_routines(FRAMED_ROUTINES).unwrap(),
            &parse_frames(SEED_FRAMES).unwrap(),
            &parse_questions(FRAMED_QUESTIONS).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn unrestricted_mode_ignores_frames() {
        let set = framed_set();
        let a = run(&first_option(), &set, "");
        assert_eq!(a.mode, RunMode::Unrestricted);
        assert!(a.restriction.is_empty());
        // First option everywhere: only s2 (song.mp3) and c1 (yes) are right.
        assert_eq!(a.overall.correct, 2, "{}", a.to_table());
    }

    #[test]
    fn restricted_mode_counts_options_fallbacks_and_hidden_answers() {
        let set = framed_set();
        // Always picks the first option: under the frame that is the right
        // routine for i1, "none" for i3 (empty restriction), Slack for s1,
        // and song.txt for s2, where the frame hid the answer and "none" was
        // not chosen.
        let r = run_mode(&first_option(), &set, "", RunMode::Restricted);
        assert_eq!(r.mode, RunMode::Restricted);
        let i = &r.restriction["intent"];
        assert_eq!((i.framed, i.narrowed), (2, 2));
        // i1: 4 options -> 2 (slack.open, none); i3: 3 -> 3 (empty, asked
        // unrestricted).
        assert!((i.mean_options_unrestricted - 3.5).abs() < 1e-9);
        assert!((i.mean_options_restricted - 2.5).abs() < 1e-9);
        assert_eq!((i.fallback_empty, i.fallback_none), (1, 0));
        assert_eq!(i.fallback_rate.count, 1);
        assert_eq!(i.model_calls, 2);
        let sl = &r.restriction["slot"];
        assert_eq!((sl.framed, sl.narrowed), (2, 2));
        assert_eq!((sl.hidden.n, sl.hidden.count), (1, 0));
        assert!(!r.restriction.contains_key("confirm"));
        // i1 right; i2 (no frame) picks slack.open: wrong; i3 falls back
        // and picks slack.close: wrong; s1 right; s2 wrong; c1 right.
        assert_eq!(r.overall.correct, 3, "{}", r.to_table());

        // A model that answers "none" whenever it is offered falls back and
        // recovers the hidden answer.
        let none_first = FakeDecider::from_fn(|q| {
            let n = q.options.len();
            let mut probs = vec![0.0; n];
            let none = q.options.iter().position(|o| o == crate::NONE_OF_THESE);
            probs[none.unwrap_or(0)] = 1.0;
            Ok(DecideAnswer { probs })
        });
        let r = run_mode(&none_first, &set, "", RunMode::Restricted);
        let sl = &r.restriction["slot"];
        assert_eq!(sl.fallback_none, 2);
        assert_eq!(sl.model_calls, 4);
        assert_eq!((sl.hidden.n, sl.hidden.count), (1, 1));
    }

    #[test]
    fn both_modes_are_reported_together() {
        let r = run_both(&FakeDecider::new(), &framed_set(), "");
        let back: BenchReport = serde_json::from_str(&r.to_json()).unwrap();
        let restricted = back.restricted.expect("restricted run in the JSON");
        assert_eq!(restricted.mode, RunMode::Restricted);
        assert!(!restricted.restriction.is_empty());
        let table = r.to_table();
        assert!(table.contains("unrestricted") && table.contains("restricted to the verb frame"));
        assert!(table.contains("accuracy intent"));
    }
}
