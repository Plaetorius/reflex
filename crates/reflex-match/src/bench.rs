//! The H2 harness: a routine catalog, an entity cache and labeled
//! utterances, and the scoring of the matcher's decisions against the labels.
//!
//! The data lives in `data/`: `routines.json` (40 routines), `entities.json`
//! (the entity cache) and `utterances.jsonl` (labeled utterances). The set is
//! hand-written: its numbers say how the matcher behaves on the cases it was
//! written to probe, not how it does on real requests.
//!
//! Timing is not done here: the `reflex-match-bench` binary measures each
//! call and passes the durations in.

use crate::candidates::{CandidateItem, StaticCandidates};
use crate::decision::{Action, Decision};
use reflex_types::{Entity, Routine, SlotValue, Tier, TranscriptEvent, TranscriptUpdate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// The routine catalog shipped with the crate.
pub const ROUTINES: &str = include_str!("../data/routines.json");
/// The entity cache shipped with the crate.
pub const ENTITIES: &str = include_str!("../data/entities.json");
/// The labeled utterances shipped with the crate.
pub const UTTERANCES: &str = include_str!("../data/utterances.jsonl");
/// Invented mishearings of short commands (made up to exercise the sound
/// rules, not taken from anyone's speech), with what was
/// meant ([`parse_misheard`]).
pub const MISHEARD: &str = include_str!("../data/misheard.jsonl");
/// The installed apps the misheard corpus's matcher knows:
/// `data/misheard_apps.json`, read with [`parse_misheard_apps`].
pub const MISHEARD_APPS: &str = include_str!("../data/misheard_apps.json");

/// The benchmark data could not be read.
#[derive(Debug, Error)]
pub enum BenchError {
    /// Not valid JSON of the expected shape.
    #[error("{what}: {source}")]
    Json {
        /// Which file or line.
        what: String,
        /// The cause.
        source: serde_json::Error,
    },
}

/// The installed apps the benchmark assumes, with their bundle ids.
pub fn installed_apps() -> StaticCandidates {
    StaticCandidates(
        [
            ("Slack", "com.tinyspeck.slackmacgap"),
            ("Safari", "com.apple.Safari"),
            ("Finder", "com.apple.finder"),
            ("Mail", "com.apple.mail"),
            ("Calendar", "com.apple.iCal"),
            ("Music", "com.apple.Music"),
            ("Spotify", "com.spotify.client"),
            ("Zoom", "us.zoom.xos"),
            ("Notes", "com.apple.Notes"),
            ("Fixture", "dev.reflex.fixture"),
        ]
        .iter()
        .map(|(n, b)| CandidateItem::app(n, b))
        .collect(),
    )
}

#[derive(Deserialize)]
struct Catalog {
    routines: Vec<Routine>,
}

/// Parses `routines.json`: an object with a `note` and a `routines` array.
pub fn parse_routines(json: &str) -> Result<Vec<Routine>, BenchError> {
    serde_json::from_str::<Catalog>(json)
        .map(|c| c.routines)
        .map_err(|source| BenchError::Json {
            what: "routines".into(),
            source,
        })
}

/// Parses `entities.json`: an array of entities.
pub fn parse_entities(json: &str) -> Result<Vec<Entity>, BenchError> {
    serde_json::from_str(json).map_err(|source| BenchError::Json {
        what: "entities".into(),
        source,
    })
}

/// One labeled utterance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabeledUtterance {
    /// Unique id.
    pub id: String,
    /// What was said.
    pub text: String,
    /// The routine that should act, or `None` when none should.
    pub expected: Option<String>,
    /// Expected slot values by slot name: the entity name or the text,
    /// compared ignoring case. Only checked when the routine fires.
    #[serde(default)]
    pub slots: BTreeMap<String, String>,
    /// What the utterance probes: `exact`, `paraphrase`, `negation`,
    /// `opposite`, `near_miss`, `fuzzy`, `none`, `diverge`, `filler`,
    /// `shadow`, `ambiguous`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// A shadow routine that should be logged as "would have fired".
    #[serde(default)]
    pub shadow: Option<String>,
}

