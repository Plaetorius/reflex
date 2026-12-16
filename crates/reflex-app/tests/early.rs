//! "Start before I finish speaking" (`act_early`, off by default): a clear,
//! safe request starts while the talk key is still held once the same match
//! has held for the configured time; everything else waits for the end of
//! the utterance as before. More words that change the meaning are handled
//! by the existing correction rule: the early run is undone by its opposite.
//! Against the headless fixture world with test-owned routines; nothing
//! real is touched.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::early::Wait;
use reflex_app::session::{Loaded, StoreLoader};
use reflex_app::settings::SessionSetting;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, UiEvent};
use reflex_types::{ExecMode, Routine, StepAction, TranscriptEvent, TranscriptUpdate, VoiceError};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

/// Two opposite key presses that ask nothing, one with no opposite, one
/// with a risky step, one irreversible.
const ROUTINES: &[&str] = &[
    r#"id: early.panel_show
triggers: ["show the fixture side panel"]
opposites: ["hide the fixture side panel"]
reversible: true
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+]" }
"#,
    r#"id: early.panel_hide
triggers: ["hide the fixture side panel"]
opposites: ["show the fixture side panel"]
reversible: true
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+[" }
"#,
    r#"id: early.refresh
triggers: ["refresh the fixture side panel"]
reversible: true
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+r" }
"#,
    // Its check never holds in the fixture: the run fails and would
    // escalate.
    r#"id: early.flip
triggers: ["flip the fixture side panel"]
opposites: ["hide the fixture side panel"]
reversible: true
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+]", expect: 'value(id=mute) == "1"', timeout_ms: 100 }
"#,
    // A routine with a declared risk cannot be marked reversible.
    r#"id: early.post
triggers: ["post the fixture side panel"]
opposites: ["hide the fixture side panel"]
reversible: false
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+return", risk: send }
"#,
    r#"id: early.wipe
triggers: ["wipe the fixture side panel"]
opposites: ["show the fixture side panel"]
reversible: false
source: app_map
status: active
routes:
  - via: ui
    steps:
      - { press: "cmd+e" }
"#,
];

/// The fixture's routines and the ones above.
struct Loader(FixtureLoader);

impl StoreLoader for Loader {
    fn store(&self) -> Option<Arc<dyn reflex_types::Store>> {
        self.0.store()
    }
    fn load(&self) -> Result<Loaded, String> {
        let loaded = self.0.load()?;
        for y in ROUTINES {
            let r: Routine = serde_yaml_ng::from_str(y).map_err(|e| e.to_string())?;
            loaded.store.put_routine(&r).map_err(|e| e.to_string())?;
        }
        Ok(loaded)
    }
}

/// Records each request it is asked to plan; plans nothing.
#[derive(Default)]
struct Spy(Mutex<Vec<String>>);

impl reflex_types::Planner for Spy {
    fn backend(&self) -> reflex_types::PlanBackend {
        reflex_types::PlanBackend::Text
    }
    fn connect(
        &self,
        _: &reflex_types::CancelToken,
    ) -> Result<std::time::Duration, reflex_types::PlanError> {
        Ok(std::time::Duration::ZERO)
    }
    fn plan(
        &self,
        request: &reflex_types::PlanRequest,
        _: &dyn reflex_types::Observer,
        _: &reflex_types::CancelToken,
        _: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        self.0.lock().unwrap().push(request.request.clone());
        Err(reflex_types::PlanError::MissingInput("spy".into()))
    }
}

struct Mic;

impl reflex_types::Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<reflex_types::AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<reflex_types::UtteranceSound> {
        None
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(early: bool) -> H {
    harness_with(early, |_| {})
}

fn harness_with(early: bool, f: impl FnOnce(&mut reflex_app::session::Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(reflex_act::AutoConfirmer::yes()),
        recorder.clone(),
    )
    .unwrap();
    parts.loader = Arc::new(Loader(FixtureLoader::new().unwrap()));
    parts.transcriber = Some(Arc::new(Mic));
    parts.early.enabled = early;
    f(&mut parts);
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    let session = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
    }
}

