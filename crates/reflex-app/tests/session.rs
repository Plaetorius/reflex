//! The session's rules, against the headless fixture world, with fakes for
//! speech, the fallback model, hidden launches and the confirm prompt. No
//! test opens a window, registers a hotkey or touches a real app.

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, ManualKillSwitch, MemoryRecorder};
use reflex_app::confirm::ChannelConfirmer;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Parts, Session, Status, UiEvent};
use reflex_plan::{PlannerConfig, ScriptedProvider, TextPlanner, Turn};
use reflex_types::{
    ActError, ActionRecord, AppId, AudioClip, Confirmer, ExecMode, GateDecision, Recorder,
    RequestRecord, SoundRecord, Tier, Transcriber, TranscriptEvent, TranscriptUpdate,
    UtteranceSound, VoiceError, WordSound,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Answers every prompt the same way and counts them.
struct Answer {
    yes: bool,
    asked: AtomicUsize,
}

impl Answer {
    fn new(yes: bool) -> Arc<Self> {
        Arc::new(Answer {
            yes,
            asked: AtomicUsize::new(0),
        })
    }
}

impl Confirmer for Answer {
    fn confirm(&self, _description: &str, _decision: &GateDecision) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.yes
    }
}

/// Records hidden launches instead of launching anything.
#[derive(Default)]
struct Apps {
    launched: Mutex<Vec<AppId>>,
    quit: Mutex<Vec<AppId>>,
}

impl AppControl for Apps {
    fn is_running(&self, _app: &AppId) -> Result<bool, ActError> {
        Ok(false)
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.launched.lock().unwrap().push(app.clone());
        Ok(())
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        self.quit.lock().unwrap().push(app.clone());
        Ok(())
    }
}

/// A microphone that hears nothing by itself: the test hands the session
/// the transcript events directly.
#[derive(Default)]
struct Mic {
    open: Mutex<Option<Sender<TranscriptEvent>>>,
    stops: AtomicUsize,
    sound: Mutex<Option<UtteranceSound>>,
}

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        let (tx, rx) = mpsc::channel();
        *self.open.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        self.sound.lock().unwrap().clone()
    }
}

/// Keeps request records (through a [`MemoryRecorder`]) and sound records.
#[derive(Default)]
struct Sounds {
    inner: MemoryRecorder,
    sounds: Mutex<Vec<SoundRecord>>,
}

impl Recorder for Sounds {
    fn record(&self, r: &ActionRecord) {
        self.inner.record(r);
    }
    fn record_request(&self, r: &RequestRecord) {
        self.inner.record_request(r);
    }
    fn record_sound(&self, r: &SoundRecord) {
        self.sounds.lock().unwrap().push(r.clone());
    }
}

/// One vector per word: word `i` is `[i, 1]`, 100 ms long.
fn sound_of(text: &str) -> UtteranceSound {
    UtteranceSound {
        encoder: "fake".into(),
        utterance: vec![0.5, 0.5],
        words: text
            .split_whitespace()
            .enumerate()
            .map(|(i, w)| WordSound {
                word: w.into(),
                start_ms: i as u32 * 100,
                end_ms: i as u32 * 100 + 100,
                vector: vec![i as f32, 1.0],
            })
            .collect(),
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    kill: Arc<ManualKillSwitch>,
    apps: Arc<Apps>,
}

fn harness(mode: ExecMode, confirmer: Arc<dyn Confirmer>, tweak: impl FnOnce(&mut Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let kill = Arc::new(ManualKillSwitch::new());
    let apps = Arc::new(Apps::default());
    let mut parts = fixture_parts(world.clone(), mode, confirmer, recorder.clone()).unwrap();
    parts.kill = kill.clone();
    parts.apps = Some(apps.clone());
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let events = events.clone();
        Arc::new(move |e: UiEvent| events.lock().unwrap().push(e))
    };
    let session = Session::new(parts, sink).unwrap();
    H {
        session,
        events,
        world,
        recorder,
        kill,
        apps,
    }
}

impl H {
    fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    fn last_status(&self) -> Option<Status> {
        self.events().into_iter().rev().find_map(|e| match e {
            UiEvent::Status(s) if s.is_final() => Some(s),
            _ => None,
        })
    }
    fn intended(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                UiEvent::Intended(s) => Some(s),
                _ => None,
            })
            .collect()
    }
    fn heard(&mut self, update: TranscriptUpdate) {
        self.session.handle(Input::Transcript(TranscriptEvent {
            at_unix_ms: now(),
            update,
        }));
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

const OPEN_MARIA: &str = "open the fixture conversation with maria garcia";
const SEND: &str = "send hello to maria garcia in fixture";

#[test]
fn a_typed_request_is_matched_and_executed() {
    let mut h = harness(ExecMode::Drive, Answer::new(false), |_| {});
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    assert!(
        matches!(h.last_status(), Some(Status::Done { dry_run: false, .. })),
        "{:?}",
        h.events()
    );
    assert_eq!(h.world.open_conversation().map(|c| c.id), Some("U3"));
    assert_eq!(h.intended().len(), 1, "the intended outcome is shown once");
    let records = h.recorder.requests();
    assert_eq!(records.len(), 1);
    let r = &records[0];
    assert!(r.ok);
    assert_eq!(r.tier, Tier::Reflex);
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some("fixture.open_conversation")
    );
    assert!(r.route.is_some(), "the route that ran is recorded");
    assert!(r.time_to_done_ms().is_some(), "time-to-done is measured");
}