impl LabeledUtterance {
    /// True when the utterance carries the tag.
    pub fn has(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

/// Parses `utterances.jsonl`. Blank lines and lines starting with `//` are
/// skipped.
pub fn parse_utterances(jsonl: &str) -> Result<Vec<LabeledUtterance>, BenchError> {
    jsonl
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with("//"))
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|source| BenchError::Json {
                what: format!("utterance line {}", i + 1),
                source,
            })
        })
        .collect()
}

/// One line of the misheard corpus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MisheardLine {
    /// What the speech model wrote.
    pub heard: String,
    /// The routine meant, or `None` when the line must match nothing.
    pub meant: Option<String>,
}

/// Parses `misheard.jsonl`. Blank lines and lines starting with `//` are
/// skipped.
pub fn parse_misheard(jsonl: &str) -> Result<Vec<MisheardLine>, BenchError> {
    jsonl
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with("//"))
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|source| BenchError::Json {
                what: format!("misheard line {}", i + 1),
                source,
            })
        })
        .collect()
}

/// One installed app of the misheard corpus.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MisheardApp {
    /// Display name, as the system lists it.
    pub name: String,
    /// Bundle identifier.
    pub bundle_id: String,
}

#[derive(Deserialize)]
struct MisheardApps {
    apps: Vec<MisheardApp>,
}

/// Parses `misheard_apps.json`: an object with a `note` and an `apps`
/// array. An empty list is an error.
pub fn parse_misheard_apps(json: &str) -> Result<Vec<MisheardApp>, BenchError> {
    let parsed: MisheardApps = serde_json::from_str(json).map_err(|source| BenchError::Json {
        what: "misheard apps".into(),
        source,
    })?;
    if parsed.apps.is_empty() {
        return Err(BenchError::Json {
            what: "misheard apps".into(),
            source: serde::de::Error::custom("the list is empty"),
        });
    }
    Ok(parsed.apps)
}

/// The transcript events of a spoken utterance, simulated: one partial per
/// word (each the transcript so far), the whole text once more as a partial
/// (the speaker pausing), the end-of-utterance event and the final. Events
/// are `step_ms` apart from `t0`.
pub fn simulate(text: &str, t0: u64, step_ms: u64) -> Vec<TranscriptEvent> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut events = Vec::new();
    let mut t = t0;
    let mut push = |update| {
        events.push(TranscriptEvent {
            at_unix_ms: t,
            update,
        });
        t += step_ms;
    };
    for i in 1..=words.len() {
        push(TranscriptUpdate::Partial(words[..i].join(" ")));
    }
    if !words.is_empty() {
        push(TranscriptUpdate::Partial(words.join(" ")));
    }
    push(TranscriptUpdate::EndOfUtterance);
    push(TranscriptUpdate::Final(text.to_owned()));
    events
}

/// What one utterance produced, scored against its label.
#[derive(Debug, Clone, Serialize)]
pub struct Scored {
    /// The utterance id.
    pub id: String,
    /// The text.
    pub text: String,
    /// The expected routine.
    pub expected: Option<String>,
    /// The routine the matcher settled on (fired, confirmed or asked
    /// about), if any.
    pub got: Option<String>,
    /// The tier of the last decision.
    pub tier: Tier,
    /// Every routine that fired, early or late.
    pub fired: Vec<String>,
    /// True when `got` equals `expected`.
    pub correct: bool,
    /// True when a routine other than the expected one fired.
    pub wrong_fire: bool,
    /// True when such a wrong fire came from tier 1.
    pub tier1_wrong_fire: bool,
    /// True when the slots of a correct fire match the label, `None` when
    /// not checked.
    pub slots_ok: Option<bool>,
    /// True when the labeled shadow routine was logged.
    pub shadow_logged: Option<bool>,
    /// The last decision's explanation.
    pub explanation: String,
}

