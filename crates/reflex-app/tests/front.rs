//! The recognizer's front-app phrases (see `reflex_app::front`), against the
//! headless fixture world, with a fake recognizer that records each list it
//! is given. Nothing here opens a microphone or touches a real app.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::front::{FrontPhrases, FrontSink, MAX_FRONT_PHRASES};
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session};
use reflex_store::InstalledApp;
use reflex_types::{
    AudioClip, Confirmer, ExecMode, GateDecision, Transcriber, TranscriptEvent, UtteranceSound,
    VoiceError,
};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ZORB: &str = "com.example.zorblax";
const SLACK: &str = "com.tinyspeck.slackmacgap";

struct No;

impl Confirmer for No {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        false
    }
}

/// A microphone that hears nothing by itself.
struct Mic;

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        let (tx, rx) = mpsc::channel();
        std::mem::forget(tx);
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

/// The lists the fake recognizer was given, in order.
type Given = Arc<Mutex<Vec<Vec<String>>>>;

fn recording() -> (FrontSink, Given) {
    let given: Given = Arc::default();
    let g = given.clone();
    (
        Arc::new(move |l: Vec<String>| g.lock().unwrap().push(l)),
        given,
    )
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    front: Arc<FrontPhrases>,
}

fn harness(sink: FrontSink) -> H {
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::DryRun,
        Arc::new(No),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    let installed = [("Zorblax", ZORB), ("Slack", SLACK)]
        .into_iter()
        .map(|(name, bundle)| InstalledApp {
            name: name.into(),
            bundle_id: bundle.into(),
            path: Default::default(),
        })
        .collect();
    parts.loader = Arc::new(FixtureLoader::new().unwrap().with_installed(installed));
    parts.transcriber = Some(Arc::new(Mic));
    let front = Arc::new(FrontPhrases::new(sink));
    parts.front_phrases = Some(front.clone());
    H {
        session: Session::new(parts, Arc::new(|_| {})).unwrap(),
        world,
        front,
    }
}

/// Waits until the recognizer was given a list `ok` accepts; returns it.
fn wait_for(given: &Given, ok: impl Fn(&[String]) -> bool) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(l) = given.lock().unwrap().last().filter(|l| ok(l)) {
            return l.clone();
        }
        assert!(
            Instant::now() < until,
            "never given: {:?}",
            given.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn has(list: &[String], p: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(p))
}

#[test]
fn an_activation_gives_that_apps_commands_best_first() {
    let (sink, given) = recording();
    let h = harness(sink);
    h.front.set_front(Some(ZORB));
    let list = wait_for(&given, |l| has(l, "quit zorblax"));
    assert_eq!(
        &list[..4],
        [
            "quit zorblax",
            "close zorblax",
            "switch to zorblax",
            "open zorblax"
        ],
        "{list:?}"
    );
    assert!(
        !has(&list, "launch zorblax") && !has(&list, "zorblax"),
        "{list:?}"
    );
    assert!(list.len() <= MAX_FRONT_PHRASES);
    assert!(list.iter().all(|p| !p.contains('{')), "{list:?}");
    // No other app's commands.
    assert!(!list.iter().any(|p| p.contains("slack")), "{list:?}");

    // An app with a hand-written map: its own commands and the generated
    // ones, by bundle id.
    h.front.set_front(Some(SLACK));
    let list = wait_for(&given, |l| has(l, "quit slack"));
    for p in ["close slack", "switch to slack", "open slack"] {
        assert!(has(&list, p), "{p}: {list:?}");
    }
    assert!(list.len() <= MAX_FRONT_PHRASES);
    // The same list twice is not sent again.
    let n = given.lock().unwrap().len();
    h.front.set_front(Some(SLACK));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(given.lock().unwrap().len(), n);
    // Reflex's own windows change nothing.
    h.front.set_front(Some("dev.reflex.app"));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(given.lock().unwrap().len(), n);
}

#[test]
fn the_front_app_read_at_a_request_sets_its_phrases_and_unknown_clears_them() {
    let (sink, given) = recording();
    let mut h = harness(sink);
    // The fixture is in front: its hand-written commands, by its map's id.
    h.session.handle(Input::Typed("mute fixture".into()));
    let list = wait_for(&given, |l| !l.is_empty());
    assert!(has(&list, "clear the fixture search"), "{list:?}");
    assert!(!has(&list, "quit zorblax"), "{list:?}");
    // Nothing known in front: cleared.
    h.world.set_frontmost(false);
    h.session
        .handle(Input::Typed("rearrange the zebra drawer".into()));
    wait_for(&given, |l| l.is_empty());
    // An activation with no bundle id: unknown, cleared.
    h.front.set_front(Some(ZORB));
    wait_for(&given, |l| has(l, "quit zorblax"));
    h.front.set_front(Some(""));
    wait_for(&given, |l| l.is_empty());
}

#[test]
fn practice_clears_them_and_stopping_gives_them_back() {
    let (sink, given) = recording();
    let mut h = harness(sink);
    h.front.set_front(Some(ZORB));
    wait_for(&given, |l| has(l, "quit zorblax"));
    h.session.handle(Input::PracticeStart);
    wait_for(&given, |l| l.is_empty());
    // An activation during practice sets nothing.
    h.front.set_front(Some(SLACK));
    std::thread::sleep(Duration::from_millis(50));
    assert!(given.lock().unwrap().last().unwrap().is_empty());
    // A press during practice sets nothing either.
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkCancel);
    std::thread::sleep(Duration::from_millis(50));
    assert!(given.lock().unwrap().last().unwrap().is_empty());
    h.session.handle(Input::PracticeStop);
    wait_for(&given, |l| has(l, "quit slack"));
}

#[test]
fn a_recognizer_that_never_returns_blocks_no_press() {
    // The fake recognizer hangs on every list.
    let (hang_tx, hang_rx) = mpsc::channel::<()>();
    let hang_rx = Mutex::new(hang_rx);
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let sink: FrontSink = Arc::new(move |_l: Vec<String>| {
        *c.lock().unwrap() += 1;
        let _ = hang_rx.lock().unwrap().recv();
    });
    let mut h = harness(sink);
    let started = Instant::now();
    for i in 0..20 {
        let app = if i % 2 == 0 { ZORB } else { SLACK };
        h.front.set_front(Some(app));
        h.session.handle(Input::TalkDown);
        h.session.handle(Input::TalkCancel);
        h.session.handle(Input::Typed("mute fixture".into()));
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // The recognizer was reached, once, and is still stuck on that list.
    assert_eq!(*calls.lock().unwrap(), 1);
    drop(hang_tx);
}
