//! A question for one missing slot, and its answer (plan v2 7.1): "quit"
//! with no app known asks "Quit which app?", and "chrome" then quits
//! Chrome instead of opening it. Against the headless fixture world with a
//! fake source (which app is in front) and a fake transcriber; dry runs
//! unless a test needs the gate. No real app is read or touched.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, UiEvent};
use reflex_store::InstalledApp;
use reflex_types::{
    AppId, AudioClip, AxError, AxEvent, AxSource, AxTree, Confirmer, ExecMode, GateDecision,
    RequestRecord, Transcriber, TranscriptEvent, TranscriptUpdate, UtteranceSound, VoiceError,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

const CHROME: &str = "com.google.Chrome";

/// The fixture world; the app in front is the fixture (`Fixture`), another
/// app, or unknown (`Unknown`).
enum Front {
    Fixture,
    Unknown,
}

struct Src {
    world: Arc<FixtureWorld>,
    front: Mutex<Front>,
}

impl AxSource for Src {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        match *self.front.lock().unwrap() {
            Front::Fixture => self.world.frontmost(),
            Front::Unknown => Err(AxError::AppNotFound(AppId::from("unknown"))),
        }
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.world.running(app)
    }
}

struct Answer {
    yes: bool,
    asked: AtomicUsize,
}

impl Confirmer for Answer {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.yes
    }
}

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

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    src: Arc<Src>,
    answer: Arc<Answer>,
}

fn harness(mode: ExecMode, yes: bool, front: Front) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes,
        asked: AtomicUsize::new(0),
    });
    let mut parts = fixture_parts(world.clone(), mode, answer.clone(), recorder.clone()).unwrap();
    let src = Arc::new(Src {
        world: world.clone(),
        front: Mutex::new(front),
    });
    parts.source = src.clone();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(Arc::new(Mic));
    parts.loader = Arc::new(
        FixtureLoader::new()
            .unwrap()
            .with_installed(vec![InstalledApp {
                name: "Google Chrome".into(),
                bundle_id: CHROME.into(),
                path: Default::default(),
            }]),
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let session =
        Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
        src,
        answer,
    }
}

impl H {
    fn typed(&mut self, text: &str) -> Option<RequestRecord> {
        let before = self.recorder.requests().len();
        self.session.handle(Input::Typed(text.into()));
        let all = self.recorder.requests();
        (all.len() > before).then(|| all.last().cloned().unwrap())
    }
    fn routine(&mut self, text: &str) -> Option<String> {
        self.typed(text)?.routine.map(|r| r.as_str().to_owned())
    }
    fn said(&mut self, text: &str) -> Option<RequestRecord> {
        let before = self.recorder.requests().len();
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
        self.session.handle(ev(TranscriptUpdate::final_text(text)));
        let all = self.recorder.requests();
        (all.len() > before).then(|| all.last().cloned().unwrap())
    }
    fn asks(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Ask(q) => Some(q.clone()),
                _ => None,
            })
            .collect()
    }
}

fn quit_chrome() -> String {
    format!("quit.{}", CHROME.to_lowercase())
}

fn open_chrome() -> String {
    format!("open.{}", CHROME.to_lowercase())
}

/// Chrome's own map ("chrome.open") or the generated routine.
fn opens_chrome(r: Option<String>) -> bool {
    matches!(r.as_deref(), Some("chrome.open")) || r == Some(open_chrome())
}

#[test]
fn quit_with_no_app_in_front_asks_which_app_and_chrome_quits_chrome() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    let q = h.typed("quit").unwrap();
    assert_eq!(q.outcome.as_deref(), Some(reflex_app::outcome::NEEDS_SLOT));
    assert_eq!(h.asks(), vec!["Quit which app?"]);
    let r = h.typed("chrome").unwrap();
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str().to_owned()),
        Some(quit_chrome())
    );
    assert_eq!(r.request, "quit chrome", "one resolved request");
    assert!(h.world.action_log().is_empty(), "a dry run sends nothing");
    // The question was answered: "chrome" alone opens Chrome again.
    assert_eq!(h.routine("chrome"), Some(open_chrome()));
}

#[test]
fn open_then_chrome_opens_chrome() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    h.typed("open");
    assert_eq!(h.asks(), vec!["Open which app?"]);
    assert!(opens_chrome(h.routine("chrome")));
}

