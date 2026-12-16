//! Short spoken commands: asking when unsure, the personal sound
//! exemplars, and the listening state while the release tail is captured.
//!
//! A press's final carries the recognizer's own part of the verdict
//! (`reflex_types::FinalInfo`: short, low confidence, audio length); a
//! press the final says was long is never asked about and waits for
//! nothing. The rest, the personal sound match, comes later through side
//! channels (`LocalTranscriber::wait_press_verdict`, `set_exemplars`,
//! `is_capturing`), which are not on the `Transcriber` trait;
//! they reach the session as closures in [`PressParts`], so tests use
//! fakes and the fixture world has none.
//!
//! Exemplars are vectors only (the encoder's pooled whole-clip vector of a
//! press, quantised): never audio, never text beyond the command's
//! normalised words. They are kept in one file in the support folder,
//! learned only from presses that ran and were not undone, or practice
//! takes heard right, and used only while `sound_match_enabled` is on.

use reflex_voice::exemplars::{ExemplarConfig, Exemplars, PressOutcome, PressVerdict};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Waits up to a timeout for the verdict of the press just finished
/// (`LocalTranscriber::wait_press_verdict`).
pub type VerdictSource = Arc<dyn Fn(Duration) -> Option<PressVerdict> + Send + Sync>;

/// Whether the recognizer is still capturing audio (the release tail after
/// the talk key came up): `LocalTranscriber::is_capturing`.
pub type Capturing = Arc<dyn Fn() -> bool + Send + Sync>;

/// Gives the recognizer its exemplars (`None`: none):
/// `LocalTranscriber::set_exemplars`.
pub type ExemplarSink = Arc<dyn Fn(Option<Exemplars>) + Send + Sync>;

/// How long the session waits for a press's verdict at its final.
pub const VERDICT_WAIT: Duration = Duration::from_millis(150);

/// A press held less than this (milliseconds) is a short press: a fire the
/// matcher commits at the key's release waits for the final, where its
/// verdict is known. The recognizer's own short-press limit.
pub const SHORT_HOLD_MS: u64 = 1200;

/// The exemplar file in the support folder.
pub const EXEMPLAR_FILE: &str = "exemplars.bin";

/// The recognizer's side channels for short presses. Default: none.
#[derive(Clone, Default)]
pub struct PressParts {
    /// The press verdict; `None`: every press fires as before.
    pub verdict: Option<VerdictSource>,
    /// The capture state; `None`: the pill turns to working at release.
    pub capturing: Option<Capturing>,
    /// Where exemplars go; `None`: sound matching is unavailable.
    pub exemplars: Option<ExemplarSink>,
    /// The exemplar file; `None`: exemplars live for this run only.
    pub exemplar_file: Option<PathBuf>,
    /// Config `sound_match_enabled` (off by default).
    pub sound_match: bool,
}

/// The question asked before a short press heard with low confidence
/// fires: `Did you say “back”?`.
pub fn question(command: &str) -> String {
    format!("Did you say \u{201c}{}\u{201d}?", command.trim())
}

/// The words to ask about for `verdict` when it is a short press heard
/// with low confidence; `None`: fire as usual. `heard` is the final's text,
/// used when the verdict names no command.
pub fn unsure_of(verdict: &PressVerdict, heard: &str) -> Option<String> {
    use reflex_voice::exemplars::Confidence;
    if !verdict.short || verdict.confidence != Confidence::Low {
        return None;
    }
    let words = verdict
        .command
        .clone()
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| heard.trim().to_owned());
    (!words.is_empty()).then_some(words)
}

/// True when a press's final says it held at least the short-press limit
/// of audio: such a press is never asked about ([`unsure_of`] needs a
/// short press), so its verdict need not be waited for. False when the
/// final does not know the length (`audio_ms` 0).
pub fn long_by_final(info: &reflex_types::FinalInfo) -> bool {
    info.audio_ms > 0 && !info.short
}

/// The exemplars of this Mac, shared between the session and the threads
/// that wait for a press's vectors.
pub struct ExemplarBank {
    parts: PressParts,
    state: Mutex<BankState>,
}