impl H {
    fn partial(&mut self, text: &str, at: u64) {
        self.session.handle(Input::Transcript(TranscriptEvent {
            at_unix_ms: at,
            update: TranscriptUpdate::Partial(text.into()),
        }));
    }
    /// Key up, the end of the utterance and the final.
    fn end(&mut self, text: &str) {
        self.session.handle(Input::TalkUp);
        self.session.handle(Input::Transcript(TranscriptEvent {
            at_unix_ms: 99_000,
            update: TranscriptUpdate::EndOfUtterance,
        }));
        self.session.handle(Input::Transcript(TranscriptEvent {
            at_unix_ms: 99_100,
            update: TranscriptUpdate::final_text(text),
        }));
    }
    /// The keys pressed in the fixture, in order.
    fn presses(&self) -> Vec<String> {
        self.world
            .action_log()
            .into_iter()
            .filter_map(|e| match e.action {
                StepAction::Press(c) => Some(c),
                _ => None,
            })
            .collect()
    }
    /// Anything sent to the fixture.
    fn sent(&self) -> usize {
        self.world.action_log().len()
    }
    fn started_early(&self) -> bool {
        self.events.lock().unwrap().iter().any(|e| {
            matches!(e, UiEvent::Step(s) if s.starts_with("started before you finished speaking"))
        })
    }
    fn outcomes(&self) -> Vec<Option<String>> {
        self.recorder
            .requests()
            .iter()
            .map(|r| r.outcome.clone())
            .collect()
    }
}

const SHOW: &str = "show the fixture side panel";

#[test]
fn off_by_default_nothing_starts_before_the_key_is_released() {
    let mut h = harness(false);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 5000);
    assert_eq!(h.sent(), 0);
    h.end(SHOW);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    assert!(!h.started_early());
    assert_eq!(h.outcomes(), vec![Some("done".to_owned())]);
}

#[test]
fn a_clear_safe_match_held_long_enough_starts_before_the_key_is_released_and_runs_once() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1200);
    assert_eq!(h.sent(), 0, "held 200 ms of 300");
    h.partial(SHOW, 1300);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    assert!(h.started_early());
    // The end of the utterance and the final agree: not run a second time.
    h.end(SHOW);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    assert_eq!(h.outcomes(), vec![Some("done".to_owned())]);
}

#[test]
fn a_changed_match_starts_the_wait_again() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial("refresh the", 1200);
    h.partial(SHOW, 1350);
    h.partial(SHOW, 1500);
    assert_eq!(h.sent(), 0, "held 150 ms since it came back");
    h.partial(SHOW, 1650);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
}

#[test]
fn the_timer_starts_it_when_no_newer_partial_comes() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    // A stale check (another utterance, another match) starts nothing.
    h.session.handle(Input::EarlyCheck(7, 1));
    h.session.handle(Input::EarlyCheck(1, 99));
    assert_eq!(h.sent(), 0);
    h.session.handle(Input::EarlyCheck(1, 1));
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    h.end(SHOW);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
}

#[test]
fn more_words_that_change_the_meaning_undo_it_by_the_correction_rule() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1400);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    // The words went on: no longer the request that started.
    h.partial("show the fixture side panel of the other window", 1800);
    h.end("show the fixture side panel of the other window");
    // Its opposite undid it.
    assert_eq!(h.presses(), vec!["cmd+]".to_owned(), "cmd+[".to_owned()]);
    assert_eq!(h.outcomes(), vec![Some("heard_differently".to_owned())]);
}

#[test]
fn a_different_request_at_the_end_undoes_the_early_one_then_runs() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1400);
    h.partial("refresh the fixture side panel", 1800);
    h.end("refresh the fixture side panel");
    assert_eq!(
        h.presses(),
        vec!["cmd+]".to_owned(), "cmd+[".to_owned(), "cmd+r".to_owned()]
    );
}

