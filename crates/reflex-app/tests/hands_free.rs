//! Hands-free utterances, the muted microphone, and what the planner is
//! told besides the request (custom instructions, short memory). Against
//! the headless fixture world with a fake microphone and a fake planner:
//! no real app, no microphone, no network.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::setup::fixture_parts;
use reflex_app::vocab::{VocabParts, VocabularyPlanner};
use reflex_app::{Input, Parts, Session, Status, UiEvent};
use reflex_types::{
    AudioClip, CancelToken, Confirmer, ExecMode, Feedback, GateDecision, LlmUsage, Observer,
    PlanError, PlanEvent, PlanRequest, RequestSource, Transcriber, TranscriptEvent,
    TranscriptUpdate, UtteranceSound, VoiceError,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

const OPEN_MARIA: &str = "open the fixture conversation with maria garcia";
const SEND: &str = "send hello to maria garcia in fixture";
const UNMATCHED: &str = "rearrange the zebra sock drawer";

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

/// A microphone that hears nothing by itself and counts its stops.
#[derive(Default)]
struct Mic {
    starts: AtomicUsize,
    stops: AtomicUsize,
}

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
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
    answer: Arc<Answer>,
    mic: Arc<Mic>,
}

fn harness(mode: ExecMode, yes: bool, tweak: impl FnOnce(&mut Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes,
        asked: AtomicUsize::new(0),
    });
    let mic = Arc::new(Mic::default());
    let mut parts = fixture_parts(world.clone(), mode, answer.clone(), recorder.clone()).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(mic.clone());
    tweak(&mut parts);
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
        mic,
    }
}

fn ev(update: TranscriptUpdate) -> TranscriptEvent {
    TranscriptEvent {
        at_unix_ms: 1,
        update,
    }
}