#[test]
fn dry_run_delivers_nothing() {
    let mut h = harness(ExecMode::DryRun, Answer::new(true), |_| {});
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    h.session.handle(Input::Typed(SEND.into()));
    assert!(
        h.world.action_log().is_empty(),
        "{:?}",
        h.world.action_log()
    );
    assert!(h.world.sent_messages().is_empty());
    assert_eq!(h.world.open_conversation(), None);
    assert!(h
        .events()
        .iter()
        .any(|e| matches!(e, UiEvent::Step(s) if s.starts_with("would"))));
    assert_eq!(h.recorder.requests().len(), 2);
    for r in h.recorder.requests() {
        assert!(r.dry_run, "{r:?}");
        assert_eq!(
            r.outcome.as_deref(),
            Some(reflex_app::outcome::DRY_RUN),
            "{r:?}"
        );
        assert_eq!(r.source, Some(reflex_types::RequestSource::Typed));
    }
}

#[test]
fn partials_only_prepare_and_the_action_commits_at_end_of_utterance() {
    let mic = Arc::new(Mic::default());
    let m = mic.clone();
    let mut h = harness(ExecMode::Drive, Answer::new(false), move |p| {
        p.transcriber = Some(m)
    });
    h.world.set_frontmost(false);
    h.session.handle(Input::TalkDown);
    h.heard(TranscriptUpdate::Partial("open the fixture".into()));
    h.heard(TranscriptUpdate::Partial(
        "open the fixture conversation with maria garcia".into(),
    ));
    // Nothing visible yet: no input reached the world, only the intended
    // outcome is on the overlay.
    assert!(
        h.world.action_log().is_empty(),
        "{:?}",
        h.world.action_log()
    );
    assert_eq!(h.world.open_conversation(), None);
    // The shorter partial already reads as a request ("open the fixture"),
    // so its intended outcome shows first and the longer one replaces it.
    assert!(
        h.intended()
            .last()
            .is_some_and(|s| s.contains("Maria Garcia")),
        "{:?}",
        h.events()
    );
    assert!(h.recorder.requests().is_empty());
    h.session.handle(Input::TalkUp);
    h.heard(TranscriptUpdate::EndOfUtterance);
    assert_eq!(
        h.world.open_conversation().map(|c| c.id),
        Some("U3"),
        "{:?}",
        h.events()
    );
    h.heard(TranscriptUpdate::Final(OPEN_MARIA.into()));
    assert_eq!(mic.stops.load(Ordering::SeqCst), 1);
    assert_eq!(h.recorder.requests().len(), 1, "one record per request");
    assert!(h.recorder.requests()[0].ok);
}

#[test]
fn an_unused_hidden_launch_is_released() {
    let mic = Arc::new(Mic::default());
    let m = mic.clone();
    let mut h = harness(ExecMode::Drive, Answer::new(false), move |p| {
        p.transcriber = Some(m)
    });
    h.session.handle(Input::TalkDown);
    h.heard(TranscriptUpdate::Partial("open the fixture app".into()));
    let launched = h.apps.launched.lock().unwrap().clone();
    assert_eq!(
        launched,
        vec![AppId::from(fixture_app::BUNDLE_ID)],
        "{:?}",
        h.events()
    );
    assert!(h.world.action_log().is_empty());
    // The user dropped it (the talk key was part of a shortcut).
    h.session.handle(Input::TalkCancel);
    h.session.handle(Input::TalkUp);
    h.session.handle(Input::TranscriptClosed(1));
    assert_eq!(
        *h.apps.quit.lock().unwrap(),
        launched,
        "what was launched hidden is quit"
    );
}

#[test]
fn an_irreversible_request_waits_for_the_final_and_the_prompt() {
    let mic = Arc::new(Mic::default());
    let m = mic.clone();
    let answer = Answer::new(true);
    let mut h = harness(ExecMode::Drive, answer.clone(), move |p| {
        p.transcriber = Some(m)
    });
    h.session.handle(Input::TalkDown);
    h.heard(TranscriptUpdate::Partial(SEND.into()));
    h.session.handle(Input::TalkUp);
    h.heard(TranscriptUpdate::EndOfUtterance);
    assert_eq!(
        answer.asked.load(Ordering::SeqCst),
        0,
        "no prompt before the final"
    );
    assert!(h.world.sent_messages().is_empty());
    h.heard(TranscriptUpdate::Final(SEND.into()));
    assert_eq!(answer.asked.load(Ordering::SeqCst), 1, "{:?}", h.events());
    assert_eq!(
        h.world.sent_messages().len(),
        1,
        "confirmed, so it was sent"
    );
}

#[test]
fn a_declined_prompt_delivers_nothing() {
    let answer = Answer::new(false);
    let mut h = harness(ExecMode::Drive, answer.clone(), |_| {});
    h.session.handle(Input::Typed(SEND.into()));
    assert_eq!(answer.asked.load(Ordering::SeqCst), 1);
    assert!(h.world.sent_messages().is_empty());
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
    assert!(!h.recorder.requests()[0].ok);
}

