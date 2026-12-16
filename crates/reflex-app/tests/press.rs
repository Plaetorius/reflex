//! Short spoken commands: a short press heard with low confidence asks
//! "Did you say …?" and runs only on a yes; sound exemplars (vectors only)
//! are learned while `sound_match_enabled` is on; the pill stays on
//! listening while the release tail is captured; the "Short commands"
//! practice set. Fake verdicts, a fake microphone and the headless fixture
//! world: nothing real is heard or touched.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::press::PressParts;
use reflex_app::settings::SessionSetting;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_types::{
    AudioClip, Confirmer, ExecMode, FinalInfo, GateDecision, Transcriber, TranscriptEvent,
    TranscriptUpdate, UtteranceSound, VoiceError,
};
use reflex_voice::exemplars::{Confidence, Exemplars, PressVerdict, VerdictSource};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Mic;

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

/// Answers every question with `yes`, and keeps the questions.
struct Answer {
    yes: AtomicBool,
    asked: Mutex<Vec<String>>,
}

impl Confirmer for Answer {
    fn confirm(&self, q: &str, _: &GateDecision) -> bool {
        self.asked.lock().unwrap().push(q.to_owned());
        self.yes.load(Ordering::SeqCst)
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    answer: Arc<Answer>,
}

fn verdict(confidence: Confidence) -> PressVerdict {
    PressVerdict {
        short: true,
        confidence,
        score_lead: Some(0.1),
        sound_lead: None,
        source: VerdictSource::Score,
        command: Some("mute fixture".into()),
        sound: None,
    }
}

fn harness(press: PressParts, yes: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes: AtomicBool::new(yes),
        asked: Mutex::new(Vec::new()),
    });
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        answer.clone(),
        recorder.clone(),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(Arc::new(Mic));
    parts.press = press;
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let session =
        Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
        answer,
    }
}

impl H {
    /// A short press: the words arrive as a partial while the key is held,
    /// so the matcher may commit at the release; then the final.
    fn press(&mut self, text: &str) {
        self.press_with(text, FinalInfo::default());
    }
    /// [`H::press`] with what the final says of the press.
    fn press_with(&mut self, text: &str, info: FinalInfo) {
        let ev = |u| {
            Input::Transcript(TranscriptEvent {
                at_unix_ms: 1,
                update: u,
            })
        };
        self.session.handle(Input::TalkDown);
        self.session
            .handle(ev(TranscriptUpdate::Partial(text.into())));
        self.session.handle(Input::TalkUp);
        self.session.handle(ev(TranscriptUpdate::EndOfUtterance));
        self.session.handle(ev(TranscriptUpdate::Final {
            text: text.into(),
            info,
        }));
    }
    fn delivered(&self) -> usize {
        self.world.action_log().len()
    }
    fn asked(&self) -> Vec<String> {
        self.answer.asked.lock().unwrap().clone()
    }
    fn statuses(&self) -> Vec<Status> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Status(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
}

fn with_verdict(confidence: Confidence) -> PressParts {
    PressParts {
        verdict: Some(Arc::new(move |_| Some(verdict(confidence)))),
        ..PressParts::default()
    }
}

const QUESTION: &str = "Did you say \u{201c}mute fixture\u{201d}?";

#[test]
fn an_unsure_short_press_asks_and_a_no_runs_nothing() {
    let mut h = harness(with_verdict(Confidence::Low), false);
    h.press("mute fixture");
    assert_eq!(h.asked(), vec![QUESTION.to_string()]);
    assert_eq!(h.delivered(), 0, "nothing ran before or after the no");
    let r = h.recorder.requests();
    assert_eq!(
        r.last().unwrap().outcome.as_deref(),
        Some(reflex_app::outcome::NOT_CONFIRMED)
    );
}

#[test]
fn an_unsure_short_press_runs_after_a_yes() {
    let mut h = harness(with_verdict(Confidence::Low), true);
    h.press("mute fixture");
    assert_eq!(h.asked(), vec![QUESTION.to_string()]);
    assert!(h.delivered() > 0);
    assert!(h.recorder.requests().last().unwrap().ok);
}

#[test]
fn a_sure_press_or_no_verdict_asks_nothing() {
    for press in [with_verdict(Confidence::High), PressParts::default()] {
        let mut h = harness(press, false);
        h.press("mute fixture");
        assert!(h.asked().is_empty(), "{:?}", h.asked());
        assert!(h.delivered() > 0);
    }
}

#[test]
fn a_press_its_final_says_was_long_is_not_asked_and_waits_for_no_verdict() {
    let waited = Arc::new(AtomicBool::new(false));
    let w = waited.clone();
    let press = PressParts {
        verdict: Some(Arc::new(move |_| {
            w.store(true, Ordering::SeqCst);
            Some(verdict(Confidence::Low))
        })),
        ..PressParts::default()
    };
    let mut h = harness(press, false);
    h.press_with(
        "mute fixture",
        FinalInfo {
            short: false,
            low_confidence: true,
            audio_ms: 1500,
        },
    );
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert!(
        !waited.load(Ordering::SeqCst),
        "the verdict was not waited for"
    );
    assert!(h.delivered() > 0);
    // A short one, or one whose length the final does not know, still
    // goes to the verdict.
    for info in [
        FinalInfo {
            short: true,
            low_confidence: true,
            audio_ms: 600,
        },
        FinalInfo::default(),
    ] {
        let mut h = harness(with_verdict(Confidence::Low), false);
        h.press_with("mute fixture", info);
        assert_eq!(h.asked(), vec![QUESTION.to_string()]);
    }
}

#[test]
fn the_pill_stays_on_listening_while_the_tail_is_captured() {
    let capturing = Arc::new(AtomicBool::new(true));
    let c = capturing.clone();
    let mut h = harness(
        PressParts {
            capturing: Some(Arc::new(move || c.load(Ordering::SeqCst))),
            ..PressParts::default()
        },
        true,
    );
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: 1,
        update: TranscriptUpdate::Partial("mute".into()),
    }));
    h.session.handle(Input::TalkUp);
    assert_eq!(h.statuses(), vec![Status::Listening], "no working yet");
    // The capture ends: the end of the utterance turns it to working.
    capturing.store(false, Ordering::SeqCst);
    h.session.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: 1,
        update: TranscriptUpdate::EndOfUtterance,
    }));
    assert_eq!(h.statuses(), vec![Status::Listening, Status::Working]);
}