#[test]
fn a_spoken_answer_commits_nothing_early_and_quits() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    h.said("quit");
    assert_eq!(h.asks(), vec!["Quit which app?"]);
    let r = h.said("chrome").unwrap();
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str().to_owned()),
        Some(quit_chrome())
    );
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, UiEvent::Intended(s) if s.starts_with("Open"))),
        "never read as \"open chrome\""
    );
}

#[test]
fn message_asks_who_then_what_and_the_send_still_needs_its_confirmation() {
    let mut h = harness(ExecMode::Drive, false, Front::Fixture);
    h.typed("message");
    h.typed("maria garcia");
    h.typed("yes");
    h.typed("hello there");
    assert_eq!(
        h.asks(),
        vec!["Message who?", "Did you mean Maria Garcia?", "Say what?"]
    );
    assert_eq!(h.answer.asked.load(Ordering::SeqCst), 1, "the gate asked");
    assert!(h.world.sent_messages().is_empty(), "declined: nothing sent");
    let r = h.recorder.requests().last().cloned().unwrap();
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some("fixture.send_message")
    );
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::NOT_CONFIRMED)
    );
}

#[test]
fn a_complete_command_is_a_new_request_and_drops_the_question() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    h.typed("quit");
    assert!(opens_chrome(h.routine("open chrome")));
    // Dropped: "chrome" is no answer any more.
    assert_eq!(h.routine("chrome"), Some(open_chrome()));
}

#[test]
fn an_unknown_answer_is_asked_again_once_then_dropped() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    h.typed("quit");
    let r = h.typed("zorblaxian").unwrap();
    assert!(r.routine.is_none());
    assert_eq!(h.asks().len(), 2);
    assert!(h.asks()[1].starts_with("I didn't find \"zorblaxian\". Quit which app?"));
    let r = h.typed("blorptastic").unwrap();
    assert!(r.routine.is_none() && !r.ok);
    assert_eq!(h.asks().len(), 2, "not asked a third time");
    assert_eq!(h.routine("chrome"), Some(open_chrome()), "dropped");
}

#[test]
fn never_mind_a_mode_change_practice_and_esc_drop_the_question() {
    let mut h = harness(ExecMode::DryRun, true, Front::Unknown);
    h.typed("quit");
    assert!(h.typed("never mind").is_none(), "no request ran");
    assert_eq!(h.routine("chrome"), Some(open_chrome()));

    h.typed("quit");
    h.session.handle(Input::SetMode(ExecMode::DryRun));
    assert_eq!(h.routine("chrome"), Some(open_chrome()));

    h.typed("quit");
    h.session.handle(Input::PracticeStart);
    h.session.handle(Input::PracticeStop);
    assert_eq!(h.routine("chrome"), Some(open_chrome()));

    h.typed("quit");
    h.session.stop_handle().stop();
    assert_eq!(h.routine("chrome"), Some(open_chrome()));
    let _ = &h.src;
}

#[test]
fn a_clearly_heard_quit_runs_without_asking_and_an_approximate_one_asks() {
    // Strict: the trigger as written, with the app's name in full or as
    // known. Nobody would answer yes: any prompt would stop it.
    for said in ["quit chrome", "quit google chrome"] {
        let mut h = harness(ExecMode::Drive, false, Front::Unknown);
        let r = h.said(said).unwrap();
        assert_eq!(h.answer.asked.load(Ordering::SeqCst), 0, "{said}");
        assert_eq!(
            r.routine.as_ref().map(|x| x.as_str().to_owned()),
            Some(quit_chrome()),
            "{said}"
        );
        assert_ne!(
            r.outcome.as_deref(),
            Some(reflex_app::outcome::NOT_CONFIRMED),
            "{said}"
        );
    }
    // Fuzzy: asked first, and a no quits nothing.
    for said in ["quit crome", "quit chrom"] {
        let mut h = harness(ExecMode::Drive, false, Front::Unknown);
        let r = h.said(said).unwrap();
        assert_eq!(h.answer.asked.load(Ordering::SeqCst), 1, "{said}");
        assert_eq!(
            r.outcome.as_deref(),
            Some(reflex_app::outcome::NOT_CONFIRMED),
            "{said}"
        );
        assert!(h.world.action_log().is_empty(), "{said}");
    }
}