#[test]
fn an_unanswered_prompt_times_out_as_a_no() {
    let (tx, rx) = mpsc::channel();
    let confirmer = Arc::new(ChannelConfirmer::new(tx, Duration::from_millis(50)));
    let mut h = harness(ExecMode::Drive, confirmer, |_| {});
    // Nobody answers; the question is held so the channel stays open.
    let held = std::thread::spawn(move || rx.recv().ok());
    h.session.handle(Input::Typed(SEND.into()));
    assert!(held.join().unwrap().is_some(), "the prompt was shown");
    assert!(h.world.sent_messages().is_empty());
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
}

#[test]
fn unmatched_goes_to_the_fallback_when_one_is_configured() {
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(
        "{\"action\":{\"press\":\"cmd+k\"}}\n{\"done\":true}\n",
    ));
    let planner = Arc::new(TextPlanner::new(
        Arc::new(provider.clone()),
        PlannerConfig::default(),
    ));
    let mut h = harness(ExecMode::DryRun, Answer::new(false), move |p| {
        p.planner = Some(planner);
        p.plan_apps = vec![fixture_app::BUNDLE_ID.into()];
    });
    h.session
        .handle(Input::Typed("rearrange the zebra sock drawer".into()));
    assert!(
        provider.commits() >= 1,
        "the fallback was asked: {:?}",
        h.events()
    );
    let records = h.recorder.requests();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].tier, Tier::Plan);
    assert!(h.world.action_log().is_empty(), "dry run");
}

#[test]
fn unmatched_without_a_fallback_says_no_match() {
    let mut h = harness(ExecMode::Drive, Answer::new(false), |_| {});
    h.session
        .handle(Input::Typed("rearrange the zebra sock drawer".into()));
    assert_eq!(
        h.last_status(),
        Some(Status::Failed("no match".into())),
        "{:?}",
        h.events()
    );
    assert!(h.world.action_log().is_empty());
    assert_eq!(h.recorder.requests().len(), 1);
    let r = &h.recorder.requests()[0];
    assert!(!r.ok);
    assert!(!r.dry_run);
    assert_eq!(r.outcome.as_deref(), Some(reflex_app::outcome::NO_MATCH));
    assert_eq!(r.source, Some(reflex_types::RequestSource::Typed));
}

#[test]
fn a_missing_slot_is_asked_for_and_nothing_runs() {
    let answer = Answer::new(true);
    let mut h = harness(ExecMode::Drive, answer.clone(), |_| {});
    // The person is heard but not resolved with certainty: the matcher asks
    // for that one slot instead of guessing.
    h.session
        .handle(Input::Typed("message maria garcia hello in fixture".into()));
    assert_eq!(
        answer.asked.load(Ordering::SeqCst),
        0,
        "nothing reached the prompt"
    );
    assert!(h.world.sent_messages().is_empty());
    assert!(
        h.events().iter().any(|e| matches!(e, UiEvent::Ask(_))),
        "{:?}",
        h.events()
    );
    assert!(h.world.action_log().is_empty());
    assert_eq!(h.recorder.requests().len(), 1);
}

#[test]
fn esc_twice_stops_the_request() {
    let mut h = harness(ExecMode::Drive, Answer::new(false), |_| {});
    h.world.set_response_delay(Duration::from_millis(1500));
    let kill = h.kill.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        kill.request_stop();
    });
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    stopper.join().unwrap();
    assert_eq!(h.last_status(), Some(Status::Stopped), "{:?}", h.events());
    let records = h.recorder.requests();
    assert_eq!(records.len(), 1);
    assert!(!records[0].ok);
    // The next request is not stopped by the old Esc.
    h.world.set_response_delay(Duration::ZERO);
    h.session
        .handle(Input::Typed("close the fixture conversation".into()));
    assert_ne!(h.last_status(), Some(Status::Stopped));
}

#[test]
fn every_request_ends_with_exactly_one_record() {
    let mut h = harness(ExecMode::Drive, Answer::new(false), |_| {});
    for text in [
        OPEN_MARIA,
        SEND,
        "rearrange the zebra sock drawer",
        OPEN_MARIA,
    ] {
        h.session.handle(Input::Typed(text.into()));
    }
    let records = h.recorder.requests();
    assert_eq!(records.len(), 4, "{records:?}");
    let ids: std::collections::HashSet<_> = records.iter().map(|r| r.request_id.clone()).collect();
    assert_eq!(ids.len(), 4, "one record per request id");
    assert!(records.iter().all(|r| r.tier == Tier::Reflex));
    assert!(records[0].ok && records[0].route.is_some() && records[0].time_to_done_ms().is_some());
}

fn spoken(mic: &Arc<Mic>, sounds: &Arc<Sounds>, said: &str) -> H {
    let (m, r) = (mic.clone(), sounds.clone());
    let mut h = harness(ExecMode::Drive, Answer::new(false), move |p| {
        p.transcriber = Some(m);
        p.recorder = r;
    });
    h.session.handle(Input::TalkDown);
    h.heard(TranscriptUpdate::Partial(said.into()));
    h.session.handle(Input::TalkUp);
    h.heard(TranscriptUpdate::EndOfUtterance);
    h.heard(TranscriptUpdate::Final(said.into()));
    h
}

