//! Practice mode (labeled voice samples) against the headless fixture
//! world, with a fake transcriber: the test hands the session each
//! transcript event. Nothing is matched, prepared or run during practice;
//! each press is labeled with the phrase shown; the list advances one take
//! per phrase; stopping restores normal behaviour.

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, ManualKillSwitch, MemoryRecorder};
use reflex_app::practice::PracticeState;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_types::{
    ActError, AppId, AudioClip, Confirmer, ExecMode, GateDecision, Transcriber, TranscriptEvent,
    TranscriptUpdate, UtteranceSound, VoiceError,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

/// Records hidden launches instead of launching anything.
#[derive(Default)]
struct Apps {
    launched: Mutex<Vec<AppId>>,
}

impl AppControl for Apps {
    fn is_running(&self, _app: &AppId) -> Result<bool, ActError> {
        Ok(false)
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.launched.lock().unwrap().push(app.clone());
        Ok(())
    }
    fn quit(&self, _app: &AppId) -> Result<(), ActError> {
        Ok(())
    }
}

/// A microphone that hears nothing by itself.
#[derive(Default)]
struct Mic {
    open: Mutex<Option<Sender<TranscriptEvent>>>,
    starts: AtomicUsize,
}

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        *self.open.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    labels: Arc<Mutex<Vec<Option<String>>>>,
    apps: Arc<Apps>,
}

const OPEN_MARIA: &str = "open the fixture conversation with maria garcia";

fn harness() -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let apps = Arc::new(Apps::default());
    let labels: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.apps = Some(apps.clone());
    parts.transcriber = Some(Arc::new(Mic::default()));
    let l = labels.clone();
    parts.keep_label = Some(Arc::new(move |x: Option<String>| l.lock().unwrap().push(x)));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        world,
        recorder,
        events,
        labels,
        apps,
    }
}

impl H {
    fn practice(&self) -> Vec<PracticeState> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Practice(p) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }
    fn last(&self) -> PracticeState {
        self.practice().last().cloned().expect("a practice state")
    }
    fn heard(&mut self, update: TranscriptUpdate) {
        self.session.handle(Input::Transcript(TranscriptEvent {
            at_unix_ms: 1,
            update,
        }));
    }
    /// One press whose transcript is `said`, as a held talk key gives it.
    fn press(&mut self, said: &str) {
        self.session.handle(Input::TalkDown);
        self.heard(TranscriptUpdate::Partial(said.into()));
        self.session.handle(Input::TalkUp);
        self.heard(TranscriptUpdate::EndOfUtterance);
        self.heard(TranscriptUpdate::Final(said.into()));
    }
}

#[test]
fn nothing_is_matched_or_run_during_practice_and_each_take_is_labeled() {
    let mut h = harness();
    h.session.handle(Input::PracticeStart);
    let first = h.last();
    assert!(
        first.active && first.index == 0 && first.total > 1,
        "{first:?}"
    );
    assert!(first.total <= reflex_app::practice::MAX_PRACTICE);
    let phrase = first.phrase.clone().unwrap();

    // A press that would normally open a conversation.
    h.press(OPEN_MARIA);
    assert!(h.world.action_log().is_empty(), "nothing executed");
    assert_eq!(h.world.open_conversation(), None);
    assert!(
        h.apps.launched.lock().unwrap().is_empty(),
        "nothing prepared"
    );
    assert!(h.recorder.requests().is_empty(), "no request record");
    assert!(h.recorder.records().is_empty());
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, UiEvent::Intended(_) | UiEvent::Step(_))),
        "nothing matched"
    );
    assert_eq!(
        h.labels.lock().unwrap().first(),
        Some(&Some(phrase.clone()))
    );

    // The list moved on; the take said what was heard.
    let after = h.last();
    assert_eq!(after.index, 1);
    assert_eq!(after.last_heard.as_deref(), Some(OPEN_MARIA));
    assert_eq!(
        after.last_ok,
        Some(reflex_app::practice::same_words(OPEN_MARIA, &phrase))
    );

    // The next phrase, read right.
    let second = after.phrase.clone().unwrap();
    h.press(&second.to_uppercase());
    let s = h.last();
    assert_eq!(s.index, 2);
    assert_eq!(s.last_ok, Some(true));
    assert_eq!(h.labels.lock().unwrap().last(), Some(&Some(second)));
}

#[test]
fn a_skip_moves_on_without_a_take_and_stop_restores_normal_behaviour() {
    let mut h = harness();
    h.session.handle(Input::PracticeStart);
    h.session.handle(Input::PracticeSkip);
    let s = h.last();
    assert_eq!(s.index, 1);
    assert_eq!(s.last_ok, None);
    assert!(
        h.labels.lock().unwrap().is_empty(),
        "a skipped phrase is not kept"
    );

    h.session.handle(Input::PracticeStop);
    let stopped = h.last();
    assert!(!stopped.active && stopped.phrase.is_none());
    assert_eq!(
        h.labels.lock().unwrap().last(),
        Some(&None),
        "keeping back to the setting"
    );

    // Normal again: the same press runs.
    h.press(OPEN_MARIA);
    assert_eq!(h.world.open_conversation().map(|c| c.id), Some("U3"));
    assert_eq!(h.recorder.requests().len(), 1);
}

#[test]
fn no_final_is_a_miss_and_the_list_is_the_same_each_time() {
    let mut h = harness();
    h.session.handle(Input::PracticeStart);
    let first = h.last();
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    h.session.handle(Input::TranscriptClosed(1));
    let s = h.last();
    assert_eq!(s.index, 1);
    assert_eq!(s.last_ok, Some(false));
    assert_eq!(s.last_heard, None);
    h.session.handle(Input::PracticeStop);

    let mut again = harness();
    again.session.handle(Input::PracticeStart);
    assert_eq!(again.last(), first, "deterministic order");
}

#[test]
fn the_list_ends_practice_when_every_phrase_had_its_take() {
    let mut h = harness();
    h.session.handle(Input::PracticeStart);
    let total = h.last().total;
    for _ in 0..total {
        h.session.handle(Input::PracticeSkip);
    }
    let end = h.last();
    assert!(!end.active && end.phrase.is_none() && end.index == total);
    assert_eq!(h.labels.lock().unwrap().last(), Some(&None));
    // Normal again.
    h.press(OPEN_MARIA);
    assert_eq!(h.recorder.requests().len(), 1);
}