fn display(v: &SlotValue) -> &str {
    v.display()
}

/// Scores the decisions one utterance produced.
pub fn score(label: &LabeledUtterance, decisions: &[Decision]) -> Scored {
    let last = decisions.iter().rev().find(|d| d.is_primary());
    let fired: Vec<String> = decisions
        .iter()
        .filter(|d| d.action == Action::Fire)
        .filter_map(|d| d.routine.as_ref().map(|r| r.to_string()))
        .collect();
    let got = last.and_then(|d| match d.action {
        Action::Fire | Action::Confirmed | Action::Ask { .. } => {
            d.routine.as_ref().map(|r| r.to_string())
        }
        _ => None,
    });
    let wrong = |d: &&Decision| {
        d.action == Action::Fire
            && d.routine.as_ref().map(|r| r.as_str()) != label.expected.as_deref()
    };
    let wrong_fire = decisions.iter().any(|d| wrong(&d));
    let tier1_wrong_fire = decisions
        .iter()
        .filter(|d| d.tier == Tier::Reflex)
        .any(|d| wrong(&d));
    let correct = got == label.expected && !wrong_fire;
    let slots_ok = match last {
        Some(d)
            if correct
                && !label.slots.is_empty()
                && matches!(d.action, Action::Fire | Action::Confirmed) =>
        {
            Some(label.slots.iter().all(|(name, want)| {
                d.slots
                    .get(name)
                    .is_some_and(|v| display(v).eq_ignore_ascii_case(want))
            }))
        }
        _ => None,
    };
    let shadow_logged = label.shadow.as_ref().map(|s| {
        decisions
            .iter()
            .any(|d| d.would_have_fired.iter().any(|h| h.routine.as_str() == s))
    });
    Scored {
        id: label.id.clone(),
        text: label.text.clone(),
        expected: label.expected.clone(),
        got,
        tier: last.map_or(Tier::Reflex, |d| d.tier),
        fired,
        correct,
        wrong_fire,
        tier1_wrong_fire,
        slots_ok,
        shadow_logged,
        explanation: last.map(|d| d.explanation.clone()).unwrap_or_default(),
    }
}

/// A count over a denominator.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Ratio {
    /// Numerator.
    pub n: usize,
    /// Denominator.
    pub of: usize,
}

impl Ratio {
    /// The share, in percent. Zero when the denominator is zero.
    pub fn pct(&self) -> f64 {
        if self.of == 0 {
            0.0
        } else {
            100.0 * self.n as f64 / self.of as f64
        }
    }
}

impl std::fmt::Display for Ratio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.1}% ({}/{})", self.pct(), self.n, self.of)
    }
}

/// Latency summary, in microseconds.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Latency {
    /// Number of samples.
    pub samples: usize,
    /// Median.
    pub p50_us: f64,
    /// 95th percentile.
    pub p95_us: f64,
    /// Largest.
    pub max_us: f64,
}

/// The value at percentile `p` (0 to 100) of sorted samples, nearest rank.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

impl Latency {
    /// Summarizes samples in microseconds.
    pub fn of(mut samples: Vec<f64>) -> Self {
        samples.sort_by(f64::total_cmp);
        Latency {
            samples: samples.len(),
            p50_us: percentile(&samples, 50.0),
            p95_us: percentile(&samples, 95.0),
            max_us: samples.last().copied().unwrap_or(0.0),
        }
    }
}