#[test]
fn a_spoken_request_records_its_sound_with_the_entity_span() {
    let mic = Arc::new(Mic::default());
    *mic.sound.lock().unwrap() = Some(sound_of(OPEN_MARIA));
    let sounds = Arc::new(Sounds::default());
    let _h = spoken(&mic, &sounds, OPEN_MARIA);
    let requests = sounds.inner.requests();
    let recorded = sounds.sounds.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "one sound record per spoken request");
    let s = &recorded[0];
    assert_eq!(
        s.request_id, requests[0].request_id,
        "joined to the request record"
    );
    assert_eq!(s.encoder, "fake");
    assert_eq!(
        s.routine.as_ref().map(|r| r.as_str()),
        Some("fixture.open_conversation")
    );
    assert!(s.ok);
    assert_eq!(s.utterance, vec![0.5, 0.5]);
    assert_eq!(s.entities.len(), 1, "{s:?}");
    assert_eq!(s.entities[0].entity, "Maria Garcia");
    // "maria garcia" are words 5 and 6 of the transcript.
    assert_eq!(s.entities[0].vector, vec![5.5, 1.0]);
}

#[test]
fn misaligned_words_keep_only_the_utterance_vector() {
    let mic = Arc::new(Mic::default());
    *mic.sound.lock().unwrap() = Some(sound_of("open the fixture conversation with mariagarcia"));
    let sounds = Arc::new(Sounds::default());
    let _h = spoken(&mic, &sounds, OPEN_MARIA);
    let recorded = sounds.sounds.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].utterance, vec![0.5, 0.5]);
    assert!(recorded[0].entities.is_empty());
}

#[test]
fn no_sound_record_without_vectors_or_for_typed_requests() {
    let mic = Arc::new(Mic::default());
    let sounds = Arc::new(Sounds::default());
    let mut h = spoken(&mic, &sounds, OPEN_MARIA);
    assert!(
        sounds.sounds.lock().unwrap().is_empty(),
        "the transcriber had no vectors"
    );
    *mic.sound.lock().unwrap() = Some(sound_of(OPEN_MARIA));
    h.session.handle(Input::Typed(OPEN_MARIA.into()));
    assert!(
        sounds.sounds.lock().unwrap().is_empty(),
        "typed requests have no sound"
    );
    assert_eq!(sounds.inner.requests().len(), 2);
}

/// What a request did, for comparing two ways of asking: intended
/// outcomes, deliveries, messages sent, (routine, ok) of each record.
type Outcome = (
    Vec<String>,
    Vec<fixture_app::LogEntry>,
    usize,
    Vec<(Option<String>, bool)>,
);

fn outcome(h: &H) -> Outcome {
    (
        h.intended(),
        h.world.action_log(),
        h.world.sent_messages().len(),
        h.recorder
            .requests()
            .iter()
            .map(|r| (r.routine.as_ref().map(|x| x.as_str().to_owned()), r.ok))
            .collect(),
    )
}

#[test]
fn a_typed_line_and_the_same_final_give_the_same_decision_and_deliveries() {
    for text in [OPEN_MARIA, SEND] {
        let mut typed = harness(ExecMode::Drive, Answer::new(true), |_| {});
        typed.session.handle(Input::Typed(text.into()));

        let mic = Arc::new(Mic::default());
        let m = mic.clone();
        let mut spoken = harness(ExecMode::Drive, Answer::new(true), move |p| {
            p.transcriber = Some(m)
        });
        spoken.session.handle(Input::TalkDown);
        spoken.session.handle(Input::TalkUp);
        spoken.heard(TranscriptUpdate::EndOfUtterance);
        spoken.heard(TranscriptUpdate::Final(text.into()));

        let (t, s) = (outcome(&typed), outcome(&spoken));
        assert!(
            !t.1.is_empty(),
            "{text}: something was delivered: {:?}",
            typed.events()
        );
        assert_eq!(t, s, "{text}: {:?} / {:?}", typed.events(), spoken.events());
        assert_eq!(typed.recorder.requests().len(), 1);
    }
}

/// A reader for an app that does not answer accessibility yet (a cold
/// start): every read fails.
struct ColdApp;

impl reflex_types::AxSource for ColdApp {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<reflex_types::AppId, reflex_types::AxError> {
        Err(reflex_types::AxError::AppNotFound("fixture".into()))
    }
    fn snapshot(
        &self,
        app: &reflex_types::AppId,
    ) -> Result<reflex_types::AxTree, reflex_types::AxError> {
        Err(reflex_types::AxError::AppNotFound(app.clone()))
    }
    fn subscribe(
        &self,
        app: &reflex_types::AppId,
    ) -> Result<Receiver<reflex_types::AxEvent>, reflex_types::AxError> {
        Err(reflex_types::AxError::AppNotFound(app.clone()))
    }
}

/// The system's front process: the fixture is not in front when first
/// asked (before the launch), and is from then on.
#[derive(Default)]
struct FrontAfterFirstLook(AtomicUsize);

impl reflex_ax::QuickCheck for FrontAfterFirstLook {
    fn quick_check(
        &self,
        _app: &reflex_types::AppId,
        _p: &reflex_types::Predicate,
    ) -> Option<Result<bool, reflex_types::AxError>> {
        Some(Ok(self.0.fetch_add(1, Ordering::SeqCst) > 0))
    }
}

fn cold_start(quick: Option<Arc<FrontAfterFirstLook>>) -> H {
    harness(ExecMode::Drive, Answer::new(false), move |p| {
        let cold: Arc<dyn reflex_types::AxSource> = Arc::new(ColdApp);
        p.checker = Arc::new(reflex_ax::EventChecker::new(cold.clone()));
        p.source = cold;
        p.exec_config.check_timeout = Duration::from_millis(300);
        p.quick = quick.map(|q| q as Arc<dyn reflex_ax::QuickCheck>);
    })
}

