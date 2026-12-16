//! Request resolution on labeled text, through the real matcher
//! (`reflex-match`), configured as the app runs it: tier 1 only (the local
//! decision model is paused, D30), default [`MatchConfig`], no vocabulary
//! correction.
//!
//! Two corpora, both reused from `reflex-match`, neither copied:
//!
//! - **Matcher corpus**: `reflex_match::bench`'s routine catalog, entity
//!   cache and labeled utterances (hand-written, not a user's requests).
//!   Each utterance is fed as simulated transcript events
//!   ([`reflex_match::bench::simulate`]) and scored by
//!   [`reflex_match::bench::report`]. Scored twice: no app in front (a typed
//!   request) and the expected routine's app in front.
//! - **Misheard corpus**: `reflex_match::bench::MISHEARD` (short commands
//!   the speech model misheard, with what was meant), with its installed
//!   apps, `reflex_match::bench::MISHEARD_APPS` ([`misheard_apps`]). Scored as
//!   the test does: with Calendar in front, then with no app in front.
//!
//! Time to decision is the wall time of one `Matcher::on_event` call, on
//! this machine, per partial transcript and per final transcript. It
//! excludes speech recognition and the executor.

use reflex_match::bench::{self, LabeledUtterance, Report};
use reflex_match::{CandidateItem, Decision, Frames, MatchConfig, Matcher, StaticCandidates};
use reflex_store::{InstalledApp, SqliteStore, Startup};
use reflex_types::{AppId, Routine, Store, TranscriptUpdate};
use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;

/// Start of the first simulated utterance, Unix milliseconds.
const T0: u64 = 1_765_800_000_000;
/// Milliseconds between simulated words.
const STEP_MS: u64 = 40;

/// The matcher corpus scored once, with the per-call latencies.
#[derive(Debug, Clone, Serialize)]
pub struct CorpusRun {
    /// `none` or `expected`: which app was in front.
    pub front: String,
    /// The report `reflex_match::bench::report` builds. Its `failures`
    /// list is dropped from the results files.
    pub report: Report,
}

/// Which app is in front while an utterance is scored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    /// No app: a typed request.
    None,
    /// The app of the routine the label expects.
    Expected,
}

/// Runs the matcher corpus, tier 1 only. `utterances` replaces the shipped
/// labeled set when given (JSONL in the `reflex-match` format).
pub fn run_corpus(front: Front, utterances: Option<&str>) -> Result<CorpusRun, String> {
    let routines = bench::parse_routines(bench::ROUTINES).map_err(|e| e.to_string())?;
    let entities = bench::parse_entities(bench::ENTITIES).map_err(|e| e.to_string())?;
    let labels = bench::parse_utterances(utterances.unwrap_or(bench::UTTERANCES))
        .map_err(|e| e.to_string())?;
    let store = Arc::new(SqliteStore::open_in_memory().map_err(|e| e.to_string())?);
    for r in &routines {
        store
            .put_routine(r)
            .map_err(|e| format!("routine {}: {e}", r.id))?;
    }
    for e in &entities {
        store.put_entity(e).map_err(|e| e.to_string())?;
    }
    let all = store.all_routines(None).map_err(|e| e.to_string())?;
    let apps = bench::installed_apps();
    let store: Arc<dyn Store> = store;
    let mut matcher = Matcher::build(
        all,
        Some(store),
        Some(&apps),
        Frames::default(),
        MatchConfig::default(),
    )
    .map_err(|e| e.to_string())?;

    let front_for = |label: &LabeledUtterance| -> Option<AppId> {
        if front == Front::None {
            return None;
        }
        let id = label.expected.as_deref()?;
        routines
            .iter()
            .find(|r| r.id.as_str() == id)
            .and_then(|r| r.valid_for.as_ref())
            .map(|v| v.app.clone())
    };
    let mut runs = Vec::with_capacity(labels.len());
    let (mut partial_us, mut final_us) = (Vec::new(), Vec::new());
    let mut t0 = T0;
    for label in &labels {
        matcher.set_frontmost_app(front_for(label));
        let fed = feed_timed(&mut matcher, &label.text, t0)?;
        partial_us.extend(fed.partial_us);
        final_us.extend(fed.final_us);
        runs.push(fed.decisions);
        t0 += 10_000;
    }
    let mut report = bench::report(routines.len(), &labels, &runs, partial_us, final_us);
    report.failures.clear();
    Ok(CorpusRun {
        front: match front {
            Front::None => "none",
            Front::Expected => "expected",
        }
        .into(),
        report,
    })
}

/// What one simulated utterance produced.
struct Fed {
    /// Every decision, in order.
    decisions: Vec<Decision>,
    /// Matcher call durations per partial transcript, microseconds.
    partial_us: Vec<f64>,
    /// Matcher call durations per final transcript, microseconds.
    final_us: Vec<f64>,
}