#[derive(Default)]
struct BankState {
    on: bool,
    store: Option<Exemplars>,
    loaded: bool,
    /// The press the last exemplar came from, and the store before it,
    /// so an undo of that press takes its exemplar back.
    last: Option<(u64, Option<Exemplars>)>,
    /// Presses undone before their vectors arrived: never learned.
    undone: Vec<u64>,
}

/// Presses remembered as undone before their vectors arrived.
const UNDONE_KEPT: usize = 8;

impl ExemplarBank {
    /// A bank over `parts`, switched on when `parts.sound_match` is.
    pub fn new(parts: PressParts) -> Arc<Self> {
        let on = parts.sound_match;
        let bank = Arc::new(ExemplarBank {
            parts,
            state: Mutex::new(BankState::default()),
        });
        bank.set_enabled(on);
        bank
    }

    /// Whether sound matching is on and wired.
    pub fn enabled(&self) -> bool {
        self.parts.exemplars.is_some() && self.state.lock().map(|s| s.on).unwrap_or(false)
    }

    /// Switches sound matching on (the stored exemplars go to the
    /// recognizer) or off (the recognizer gets none; the file is kept).
    pub fn set_enabled(&self, on: bool) {
        let Some(sink) = &self.parts.exemplars else {
            return;
        };
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        st.on = on;
        if on && !st.loaded {
            st.loaded = true;
            st.store = self.read();
        }
        sink(if on { st.store.clone() } else { None });
    }

    /// Adds the vectors of press `press` (the session's request number) of
    /// `command` with `outcome` (refused unless the outcome accepts it),
    /// saves the file and gives the recognizer the new set. Nothing while
    /// sound matching is off, or when that press was already undone.
    pub fn learn(
        &self,
        command: &str,
        sound: &reflex_types::UtteranceSound,
        outcome: PressOutcome,
        press: u64,
    ) {
        let Some(sink) = &self.parts.exemplars else {
            return;
        };
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        if !st.on || sound.utterance.is_empty() || st.undone.contains(&press) {
            return;
        }
        let before = st.store.clone();
        // A store of another encoder is replaced: its vectors cannot be
        // compared with this one's.
        let fresh = || {
            Exemplars::new(
                &sound.encoder,
                sound.utterance.len(),
                ExemplarConfig::default(),
            )
        };
        let store = match st.store.take() {
            Some(s) if s.encoder() == sound.encoder => s,
            _ => fresh(),
        };
        let mut store = store;
        let added = store
            .add(
                command,
                &sound.encoder,
                &sound.utterance,
                outcome,
                reflex_types::now_unix_ms(),
            )
            .is_ok();
        if added {
            self.write(&store);
            sink(Some(store.clone()));
            st.last = Some((press, before));
        }
        st.store = Some(store);
    }

    /// The user undid one of `presses`: the exemplar the most recent of
    /// them added is taken back (the store as it was before it, saved and
    /// handed over), and one whose vectors are still on their way is never
    /// added. True when an exemplar was taken back.
    pub fn undo(&self, presses: &[u64]) -> bool {
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        for p in presses {
            if !st.undone.contains(p) {
                st.undone.push(*p);
            }
        }
        let over = st.undone.len().saturating_sub(UNDONE_KEPT);
        st.undone.drain(..over);
        let Some((press, before)) = st.last.take() else {
            return false;
        };
        if !presses.contains(&press) {
            st.last = Some((press, before));
            return false;
        }
        match &before {
            Some(b) => self.write(b),
            None => {
                if let Some(f) = &self.parts.exemplar_file {
                    let _ = std::fs::remove_file(f);
                }
            }
        }
        st.store = before;
        if let (Some(sink), true) = (&self.parts.exemplars, st.on) {
            sink(st.store.clone());
        }
        true
    }