#[test]
fn a_quick_checker_in_parts_reaches_the_executor() {
    // With it: the launch is judged from the system's front process while
    // the app answers nothing.
    let quick = Arc::new(FrontAfterFirstLook::default());
    let mut h = cold_start(Some(quick.clone()));
    h.session
        .handle(Input::Typed("open the fixture app".into()));
    assert!(
        matches!(h.last_status(), Some(Status::Done { .. })),
        "{:?}",
        h.events()
    );
    assert!(quick.0.load(Ordering::SeqCst) >= 1, "the executor asked it");
    // Without it: the same launch cannot be judged.
    let mut h = cold_start(None);
    h.session
        .handle(Input::Typed("open the fixture app".into()));
    assert!(
        !matches!(h.last_status(), Some(Status::Done { .. })),
        "{:?}",
        h.events()
    );
}

#[test]
fn records_say_how_the_request_came_and_how_it_ended() {
    // Spoken and done.
    let mic = Arc::new(Mic::default());
    let sounds = Arc::new(Sounds::default());
    let _h = spoken(&mic, &sounds, OPEN_MARIA);
    let r = &sounds.inner.requests()[0];
    assert_eq!(r.source, Some(reflex_types::RequestSource::Spoken));
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::DONE),
        "{r:?}"
    );
    // A declined prompt: not confirmed, from the typed run status.
    let mut h = harness(ExecMode::Drive, Answer::new(false), |_| {});
    h.session.handle(Input::Typed(SEND.into()));
    let r = &h.recorder.requests()[0];
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::NOT_CONFIRMED),
        "{r:?}"
    );
    // A slot question.
    let mut h = harness(ExecMode::Drive, Answer::new(true), |_| {});
    h.session
        .handle(Input::Typed("message maria garcia hello in fixture".into()));
    let r = &h.recorder.requests()[0];
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::NEEDS_SLOT),
        "{r:?}"
    );
}

// ----- On-demand app lookup -----

/// A lookup that answers what the test says and counts calls.
struct FakeFinder {
    answer: reflex_store::AppLookup,
    calls: AtomicUsize,
}

impl reflex_app::lookup::AppFinder for FakeFinder {
    fn find(&self, _query: &str) -> reflex_store::AppLookup {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer.clone()
    }
}

const ZORB_ID: &str = "com.example.zorblax";

/// A folder standing in for the Applications folder, with an app bundle
/// in a subfolder whose name must never be shown or recorded.
struct Apps2 {
    dir: tempfile::TempDir,
}

impl Apps2 {
    fn new() -> Self {
        Apps2 {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    /// A bundle `name` with `bundle_id` under `Private Folder`.
    fn bundle(&self, name: &str, bundle_id: &str) -> reflex_store::InstalledApp {
        let path = self
            .dir
            .path()
            .join("Private Folder")
            .join(format!("{name}.app"));
        std::fs::create_dir_all(path.join("Contents")).unwrap();
        std::fs::write(
            path.join("Contents").join("Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{bundle_id}</string>
<key>CFBundleName</key><string>{name}</string>
</dict></plist>"#
            ),
        )
        .unwrap();
        reflex_store::InstalledApp {
            name: name.into(),
            bundle_id: bundle_id.into(),
            path,
        }
    }
    fn places(&self) -> reflex_store::AppPlaces {
        reflex_store::AppPlaces {
            trusted: vec![self.dir.path().to_owned()],
            never: Vec::new(),
        }
    }
}

/// A finder answering `answer`, the loader verifying against `apps`, and
/// in real mode a sink that accepts the launch of any bundle (recorded in
/// the returned list) with the launched app reported in front.
fn with_finder(
    mode: ExecMode,
    apps: &Apps2,
    answer: reflex_store::AppLookup,
) -> (H, Arc<FakeFinder>, Arc<Mutex<Vec<String>>>) {
    let finder = Arc::new(FakeFinder {
        answer,
        calls: AtomicUsize::new(0),
    });
    let launched = Arc::new(Mutex::new(Vec::new()));
    let (f, l, places) = (finder.clone(), launched.clone(), apps.places());
    let h = harness(mode, Answer::new(true), move |p| {
        p.app_finder = Some(f);
        p.loader = Arc::new(
            reflex_app::setup::FixtureLoader::new()
                .unwrap()
                .with_app_places(places),
        );
        p.quick = Some(Arc::new(FrontOnceLaunched(l.clone())));
        p.sink = Arc::new(LaunchSink {
            world: Arc::new(FixtureWorld::new()),
            launched: l,
        });
    });
    (h, finder, launched)
}

fn no_path_anywhere(h: &H) {
    let shown = format!("{:?}{:?}", h.events(), h.recorder.requests());
    assert!(!shown.contains("Private Folder"), "{shown}");
}

fn notices(h: &H) -> Vec<String> {
    h.events()
        .into_iter()
        .filter_map(|e| match e {
            UiEvent::Notice(n) => Some(n),
            _ => None,
        })
        .collect()
}

/// The fixture sink, but a launch of any bundle is accepted and recorded
/// (the fixture world itself only knows its own app id).
struct LaunchSink {
    world: Arc<FixtureWorld>,
    launched: Arc<Mutex<Vec<String>>>,
}

impl reflex_types::InputSink for LaunchSink {
    fn perform(
        &self,
        app: Option<&reflex_types::AppId>,
        action: &reflex_types::StepAction,
        background: bool,
    ) -> Result<(), reflex_types::ActError> {
        if let reflex_types::StepAction::Launch(b) = action {
            self.launched.lock().unwrap().push(b.clone());
            return Ok(());
        }
        reflex_types::InputSink::perform(self.world.as_ref(), app, action, background)
    }
}

/// The system's front process: the launched app once it was launched.
struct FrontOnceLaunched(Arc<Mutex<Vec<String>>>);

impl reflex_ax::QuickCheck for FrontOnceLaunched {
    fn quick_check(
        &self,
        _app: &reflex_types::AppId,
        _p: &reflex_types::Predicate,
    ) -> Option<Result<bool, reflex_types::AxError>> {
        Some(Ok(!self.0.lock().unwrap().is_empty()))
    }
}

fn outcomes(h: &H) -> Vec<Option<String>> {
    h.recorder
        .requests()
        .iter()
        .map(|r| r.outcome.clone())
        .collect()
}

#[test]
fn a_found_app_opens_even_when_the_query_is_not_one_of_its_names() {
    // "open zorb": not a name variant of "Zorblax Beta". The routine the
    // store returns runs directly instead of the text being matched again.
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, launched) =
        with_finder(ExecMode::Drive, &apps, reflex_store::AppLookup::One(app));
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1);
    assert!(
        notices(&h).contains(&"Found Zorblax Beta".to_string()),
        "{:?}",
        h.events()
    );
    assert!(
        h.events().iter().any(
            |e| matches!(e, UiEvent::Intended(s) if s.eq_ignore_ascii_case("Open Zorblax Beta"))
        ),
        "{:?}",
        h.events()
    );
    assert!(
        matches!(h.last_status(), Some(Status::Done { .. })),
        "{:?}",
        h.events()
    );
    assert_eq!(*launched.lock().unwrap(), vec![ZORB_ID.to_string()]);
    let r = &h.recorder.requests()[0];
    assert_eq!(r.tier, Tier::Reflex);
    assert_eq!(r.outcome.as_deref(), Some("done"), "{r:?}");
    // The same request again: remembered, no lookup.
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1, "{:?}", h.events());
    assert!(matches!(h.last_status(), Some(Status::Done { .. })));
    // Its full name is a tier 1 trigger now: no lookup either.
    h.session.handle(Input::Typed("open zorblax beta".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1, "{:?}", h.events());
    // The app is already in front after the first run, so the later runs
    // have nothing left to launch.
    assert_eq!(launched.lock().unwrap().len(), 1);
    // A reload forgets what was found.
    h.session.handle(Input::Reload);
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 2, "{:?}", h.events());
    no_path_anywhere(&h);
}

