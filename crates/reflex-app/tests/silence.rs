//! A press with no words: it never reaches the matcher's decisions or the
//! fallback, ends as `no_speech`, and shows a neutral "Didn't hear
//! anything" (an accidental tap shows nothing at all). An open question
//! stays open. A fake microphone and a scripted provider against the
//! headless fixture world: nothing real is heard or touched, no network.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::fallback::{stats_of, step_loop_planner};
use reflex_app::protocol::Out;
use reflex_app::session::{is_silent, TAP_MS};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::ScriptedProvider;
use reflex_types::{
    AudioClip, Confirmer, ExecMode, GateDecision, Transcriber, TranscriptEvent, TranscriptUpdate,
    UtteranceSound, VoiceError,
};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A microphone that hears nothing by itself.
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

struct Yes;
impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    provider: ScriptedProvider,
}

/// The fallback plans steps in the fixture, on a provider that is given
/// nothing to say: any call to it shows in its inputs.
fn harness() -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(Arc::new(Mic));
    let provider = ScriptedProvider::new();
    let store = parts.loader.store().unwrap();
    let planner = step_loop_planner(Arc::new(provider.clone()), Some(store));
    parts.plan_stats = Some(stats_of(&planner));
    parts.planner = Some(planner);
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let session =
        Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
        provider,
    }
}

impl H {
    /// A press held for `held`, whose final transcript is `text`.
    fn press(&mut self, text: &str, held: Duration) {
        let ev = |u| {
            Input::Transcript(TranscriptEvent {
                at_unix_ms: 1,
                update: u,
            })
        };
        self.events.lock().unwrap().clear();
        self.session.handle(Input::TalkDown);
        std::thread::sleep(held);
        self.session.handle(Input::TalkUp);
        self.session.handle(ev(TranscriptUpdate::EndOfUtterance));
        self.session
            .handle(ev(TranscriptUpdate::Final(text.into())));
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
    /// Nothing but statuses was shown: no intended outcome, notice, step
    /// or question.
    fn only_statuses(&self) -> bool {
        self.events
            .lock()
            .unwrap()
            .iter()
            .all(|e| matches!(e, UiEvent::Status(_)))
    }
}

const HELD: Duration = Duration::from_millis(TAP_MS + 100);

#[test]
fn a_silent_press_decides_nothing_plans_nothing_and_is_neutral() {
    let mut h = harness();
    h.press("", HELD);
    let r = h.recorder.requests();
    assert_eq!(r.len(), 1);
    assert_eq!(
        r[0].outcome.as_deref(),
        Some(reflex_app::outcome::NO_SPEECH)
    );
    assert!(r[0].routine.is_none());
    assert!(
        h.provider.inputs().is_empty(),
        "the planner was never called"
    );
    assert!(h.world.action_log().is_empty(), "nothing sent");
    assert_eq!(h.statuses().last(), Some(&Status::NothingHeard));
    assert!(
        !h.statuses().iter().any(|s| matches!(s, Status::Failed(_))),
        "never a failure: {:?}",
        h.statuses()
    );
    assert!(h.only_statuses(), "{:?}", h.events.lock().unwrap());
    assert_eq!(Status::NothingHeard.line(), "Didn't hear anything");
}

#[test]
fn the_neutral_status_on_the_wire() {
    let line = serde_json::to_value(Out::from(&Status::NothingHeard)).unwrap();
    assert_eq!(
        line,
        serde_json::json!({
            "type": "status",
            "state": "failed",
            "line": "Didn't hear anything",
            "dry_run": false,
            "reason": "no_speech"
        })
    );
}

#[test]
fn an_accidental_tap_shows_nothing() {
    let mut h = harness();
    h.press("", Duration::ZERO);
    let shown: Vec<Status> = h
        .statuses()
        .into_iter()
        .filter(|s| !matches!(s, Status::Listening | Status::Idle))
        .collect();
    assert!(shown.is_empty(), "{shown:?}");
    assert_eq!(h.statuses().last(), Some(&Status::Idle));
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some(reflex_app::outcome::NO_SPEECH)
    );
}

#[test]
fn punctuation_or_a_filler_alone_is_silence() {
    for text in [".", " ... ", "?!", "uh", "Um.", "uh, um"] {
        assert!(is_silent(text), "{text:?}");
        let mut h = harness();
        h.press(text, HELD);
        assert_eq!(h.statuses().last(), Some(&Status::NothingHeard), "{text:?}");
        assert!(h.provider.inputs().is_empty(), "{text:?}");
    }
    // A real word, even a short one, is a request.
    for text in ["back", "uh mute fixture", "no"] {
        assert!(!is_silent(text), "{text:?}");
    }
}

#[test]
fn a_silent_press_leaves_an_open_question_open() {
    let mut h = harness();
    // "open" asks which app; a silent press is not the answer.
    h.session.handle(Input::Typed("open".into()));
    let asked = h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Ask(_)));
    assert!(asked, "{:?}", h.events.lock().unwrap());
    h.press("", HELD);
    assert_eq!(h.statuses().last(), Some(&Status::NothingHeard));
    // The answer still lands on the question.
    h.session.handle(Input::Typed("fixture".into()));
    let r = h.recorder.requests();
    let last = r.last().unwrap();
    assert_eq!(
        last.request,
        "open fixture",
        "{:?}",
        h.events.lock().unwrap()
    );
}

#[test]
fn a_spoken_final_sends_the_words_heard_before_the_intended_outcome() {
    let mut h = harness();
    h.press("mute fixture", HELD);
    let order: Vec<String> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Heard { text, parts } => {
                assert!(parts.is_empty(), "nothing corrected");
                Some(format!("heard:{text}"))
            }
            UiEvent::Intended(t) => Some(format!("intended:{t}")),
            UiEvent::Status(s) if s.is_final() => Some(format!("status:{}", s.line())),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        vec!["heard:mute fixture", "intended:Mute Fixture", "status:"],
        "a success shows no text"
    );
}