/// Feeds one simulated utterance and times each matcher call.
fn feed_timed(m: &mut Matcher, text: &str, t0: u64) -> Result<Fed, String> {
    let mut fed = Fed {
        decisions: Vec::new(),
        partial_us: Vec::new(),
        final_us: Vec::new(),
    };
    for ev in bench::simulate(text, t0, STEP_MS) {
        let start = Instant::now();
        let out = m.on_event(&ev).map_err(|e| e.to_string())?;
        let us = start.elapsed().as_secs_f64() * 1e6;
        match ev.update {
            TranscriptUpdate::Partial(_) => fed.partial_us.push(us),
            TranscriptUpdate::Final(_) => fed.final_us.push(us),
            TranscriptUpdate::EndOfUtterance | TranscriptUpdate::Heard(_) => {}
        }
        fed.decisions.extend(out);
    }
    Ok(fed)
}

/// The misheard corpus: the apps its matcher knows and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misheard {
    /// Installed apps the corpus's matcher knows: `(name, bundle id)`.
    pub apps: Vec<(String, String)>,
    /// What was heard, and the routine meant (`None`: must match nothing).
    pub lines: Vec<(String, Option<String>)>,
}

/// The corpus: lines from `reflex_match::bench::MISHEARD`, apps from
/// [`misheard_apps`].
pub fn misheard() -> Result<Misheard, String> {
    let lines = bench::parse_misheard(bench::MISHEARD)
        .map_err(|e| format!("misheard corpus: {e}"))?
        .into_iter()
        .map(|l| (l.heard, l.meant))
        .collect();
    Ok(Misheard {
        apps: misheard_apps()?,
        lines,
    })
}

/// The installed apps of the misheard corpus's matcher:
/// `reflex_match::bench::MISHEARD_APPS`, as `(name, bundle id)`.
pub fn misheard_apps() -> Result<Vec<(String, String)>, String> {
    Ok(bench::parse_misheard_apps(bench::MISHEARD_APPS)
        .map_err(|e| format!("misheard apps: {e}"))?
        .into_iter()
        .map(|a| (a.name, a.bundle_id))
        .collect())
}

/// How the misheard lines ended with one app in front.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MisheardRun {
    /// The app in front, by bundle id, or `none`.
    pub front: String,
    /// Lines scored.
    pub lines: usize,
    /// Lines that mean a routine.
    pub meant_a_routine: usize,
    /// Of those, the meant routine fired and nothing else did.
    pub recovered: usize,
    /// Lines where nothing fired (an "ask" counts as nothing).
    pub nothing: usize,
    /// Lines where a routine other than the meant one fired. Must be 0.
    pub wrong: usize,
}

/// A matcher over the bundled maps and these installed apps, as the
/// misheard test builds it.
fn misheard_matcher(apps: &[(String, String)]) -> Result<Matcher, String> {
    let list: Vec<InstalledApp> = apps
        .iter()
        .map(|(n, b)| InstalledApp {
            name: n.clone(),
            bundle_id: b.clone(),
            path: std::path::PathBuf::from(format!("{n}.app")),
        })
        .collect();
    let store = Arc::new(SqliteStore::open_in_memory().map_err(|e| e.to_string())?);
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: list.clone(),
            verbose: false,
        })
        .map_err(|e| e.to_string())?;
    let routines: Vec<Routine> = store.all_routines(None).map_err(|e| e.to_string())?;
    let cands = StaticCandidates(
        list.iter()
            .map(|a| CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    Matcher::build(
        routines,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .map_err(|e| e.to_string())
}

/// Scores the misheard table with `front` in front.
pub fn run_misheard(table: &Misheard, front: Option<&str>) -> Result<MisheardRun, String> {
    let mut m = misheard_matcher(&table.apps)?;
    m.set_frontmost_app(front.map(AppId::from));
    let mut run = MisheardRun {
        front: front.unwrap_or("none").to_owned(),
        ..MisheardRun::default()
    };
    let mut t0 = T0;
    for (heard, meant) in &table.lines {
        let ds = feed_timed(&mut m, heard, t0)?.decisions;
        t0 += 10_000;
        let fired: Vec<&str> = ds
            .iter()
            .filter(|d| d.fires())
            .filter_map(|d| d.routine.as_ref().map(|r| r.as_str()))
            .collect();
        run.lines += 1;
        run.meant_a_routine += usize::from(meant.is_some());
        match fired.as_slice() {
            [] => run.nothing += 1,
            [one] if Some(*one) == meant.as_deref() => run.recovered += 1,
            _ => run.wrong += 1,
        }
    }
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_misheard_corpus_reads_whole() {
        let m = misheard().unwrap();
        assert!(m.lines.len() >= 38, "{}", m.lines.len());
        assert!(m.lines.iter().any(|(_, meant)| meant.is_none()));
        assert!(m.lines.iter().any(|(_, meant)| meant.is_some()));
        // Every app the lines' routines name by bundle id is installed.
        for (_, meant) in &m.lines {
            if let Some(id) = meant.as_deref() {
                if let Some(bundle) = id.strip_prefix("quit.").or(id.strip_prefix("open.")) {
                    assert!(
                        m.apps.iter().any(|(_, b)| b.eq_ignore_ascii_case(bundle)),
                        "{id}: app not in the list"
                    );
                }
            }
        }
    }

    #[test]
    fn the_misheard_apps_come_from_reflex_match() {
        let apps = misheard_apps().unwrap();
        assert!(!apps.is_empty());
        assert!(apps.iter().any(|(n, _)| n == "Calendar"));
    }
}