#[test]
fn a_shortcut_with_the_talk_key_undoes_an_early_start() {
    let mut h = harness(true);
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1400);
    h.session.handle(Input::TalkCancel);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned(), "cmd+[".to_owned()]);
}

/// Each never starts before the key is released, however long it holds,
/// for the reason given.
fn waits(text: &str, why: Wait) {
    let mut h = harness(true);
    assert_eq!(h.session.early_verdict(text), Err(why), "{text}");
    h.session.handle(Input::TalkDown);
    for at in [1000, 1400, 2000, 5000] {
        h.partial(text, at);
    }
    h.session.handle(Input::EarlyCheck(1, 1));
    assert_eq!(h.sent(), 0, "{text}: started early");
    assert!(!h.started_early(), "{text}");
}

#[test]
fn irreversible_requests_never_start_early() {
    // Not reversible, by the routine.
    waits("wipe the fixture side panel", Wait::Irreversible);
    // Irreversible by its verb (delete).
    waits("reset the fixture app", Wait::Irreversible);
}

#[test]
fn risky_slotted_app_and_unclear_requests_never_start_early() {
    // A declared risk (such a routine cannot be marked reversible).
    waits("post the fixture side panel", Wait::Irreversible);
    // A slot still being spoken.
    waits("send hello to maria garcia in fixture", Wait::Slots);
    waits("search for maria in fixture", Wait::Slots);
    // Opens or quits an app: no safe undo.
    waits("open the fixture app", Wait::RiskyStep);
    waits("quit the fixture app", Wait::Irreversible);
    // Sets a value: the gate would ask (secure state unknown before the run).
    waits("mute fixture", Wait::GateAsks);
    // No opposite: nothing could undo it.
    waits("refresh the fixture side panel", Wait::NoSafeUndo);
    // Negated, and words matched only loosely.
    waits("don't show the fixture side panel", Wait::Negated);
    waits("show the fixtur side panel", Wait::Loose);
}

#[test]
fn a_short_press_checked_for_confidence_waits_for_its_end() {
    let mut h = harness_with(true, |p| {
        p.press.verdict = Some(Arc::new(|_| None));
    });
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1400);
    assert_eq!(h.sent(), 0, "held less than a short press");
    h.end(SHOW);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
}

#[test]
fn the_setting_switches_it_on_and_off() {
    let mut h = harness(false);
    h.session
        .handle(Input::Setting(SessionSetting::ActEarly(true)));
    h.session.handle(Input::TalkDown);
    h.partial(SHOW, 1000);
    h.partial(SHOW, 1400);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    h.end(SHOW);
    h.session
        .handle(Input::Setting(SessionSetting::ActEarly(false)));
    h.session.handle(Input::TalkDown);
    h.partial("hide the fixture side panel", 1000);
    h.partial("hide the fixture side panel", 1400);
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
}

#[test]
fn a_typed_request_never_starts_early() {
    let mut h = harness(true);
    h.session.handle(Input::Typed(SHOW.into()));
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()]);
    assert!(!h.started_early());
}

#[test]
fn a_failing_early_run_calls_no_model_before_the_key_is_released() {
    let spy = Arc::new(Spy::default());
    let p = spy.clone();
    let mut h = harness_with(true, move |parts| {
        parts.planner = Some(p);
        parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    });
    let flip = "flip the fixture side panel";
    h.session.handle(Input::TalkDown);
    h.partial(flip, 1000);
    h.partial(flip, 1400);
    assert!(h.started_early());
    assert_eq!(h.presses(), vec!["cmd+]".to_owned()], "ran early");
    assert!(spy.0.lock().unwrap().is_empty(), "no model while held");
    h.partial(flip, 1800);
    assert!(spy.0.lock().unwrap().is_empty(), "no model while held");
    // After the release the routine runs as usual, and escalates with the
    // words of the whole request, once at most.
    h.end(flip);
    assert_eq!(h.presses().len(), 2, "{:?}", h.presses());
    let asked = spy.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked.iter().all(|t| t == flip), "{asked:?}");
}