#[test]
fn a_found_app_in_dry_run_delivers_nothing_and_is_remembered() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, launched) =
        with_finder(ExecMode::DryRun, &apps, reflex_store::AppLookup::One(app));
    h.session.handle(Input::Typed("open zorb".into()));
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1);
    assert!(launched.lock().unwrap().is_empty());
    assert!(h.world.action_log().is_empty());
    assert_eq!(
        outcomes(&h),
        vec![Some("dry_run".into()); 2],
        "{:?}",
        h.events()
    );
    no_path_anywhere(&h);
}

#[test]
fn an_app_known_under_a_longer_name_is_opened_without_found() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, _l) =
        with_finder(ExecMode::DryRun, &apps, reflex_store::AppLookup::One(app));
    h.session.handle(Input::Typed("open zorblax beta".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1);
    let before = h.events().len();
    // Known now: "zorb" is not one of its names, but tier 1 takes a prefix
    // of a known app name, so no lookup; only the sentence says what runs.
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1);
    let later = &h.events()[before..];
    assert!(
        !later
            .iter()
            .any(|e| matches!(e, UiEvent::Notice(n) if n.starts_with("Found"))),
        "{later:?}"
    );
    assert!(
        later.iter().any(
            |e| matches!(e, UiEvent::Intended(s) if s.eq_ignore_ascii_case("Open Zorblax Beta"))
        ),
        "{later:?}"
    );
    assert_eq!(outcomes(&h), vec![Some("dry_run".into()); 2]);
}

#[test]
fn several_apps_ask_for_the_full_name_and_nothing_is_learnt() {
    let apps = Apps2::new();
    let a = apps.bundle("Zorblax Beta", ZORB_ID);
    let b = apps.bundle("Zorblax Nightly", "com.example.zorblax-nightly");
    let (mut h, finder, launched) = with_finder(
        ExecMode::Drive,
        &apps,
        reflex_store::AppLookup::Many(vec![a, b]),
    );
    h.session.handle(Input::Typed("open zorblax".into()));
    assert!(
        h.events().iter().any(|e| matches!(e, UiEvent::Ask(a)
            if a == "Several apps match: Zorblax Beta, Zorblax Nightly. Say the full name.")),
        "{:?}",
        h.events()
    );
    h.session.handle(Input::Typed("open zorblax".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 2, "not remembered");
    assert!(launched.lock().unwrap().is_empty());
    assert_eq!(outcomes(&h), vec![Some("needs_slot".into()); 2]);
    no_path_anywhere(&h);
}

#[test]
fn an_app_only_outside_the_app_folders_is_never_opened() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, launched) = with_finder(
        ExecMode::Drive,
        &apps,
        reflex_store::AppLookup::Elsewhere(vec![app]),
    );
    h.session.handle(Input::Typed("open zorb".into()));
    h.session.handle(Input::Typed("open zorb".into()));
    assert!(
        notices(&h).contains(
            &"Found Zorblax Beta outside Applications. Open it yourself or move it to Applications."
                .to_string()
        ),
        "{:?}",
        h.events()
    );
    assert_eq!(finder.calls.load(Ordering::SeqCst), 2, "not remembered");
    assert!(launched.lock().unwrap().is_empty());
    assert!(!h.events().iter().any(|e| matches!(e, UiEvent::Intended(_))));
    assert_eq!(outcomes(&h), vec![Some("no_match".into()); 2]);
    no_path_anywhere(&h);
}