impl H {
    fn hands_free(&mut self, text: &str) {
        self.session
            .handle(Input::HandsFree(ev(TranscriptUpdate::EndOfUtterance)));
        self.session
            .handle(Input::HandsFree(ev(TranscriptUpdate::final_text(text))));
    }
    fn pressed(&mut self, text: &str) {
        self.session.handle(Input::TalkDown);
        self.session.handle(Input::TalkUp);
        self.session
            .handle(Input::Transcript(ev(TranscriptUpdate::EndOfUtterance)));
        self.session
            .handle(Input::Transcript(ev(TranscriptUpdate::final_text(text))));
    }
    fn last_status(&self) -> Option<Status> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                UiEvent::Status(s) if s.is_final() => Some(s.clone()),
                _ => None,
            })
    }
    fn intended(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Intended(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_hands_free_utterance_takes_exactly_the_path_of_a_press() {
    for text in [OPEN_MARIA, SEND] {
        let mut free = harness(ExecMode::Drive, true, |_| {});
        free.hands_free(text);
        let mut press = harness(ExecMode::Drive, true, |_| {});
        press.pressed(text);
        assert_eq!(free.intended(), press.intended(), "{text}");
        assert_eq!(free.world.action_log(), press.world.action_log(), "{text}");
        assert_eq!(
            free.world.sent_messages().len(),
            press.world.sent_messages().len(),
            "{text}"
        );
        // The same gate: the send asks in both.
        assert_eq!(
            free.answer.asked.load(Ordering::SeqCst),
            press.answer.asked.load(Ordering::SeqCst),
            "{text}"
        );
        let (f, p) = (free.recorder.requests(), press.recorder.requests());
        assert_eq!(f.len(), 1, "{text}");
        assert_eq!(f[0].routine, p[0].routine, "{text}");
        assert_eq!(f[0].ok, p[0].ok, "{text}");
        assert_eq!(f[0].source, Some(RequestSource::Spoken), "{text}");
        // The transcriber's hands-free run is never started or stopped by
        // the session.
        assert_eq!(free.mic.starts.load(Ordering::SeqCst), 0);
        assert_eq!(free.mic.stops.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn a_press_in_progress_wins_over_a_hands_free_utterance() {
    let mut h = harness(ExecMode::Drive, true, |_| {});
    h.session.handle(Input::TalkDown);
    h.hands_free(OPEN_MARIA);
    assert!(
        h.world.action_log().is_empty(),
        "dropped while the key is held"
    );
    assert!(h.recorder.requests().is_empty());
    // The press goes on as usual.
    h.session.handle(Input::TalkUp);
    h.session
        .handle(Input::Transcript(ev(TranscriptUpdate::EndOfUtterance)));
    h.session
        .handle(Input::Transcript(ev(TranscriptUpdate::final_text(
            OPEN_MARIA,
        ))));
    assert_eq!(h.recorder.requests().len(), 1);
    assert!(h.recorder.requests()[0].ok);
}

#[test]
fn a_hands_free_utterance_never_starts_early() {
    let mut h = harness(ExecMode::Drive, true, |p| {
        p.early = reflex_app::early::EarlyParts {
            enabled: true,
            stable_ms: 0,
        };
    });
    // Never sent by the recognizer; dropped if it were.
    for _ in 0..3 {
        h.session
            .handle(Input::HandsFree(ev(TranscriptUpdate::Partial(
                OPEN_MARIA.into(),
            ))));
    }
    assert!(h.world.action_log().is_empty(), "nothing before the final");
    assert!(h.recorder.requests().is_empty());
    h.hands_free(OPEN_MARIA);
    assert_eq!(h.recorder.requests().len(), 1);
    assert!(h.recorder.requests()[0].ok);
}

#[test]
fn a_press_while_muted_says_the_microphone_is_muted() {
    let mut h = harness(ExecMode::Drive, true, |p| {
        p.mic_muted = Some(Arc::new(|| true));
    });
    h.pressed("");
    assert_eq!(
        h.last_status(),
        Some(Status::Failed(reflex_app::session::MUTED_LINE.into()))
    );
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some(reflex_app::outcome::NO_SPEECH)
    );
    // Not muted: the usual neutral end (a tap shows nothing at all).
    let mut h = harness(ExecMode::Drive, true, |p| {
        p.mic_muted = Some(Arc::new(|| false));
    });
    h.pressed("");
    assert_ne!(
        h.last_status(),
        Some(Status::Failed(reflex_app::session::MUTED_LINE.into()))
    );
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some(reflex_app::outcome::NO_SPEECH)
    );
}

/// What one planner call was told besides the request.
#[derive(Debug, Default, Clone, PartialEq)]
struct Told {
    global: Option<String>,
    note: Option<String>,
    other_note: Option<String>,
    memory: Vec<String>,
}

/// Records what each planner call carried.
#[derive(Default)]
struct PlanSpy(Mutex<Vec<Told>>);

impl VocabularyPlanner for PlanSpy {
    fn plan_with_vocabulary(
        &self,
        _r: &PlanRequest,
        _o: &dyn Observer,
        _c: &CancelToken,
        _e: &mut dyn FnMut(PlanEvent) -> Feedback,
        _v: &reflex_plan::Vocabulary,
    ) -> Result<LlmUsage, PlanError> {
        self.0.lock().unwrap().push(Told::default());
        Ok(LlmUsage::default())
    }
    fn plan_with_context(
        &self,
        _r: &PlanRequest,
        _o: &dyn Observer,
        _c: &CancelToken,
        _e: &mut dyn FnMut(PlanEvent) -> Feedback,
        context: reflex_plan::PlanContext<'_>,
    ) -> Result<LlmUsage, PlanError> {
        let i = context.instructions;
        self.0.lock().unwrap().push(Told {
            global: i.map(|i| i.global().to_owned()),
            note: i.and_then(|i| i.app(fixture_app::BUNDLE_ID).map(str::to_owned)),
            other_note: i.and_then(|i| i.app("com.example.other").map(str::to_owned)),
            memory: context.memory.map(|m| m.lines()).unwrap_or_default(),
        });
        Ok(LlmUsage::default())
    }
}

fn with_planner(spy: Arc<PlanSpy>, memory: bool) -> impl FnOnce(&mut Parts) {
    move |p| {
        p.planner = Some(Arc::new(reflex_plan::TextPlanner::new(
            Arc::new(reflex_plan::ScriptedProvider::new()),
            reflex_plan::PlannerConfig::default(),
        )));
        p.plan_apps = vec![fixture_app::BUNDLE_ID.into()];
        p.vocab = Some(VocabParts {
            planner: Some(spy),
            ..VocabParts::default()
        });
        let notes = [
            (
                fixture_app::BUNDLE_ID.to_owned(),
                "Prefer the sidebar".to_owned(),
            ),
            ("com.example.other".to_owned(), "Never sent here".to_owned()),
        ]
        .into_iter()
        .collect();
        p.plan_context = reflex_app::session::PlanContextParts {
            instructions: reflex_plan::CustomInstructions::from_parts(
                "Keep answers short",
                &notes,
                reflex_plan::InstructionLimits::default(),
            ),
            memory,
        };
    }
}

#[test]
fn the_planner_gets_the_instructions_and_the_last_requests() {
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(ExecMode::DryRun, true, with_planner(spy.clone(), true));
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    h.session.handle(Input::Typed(UNMATCHED.into()));
    let told = spy.0.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "{told:?}");
    let t = &told[0];
    assert_eq!(t.global.as_deref(), Some("Keep answers short"));
    assert_eq!(t.note.as_deref(), Some("Prefer the sidebar"));
    assert_eq!(
        t.other_note,
        Some("Never sent here".into()),
        "kept, but see below"
    );
    // The earlier request and how it ended: a routine with a slot is kept
    // as its trigger, never the name said for it.
    assert_eq!(t.memory.len(), 1, "{t:?}");
    assert!(t.memory[0].ends_with("-> dry_run"), "{t:?}");
    assert!(!t.memory[0].contains("maria"), "{t:?}");
    assert!(t.memory[0].contains('{'), "the trigger as written: {t:?}");
    // The session's memory now has both.
    assert_eq!(h.session.plan_memory().len(), 2);
}

#[test]
fn dictated_slot_text_is_never_kept() {
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(ExecMode::DryRun, true, with_planner(spy.clone(), true));
    h.session.handle(Input::Typed(SEND.into()));
    let kept = h.session.plan_memory();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(!kept[0].contains("hello"), "{kept:?}");
    assert!(!kept[0].contains("maria"), "{kept:?}");
}

#[test]
fn a_request_in_an_app_not_on_plan_apps_is_never_kept() {
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(ExecMode::DryRun, true, |p| {
        with_planner(spy.clone(), true)(p);
        p.plan_apps = vec!["com.example.other".into()];
    });
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    h.session.handle(Input::Typed(UNMATCHED.into()));
    assert!(h.session.plan_memory().is_empty());
}

#[test]
fn plan_memory_is_off_by_default_and_off_keeps_and_sends_nothing() {
    assert!(!reflex_app::session::PlanContextParts::default().memory);
    assert!(!reflex_app::Config::default().plan_memory);
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(ExecMode::DryRun, true, with_planner(spy.clone(), false));
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    h.session.handle(Input::Typed(UNMATCHED.into()));
    let told = spy.0.lock().unwrap().clone();
    assert_eq!(told.len(), 1);
    assert!(told[0].memory.is_empty());
    assert!(h.session.plan_memory().is_empty());
    // Turned on from Settings: kept from the next request.
    h.session.handle(Input::Setting(
        reflex_app::settings::SessionSetting::PlanMemory(true),
    ));
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    assert_eq!(h.session.plan_memory().len(), 1);
}

/// A microphone whose helper is being restarted.
struct Restarting;

impl Transcriber for Restarting {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Err(VoiceError::Runtime(reflex_voice::SPEECH_RESTARTING.into()))
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

#[test]
fn a_press_while_the_speech_helper_restarts_says_so() {
    let mut h = harness(ExecMode::Drive, true, |p| {
        p.transcriber = Some(Arc::new(Restarting));
    });
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    assert_eq!(
        h.last_status(),
        Some(Status::Failed(reflex_app::session::RESTARTING_LINE.into()))
    );
    // Nothing was asked: no request record.
    assert!(h.recorder.requests().is_empty());
}

#[test]
fn helper_health_becomes_speech_lines() {
    use reflex_app::protocol::SpeechState;
    use reflex_voice::HelperHealth;
    let l = reflex_app::cli::speech_line(&HelperHealth::Restarting { attempt: 1, of: 3 });
    assert_eq!(l.state, SpeechState::Loading);
    assert!(l.line.contains("restarting"), "{}", l.line);
    assert_eq!(
        reflex_app::cli::speech_line(&HelperHealth::Ready).state,
        SpeechState::Ready
    );
    let l = reflex_app::cli::speech_line(&HelperHealth::Failed("exit 3".into()));
    assert_eq!(l.state, SpeechState::Unavailable);
    assert!(l.line.contains("restart Reflex"), "{}", l.line);
}