/// The benchmark report.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Routines loaded.
    pub routines: usize,
    /// Utterances scored.
    pub utterances: usize,
    /// Utterances whose expected routine tier 1 settled on, over those that
    /// expect a routine.
    pub tier1_hit: Ratio,
    /// Same for tier 2 (on the decision model given to the run).
    pub tier2_hit: Ratio,
    /// Utterances where a routine other than the expected one fired, over
    /// all utterances. The H2 number.
    pub wrong_routine: Ratio,
    /// Same, counting only fires from tier 1.
    pub tier1_wrong_routine: Ratio,
    /// Wrong fires on utterances tagged `negation`. Must be 0.
    pub wrong_fire_on_negation: Ratio,
    /// Wrong fires on utterances tagged `opposite`.
    pub wrong_fire_on_opposite: Ratio,
    /// Utterances that expect no routine where none fired and none was
    /// settled on.
    pub none_correct: Ratio,
    /// Utterances whose settled routine equals the label.
    pub accuracy: Ratio,
    /// Correct fires whose slot values match the label.
    pub slots_correct: Ratio,
    /// Labeled shadow routines that were logged as "would have fired".
    pub shadow_logged: Ratio,
    /// Utterances that ended at tier 3.
    pub escalated: usize,
    /// Utterances committed at the end-of-utterance signal, before the
    /// final transcript.
    pub fired_early: usize,
    /// Corrections issued.
    pub corrections: usize,
    /// Tier 1 latency per partial transcript.
    pub partial_latency: Latency,
    /// Whole pipeline latency per final transcript (tier 2 included).
    pub final_latency: Latency,
    /// Every utterance that was not correct.
    pub failures: Vec<Scored>,
}

/// Builds the report. `partial_us` and `final_us` are the measured call
/// durations, in microseconds.
pub fn report(
    routines: usize,
    labels: &[LabeledUtterance],
    runs: &[Vec<Decision>],
    partial_us: Vec<f64>,
    final_us: Vec<f64>,
) -> Report {
    let mut r = Report {
        routines,
        utterances: labels.len(),
        tier1_hit: Ratio::default(),
        tier2_hit: Ratio::default(),
        wrong_routine: Ratio::default(),
        tier1_wrong_routine: Ratio::default(),
        wrong_fire_on_negation: Ratio::default(),
        wrong_fire_on_opposite: Ratio::default(),
        none_correct: Ratio::default(),
        accuracy: Ratio::default(),
        slots_correct: Ratio::default(),
        shadow_logged: Ratio::default(),
        escalated: 0,
        fired_early: 0,
        corrections: 0,
        partial_latency: Latency::of(partial_us),
        final_latency: Latency::of(final_us),
        failures: Vec::new(),
    };
    for (label, decisions) in labels.iter().zip(runs) {
        let s = score(label, decisions);
        let last = decisions.iter().rev().find(|d| d.is_primary());
        r.wrong_routine.of += 1;
        r.tier1_wrong_routine.of += 1;
        r.accuracy.of += 1;
        r.wrong_routine.n += usize::from(s.wrong_fire);
        r.tier1_wrong_routine.n += usize::from(s.tier1_wrong_fire);
        r.accuracy.n += usize::from(s.correct);
        if label.expected.is_some() {
            r.tier1_hit.of += 1;
            r.tier2_hit.of += 1;
            if s.correct {
                r.tier1_hit.n += usize::from(s.tier == Tier::Reflex);
                r.tier2_hit.n += usize::from(s.tier == Tier::Decide);
            }
        } else {
            r.none_correct.of += 1;
            r.none_correct.n += usize::from(s.correct);
        }
        if label.has("negation") {
            r.wrong_fire_on_negation.of += 1;
            r.wrong_fire_on_negation.n += usize::from(s.wrong_fire);
        }
        if label.has("opposite") {
            r.wrong_fire_on_opposite.of += 1;
            r.wrong_fire_on_opposite.n += usize::from(s.wrong_fire);
        }
        if let Some(ok) = s.slots_ok {
            r.slots_correct.of += 1;
            r.slots_correct.n += usize::from(ok);
        }
        if let Some(ok) = s.shadow_logged {
            r.shadow_logged.of += 1;
            r.shadow_logged.n += usize::from(ok);
        }
        if last.is_some_and(|d| d.tier == Tier::Plan) {
            r.escalated += 1;
        }
        if decisions
            .iter()
            .any(|d| d.fires() && d.stage == crate::decision::Stage::EndOfUtterance)
        {
            r.fired_early += 1;
        }
        r.corrections += decisions
            .iter()
            .filter(|d| matches!(d.action, Action::Correct { .. }))
            .count();
        if !s.correct || s.slots_ok == Some(false) || s.shadow_logged == Some(false) {
            r.failures.push(s);
        }
    }
    r
}