#[test]
fn an_app_the_store_refuses_is_not_opened_and_the_reason_is_not_shown() {
    // Found in a folder the store does not trust.
    let apps = Apps2::new();
    let elsewhere = Apps2::new();
    let app = elsewhere.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, launched) =
        with_finder(ExecMode::Drive, &apps, reflex_store::AppLookup::One(app));
    h.session.handle(Input::Typed("open zorb".into()));
    h.session.handle(Input::Typed("open zorb".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 2, "not remembered");
    let n = notices(&h);
    assert!(
        n.contains(&"Could not verify Zorblax Beta".to_string()),
        "{n:?}"
    );
    assert!(!format!("{n:?}").contains("folder"), "{n:?}");
    assert!(launched.lock().unwrap().is_empty());
    assert_eq!(outcomes(&h), vec![Some("no_match".into()); 2]);
    no_path_anywhere(&h);
}

#[test]
fn nothing_found_is_no_match() {
    let apps = Apps2::new();
    let (mut h, finder, _l) = with_finder(ExecMode::Drive, &apps, reflex_store::AppLookup::None);
    h.session.handle(Input::Typed("open zorblax beta".into()));
    assert_eq!(finder.calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcomes(&h), vec![Some("no_match".into())]);
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
}

#[test]
fn only_an_open_request_looks_an_app_up() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let (mut h, finder, _l) =
        with_finder(ExecMode::DryRun, &apps, reflex_store::AppLookup::One(app));
    for text in [
        "quit zorblax beta",
        "close zorblax beta",
        "rearrange the zebra sock drawer",
        "send hello to zorblax beta",
    ] {
        h.session.handle(Input::Typed(text.into()));
    }
    assert_eq!(finder.calls.load(Ordering::SeqCst), 0, "{:?}", h.events());
}

#[test]
fn a_found_app_opened_for_real_becomes_a_learned_phrase_and_a_dry_run_does_not() {
    use reflex_app::StoreLoader;
    for (mode, durable) in [(ExecMode::Drive, true), (ExecMode::DryRun, false)] {
        let apps = Apps2::new();
        let app = apps.bundle("Zorblax Beta", ZORB_ID);
        let finder = Arc::new(FakeFinder {
            answer: reflex_store::AppLookup::One(app),
            calls: AtomicUsize::new(0),
        });
        let loader = Arc::new(
            reflex_app::setup::FixtureLoader::new()
                .unwrap()
                .with_app_places(apps.places()),
        );
        let launched = Arc::new(Mutex::new(Vec::new()));
        let (f, l, ld) = (finder.clone(), launched.clone(), loader.clone());
        let mut h = harness(mode, Answer::new(true), move |p| {
            p.app_finder = Some(f);
            p.loader = ld;
            p.quick = Some(Arc::new(FrontOnceLaunched(l.clone())));
            p.sink = Arc::new(LaunchSink {
                world: Arc::new(FixtureWorld::new()),
                launched: l,
            });
        });
        h.session.handle(Input::Typed("Open zorb.".into()));
        let learned = loader.learned_phrases().unwrap();
        if durable {
            assert_eq!(learned.len(), 1, "{:?}", h.events());
            assert_eq!(learned[0].phrase, "open zorb");
            assert_eq!(learned[0].routine.as_str(), format!("open.{ZORB_ID}"));
            assert_eq!(learned[0].origin, reflex_types::PhraseOrigin::AppLookup);
        } else {
            assert!(learned.is_empty(), "{learned:?}");
        }
        // Either way the same request needs no lookup now.
        h.session.handle(Input::Typed("open zorb".into()));
        assert_eq!(finder.calls.load(Ordering::SeqCst), 1, "{:?}", h.events());
        no_path_anywhere(&h);
    }
}

#[test]
fn an_app_found_on_demand_reaches_the_platform_with_its_location() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax Beta", ZORB_ID);
    let real = std::fs::canonicalize(&app.path).unwrap();
    let seen: Arc<Mutex<Vec<Vec<reflex_store::InstalledApp>>>> = Arc::new(Mutex::new(Vec::new()));
    let finder = Arc::new(FakeFinder {
        answer: reflex_store::AppLookup::One(app),
        calls: AtomicUsize::new(0),
    });
    let (f, sn, places) = (finder.clone(), seen.clone(), apps.places());
    let mut h = harness(ExecMode::DryRun, Answer::new(true), move |p| {
        p.app_finder = Some(f);
        p.loader = Arc::new(
            reflex_app::setup::FixtureLoader::new()
                .unwrap()
                .with_app_places(places),
        );
        p.on_load = Some(Arc::new(move |_store, installed| {
            sn.lock().unwrap().push(installed.to_vec());
        }));
    });
    assert_eq!(seen.lock().unwrap().len(), 1, "at start");
    assert!(
        seen.lock().unwrap()[0].is_empty(),
        "the fixture scans no app"
    );
    h.session.handle(Input::Typed("open zorb".into()));
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.len(), 1, "{last:?}");
    assert_eq!(last[0].bundle_id, ZORB_ID);
    assert_eq!(last[0].path, real, "the resolved location");
    // A reload starts again from the scan.
    h.session.handle(Input::Reload);
    assert!(seen.lock().unwrap().last().unwrap().is_empty());
}