#[test]
fn sound_exemplars_are_learned_only_while_the_setting_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(reflex_app::press::EXEMPLAR_FILE);
    let (tx, rx) = mpsc::channel::<Option<usize>>();
    let tx = Mutex::new(tx);
    let sound = UtteranceSound {
        encoder: "fake-encoder".into(),
        utterance: vec![0.3, 0.6, 0.1, 0.2],
        words: Vec::new(),
    };
    let press = PressParts {
        exemplars: Some(Arc::new(move |e: Option<Exemplars>| {
            let _ = tx.lock().unwrap().send(e.map(|e| e.count("mute fixture")));
        })),
        exemplar_file: Some(file.clone()),
        ..PressParts::default()
    };
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world,
        ExecMode::Drive,
        Arc::new(Answer {
            yes: AtomicBool::new(true),
            asked: Mutex::new(Vec::new()),
        }),
        recorder,
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(Arc::new(Mic));
    parts.press = press;
    let s = sound.clone();
    parts.sound_wait = Some(Arc::new(move |_| Some(s.clone())));
    let mut session = Session::new(parts, Arc::new(|_| {})).unwrap();
    let press = |session: &mut Session| {
        let ev = |u| {
            Input::Transcript(TranscriptEvent {
                at_unix_ms: 1,
                update: u,
            })
        };
        session.handle(Input::TalkDown);
        session.handle(Input::TalkUp);
        session.handle(ev(TranscriptUpdate::final_text("mute fixture")));
    };
    // Off (the default): the recognizer is told none, nothing is learned.
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
    press(&mut session);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    assert!(!file.exists());
    // On: the press's vectors become an exemplar, saved and handed over.
    session.handle(Input::Setting(SessionSetting::SoundMatch(true)));
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
    press(&mut session);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Some(1));
    assert!(file.exists());
    // Vectors only: no audio, and no words but the command's.
    let bytes = std::fs::read(&file).unwrap();
    assert!(bytes.len() < 256, "{}", bytes.len());
    // A second press, then undo: that press's exemplar is taken back.
    press(&mut session);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Some(2));
    session.handle(Input::Undo);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Some(1));
    // Off again: the recognizer gets none; the file stays.
    session.handle(Input::Setting(SessionSetting::SoundMatch(false)));
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
    assert!(file.exists());
}

#[test]
fn the_short_commands_set_asks_each_command_five_times_shuffled() {
    let mut h = harness(PressParts::default(), true);
    h.session.handle(Input::PracticeShortCommands);
    let state = h
        .events
        .lock()
        .unwrap()
        .iter()
        .find_map(|e| match e {
            UiEvent::Practice(p) => Some(p.clone()),
            _ => None,
        })
        .unwrap();
    let commands = reflex_store::short_commands();
    assert!(state.active);
    assert_eq!(
        state.total,
        commands.len() * reflex_app::practice::SHORT_ROUNDS
    );
    let list = reflex_app::practice::short_list(&commands, 7);
    for (_, triggers) in &commands {
        let n = list.iter().filter(|p| *p == &triggers[0]).count();
        assert_eq!(n, reflex_app::practice::SHORT_ROUNDS, "{}", triggers[0]);
    }
    assert!(list.windows(2).all(|w| w[0] != w[1]), "{list:?}");
    assert_ne!(list, reflex_app::practice::short_list(&commands, 8));
}