    /// How many exemplars `command` has.
    pub fn count(&self, command: &str) -> usize {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.store.as_ref().map(|e| e.count(command)))
            .unwrap_or(0)
    }

    fn read(&self) -> Option<Exemplars> {
        let file = self.parts.exemplar_file.as_ref()?;
        let bytes = std::fs::read(file).ok()?;
        Exemplars::from_bytes(&bytes, ExemplarConfig::default()).ok()
    }

    fn write(&self, store: &Exemplars) {
        let Some(file) = &self.parts.exemplar_file else {
            return;
        };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("tmp");
        if std::fs::write(&tmp, store.to_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_voice::exemplars::{Confidence, VerdictSource as Source};

    fn verdict(short: bool, confidence: Confidence, command: Option<&str>) -> PressVerdict {
        PressVerdict {
            short,
            confidence,
            score_lead: None,
            sound_lead: None,
            source: Source::Score,
            command: command.map(str::to_owned),
            sound: None,
        }
    }

    #[test]
    fn only_a_short_press_heard_with_low_confidence_asks() {
        let v = verdict(true, Confidence::Low, Some("back"));
        assert_eq!(unsure_of(&v, "bach").as_deref(), Some("back"));
        assert_eq!(question("back"), "Did you say \u{201c}back\u{201d}?");
        assert!(unsure_of(&verdict(true, Confidence::High, Some("back")), "back").is_none());
        assert!(unsure_of(&verdict(false, Confidence::Low, Some("back")), "back").is_none());
        let none = verdict(true, Confidence::Low, None);
        assert_eq!(unsure_of(&none, " bach ").as_deref(), Some("bach"));
    }

    #[test]
    fn exemplars_are_learned_saved_and_reloaded_only_while_on() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(EXEMPLAR_FILE);
        let given: Arc<Mutex<Vec<Option<usize>>>> = Arc::default();
        let g = given.clone();
        let parts = PressParts {
            exemplars: Some(Arc::new(move |e: Option<Exemplars>| {
                g.lock().unwrap().push(e.map(|e| e.len()))
            })),
            exemplar_file: Some(file.clone()),
            ..PressParts::default()
        };
        let sound = reflex_types::UtteranceSound {
            encoder: "enc".into(),
            utterance: vec![0.5, 0.25, 0.1],
            words: Vec::new(),
        };
        let ok = PressOutcome {
            succeeded: true,
            ..PressOutcome::default()
        };
        let bank = ExemplarBank::new(parts.clone());
        bank.learn("back", &sound, ok, 1);
        assert_eq!(bank.count("back"), 0, "off: nothing learned");
        assert!(!file.exists());
        bank.set_enabled(true);
        bank.learn("back", &sound, ok, 2);
        let undone = PressOutcome { undone: true, ..ok };
        bank.learn("back", &sound, undone, 3);
        assert_eq!(bank.count("back"), 1);
        assert!(file.exists());
        bank.set_enabled(false);
        assert_eq!(given.lock().unwrap().last(), Some(&None));
        let again = ExemplarBank::new(PressParts {
            sound_match: true,
            ..parts
        });
        assert_eq!(again.count("back"), 1, "read back from the file");
    }

    #[test]
    fn an_undone_press_takes_its_exemplar_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(EXEMPLAR_FILE);
        let bank = ExemplarBank::new(PressParts {
            exemplars: Some(Arc::new(|_| {})),
            exemplar_file: Some(file.clone()),
            sound_match: true,
            ..PressParts::default()
        });
        let sound = reflex_types::UtteranceSound {
            encoder: "enc".into(),
            utterance: vec![0.5, 0.25, 0.1],
            words: Vec::new(),
        };
        let ok = PressOutcome {
            succeeded: true,
            ..PressOutcome::default()
        };
        bank.learn("back", &sound, ok, 1);
        bank.learn("back", &sound, ok, 2);
        assert_eq!(bank.count("back"), 2);
        // Another press undone: nothing taken back.
        assert!(!bank.undo(&[5]));
        assert_eq!(bank.count("back"), 2);
        assert!(bank.undo(&[2]));
        assert_eq!(bank.count("back"), 1, "only that press's exemplar");
        // Undone before its vectors arrived: never added.
        assert!(!bank.undo(&[3]));
        bank.learn("back", &sound, ok, 3);
        assert_eq!(bank.count("back"), 1);
        bank.learn("undo", &sound, ok, 4);
        assert!(bank.undo(&[4]));
        assert_eq!(bank.count("undo"), 0);
        assert!(file.exists());
    }
}