#[test]
fn a_found_app_is_shown_by_its_exact_display_name() {
    let apps = Apps2::new();
    let app = apps.bundle("Zorblax (Beta)", ZORB_ID);
    let (mut h, _finder, _l) =
        with_finder(ExecMode::DryRun, &apps, reflex_store::AppLookup::One(app));
    h.session.handle(Input::Typed("open zorb".into()));
    assert!(
        h.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Intended(s) if s == "Open Zorblax (Beta)")),
        "{:?}",
        h.events()
    );
    // Still after the next rebuild of the matcher (a learned phrase or
    // another found app rebuilds it).
    h.session.handle(Input::Typed("open zorb".into()));
    let intended: Vec<String> = h
        .events()
        .into_iter()
        .filter_map(|e| match e {
            UiEvent::Intended(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(
        intended.last().map(String::as_str),
        Some("Open Zorblax (Beta)")
    );
}

/// A microphone the system will not let the engine use.
struct Refused;

impl Transcriber for Refused {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Err(VoiceError::NotPermitted)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
}

#[test]
fn a_refused_microphone_ends_the_request_with_its_own_kind() {
    // Refused when the key goes down.
    let mut h = harness(ExecMode::DryRun, Answer::new(true), |p| {
        p.transcriber = Some(Arc::new(Refused));
    });
    h.session.handle(Input::TalkDown);
    assert_eq!(
        h.last_status(),
        Some(Status::Failed("Microphone permission needed".into())),
        "{:?}",
        h.events()
    );
    let r = h.recorder.requests();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].outcome.as_deref(), Some("mic_not_permitted"));
    // Refused while listening: the channel closes with that cause.
    let mic = Arc::new(Mic::default());
    let m = mic.clone();
    let mut h = harness(ExecMode::DryRun, Answer::new(true), move |p| {
        p.transcriber = Some(m);
        p.speech_error = Some(Arc::new(|| Some(VoiceError::NotPermitted)));
    });
    h.session.handle(Input::TalkDown);
    mic.open.lock().unwrap().take();
    h.session.handle(Input::TranscriptClosed(1));
    assert_eq!(
        h.last_status(),
        Some(Status::Failed("Microphone permission needed".into())),
        "{:?}",
        h.events()
    );
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some("mic_not_permitted")
    );
    // Any other cause is still no speech.
    let mic = Arc::new(Mic::default());
    let m = mic.clone();
    let mut h = harness(ExecMode::DryRun, Answer::new(true), move |p| {
        p.transcriber = Some(m);
        p.speech_error = Some(Arc::new(|| Some(VoiceError::Runtime("helper gone".into()))));
    });
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TranscriptClosed(1));
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some("no_speech")
    );
}

/// A spoken [`SEND`] (asks, and the answer is yes) with phrases active,
/// as the given updates after key up.
fn spoken_with_phrases(updates: &[TranscriptUpdate]) -> H {
    let mic = Arc::new(Mic::default());
    let mut h = harness(ExecMode::Drive, Answer::new(true), move |p| {
        p.transcriber = Some(mic);
        p.phrases_active = true;
    });
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    h.heard(TranscriptUpdate::EndOfUtterance);
    for u in updates {
        h.heard(u.clone());
    }
    h
}

#[test]
fn a_final_with_its_heard_runs() {
    let h = spoken_with_phrases(&[
        TranscriptUpdate::Heard(SEND.into()),
        TranscriptUpdate::Final(SEND.into()),
    ]);
    assert_eq!(h.world.sent_messages().len(), 1, "{:?}", h.events());
}

#[test]
fn a_final_whose_heard_dropped_a_negation_is_matched_as_heard() {
    let h = spoken_with_phrases(&[
        TranscriptUpdate::Heard(format!("don't {SEND}")),
        TranscriptUpdate::Final(SEND.into()),
    ]);
    assert!(h.world.sent_messages().is_empty(), "{:?}", h.events());
}

#[test]
fn a_final_with_no_heard_while_phrases_are_active_runs_nothing() {
    let h = spoken_with_phrases(&[TranscriptUpdate::Final(SEND.into())]);
    assert!(h.world.sent_messages().is_empty());
    assert!(notices(&h)
        .iter()
        .any(|n| n == reflex_app::session::SAY_AGAIN));
}

#[test]
fn a_heard_is_not_reused_by_the_next_press() {
    let mut h = spoken_with_phrases(&[TranscriptUpdate::Heard(SEND.into())]);
    h.session.handle(Input::TranscriptClosed(1));
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    h.heard(TranscriptUpdate::EndOfUtterance);
    h.heard(TranscriptUpdate::Final(SEND.into()));
    assert!(h.world.sent_messages().is_empty(), "{:?}", h.events());
    assert!(notices(&h)
        .iter()
        .any(|n| n == reflex_app::session::SAY_AGAIN));
}