impl Report {
    /// The report as a plain-text table.
    pub fn to_table(&self) -> String {
        let mut t = String::new();
        t.push_str(&format!(
            "routines loaded              {}\nutterances                   {}\n",
            self.routines, self.utterances
        ));
        let rows = [
            ("tier 1 hit rate", self.tier1_hit),
            ("tier 2 hit rate", self.tier2_hit),
            ("wrong-routine rate (H2)", self.wrong_routine),
            ("  of which from tier 1", self.tier1_wrong_routine),
            ("wrong fire on negation", self.wrong_fire_on_negation),
            ("wrong fire on opposite", self.wrong_fire_on_opposite),
            ("none-correct rate", self.none_correct),
            ("accuracy", self.accuracy),
            ("slots correct", self.slots_correct),
            ("shadow logged", self.shadow_logged),
        ];
        for (name, v) in rows {
            t.push_str(&format!("{name:<29}{v}\n"));
        }
        t.push_str(&format!(
            "escalated to tier 3          {}\ncommitted at end of utterance {}\ncorrections                  {}\n",
            self.escalated, self.fired_early, self.corrections
        ));
        let lat = |name: &str, l: &Latency| {
            format!(
                "{name:<29}p50 {:.1} us  p95 {:.1} us  max {:.1} us  ({} calls)\n",
                l.p50_us, l.p95_us, l.max_us, l.samples
            )
        };
        t.push_str(&lat("tier 1 latency per partial", &self.partial_latency));
        t.push_str(&lat("pipeline latency per final", &self.final_latency));
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misheard_apps_parse_and_an_empty_list_is_refused() {
        let apps = parse_misheard_apps(MISHEARD_APPS).unwrap();
        assert_eq!(apps.len(), 11);
        assert!(apps.iter().any(|a| a.bundle_id == "com.googlecode.iterm2"));
        assert!(parse_misheard_apps(r#"{"note": "", "apps": []}"#).is_err());
        assert!(parse_misheard_apps(r#"{"apps": [{"name": "x"}]}"#).is_err());
    }

    #[test]
    fn shipped_data_parses() {
        let routines = parse_routines(ROUTINES).unwrap();
        assert_eq!(routines.len(), 40);
        for r in &routines {
            let fatal: Vec<_> = r.validate().into_iter().filter(|i| i.fatal).collect();
            assert!(fatal.is_empty(), "{}: {fatal:?}", r.id);
        }
        assert!(!parse_entities(ENTITIES).unwrap().is_empty());
        let utts = parse_utterances(UTTERANCES).unwrap();
        assert!(utts.len() >= 200, "{}", utts.len());
        let ids: std::collections::HashSet<&str> = routines.iter().map(|r| r.id.as_str()).collect();
        for u in &utts {
            for r in u.expected.iter().chain(&u.shadow) {
                assert!(ids.contains(r.as_str()), "{}: unknown routine {r}", u.id);
            }
        }
        let mut seen = std::collections::HashSet::new();
        assert!(
            utts.iter().all(|u| seen.insert(u.id.clone())),
            "duplicate id"
        );
    }

    #[test]
    fn simulated_events() {
        let ev = simulate("open slack", 1000, 10);
        assert_eq!(ev.len(), 5);
        assert_eq!(ev[0].update, TranscriptUpdate::Partial("open".into()));
        assert_eq!(ev[2].update, TranscriptUpdate::Partial("open slack".into()));
        assert_eq!(ev[3].update, TranscriptUpdate::EndOfUtterance);
        assert_eq!(ev[4].at_unix_ms, 1040);
    }

    #[test]
    fn percentiles() {
        let s = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&s, 50.0), 2.0);
        assert_eq!(percentile(&s, 95.0), 4.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
    }
}
