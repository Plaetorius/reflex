//! The model picks an existing routine (D38) through the session, against
//! the headless fixture world, with a fake picker. No network.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::pick::RoutinePicker;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, Status, StoreLoader, UiEvent};
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick};
use reflex_types::{
    ActError, AppId, CancelToken, Confirmer, ExecMode, GateDecision, InputSink, LlmError,
    RoutineId, StepAction, Tier,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Answer = Box<dyn Fn(&CancelToken) -> Result<RoutinePick, PickError> + Send + Sync>;

/// A picker that records exactly what it was given.
struct FakePicker {
    answer: Answer,
    seen: Mutex<Vec<(String, Vec<RoutineOption>)>>,
}

impl FakePicker {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(FakePicker {
            answer,
            seen: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl RoutinePicker for FakePicker {
    fn pick(
        &self,
        request: &str,
        options: &[RoutineOption],
        cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        self.seen
            .lock()
            .unwrap()
            .push((request.to_owned(), options.to_vec()));
        (self.answer)(cancel)
    }
}

fn picks(id: &str, slots: &[(&str, &str)]) -> Answer {
    let pick = RoutinePick {
        routine: Some(RoutineId::from(id)),
        slots: slots
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        ..RoutinePick::default()
    };
    Box::new(move |_| Ok(pick.clone()))
}

/// Answers every prompt the same way and keeps what it was asked.
struct Prompt {
    yes: bool,
    asked: Mutex<Vec<String>>,
}

impl Confirmer for Prompt {
    fn confirm(&self, description: &str, _d: &GateDecision) -> bool {
        self.asked.lock().unwrap().push(description.to_owned());
        self.yes
    }
}

/// The fixture sink, failing every action.
struct Broken;

impl InputSink for Broken {
    fn perform(
        &self,
        _app: Option<&AppId>,
        _action: &StepAction,
        _background: bool,
    ) -> Result<(), ActError> {
        Err(ActError::Platform("broken on purpose".into()))
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    prompt: Arc<Prompt>,
    loader: Arc<FixtureLoader>,
    kill: Arc<ManualKillSwitch>,
}

fn harness(
    mode: ExecMode,
    yes: bool,
    picker: Arc<FakePicker>,
    tweak: impl FnOnce(&mut reflex_app::Parts),
) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let prompt = Arc::new(Prompt {
        yes,
        asked: Mutex::new(Vec::new()),
    });
    let loader = Arc::new(FixtureLoader::new().unwrap());
    let kill = Arc::new(ManualKillSwitch::new());
    let mut parts = fixture_parts(world.clone(), mode, prompt.clone(), recorder.clone()).unwrap();
    parts.loader = loader.clone();
    parts.kill = kill.clone();
    parts.picker = Some(picker);
    // These tests are about the asked pick: "Did you mean …?" every time
    // (`tests/pick_auto.rs` has the picks that run straight away).
    parts.pick_auto_run = false;
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        events,
        world,
        recorder,
        prompt,
        loader,
        kill,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.session.handle(Input::Typed(text.into()));
    }
    fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    fn notices(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                UiEvent::Notice(n) => Some(n),
                _ => None,
            })
            .collect()
    }
    fn last_status(&self) -> Option<Status> {
        self.events().into_iter().rev().find_map(|e| match e {
            UiEvent::Status(s) if s.is_final() => Some(s),
            _ => None,
        })
    }
    fn outcomes(&self) -> Vec<Option<String>> {
        self.recorder
            .requests()
            .iter()
            .map(|r| r.outcome.clone())
            .collect()
    }
    fn learned(&self) -> Vec<String> {
        self.loader
            .learned_phrases()
            .unwrap()
            .into_iter()
            .map(|p| p.phrase)
            .collect()
    }
    fn asked(&self) -> Vec<String> {
        self.prompt.asked.lock().unwrap().clone()
    }
}

/// No trigger says this; the model picks the fixture's mute.
const QUIET: &str = "make the fixture quiet";

#[test]
fn an_accepted_pick_runs_is_learned_and_then_matches_at_tier_1() {
    let picker = FakePicker::new(picks("fixture.mute", &[]));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |_| {});
    h.typed(QUIET);
    assert_eq!(picker.calls(), 1);
    let n = h.notices();
    assert_eq!(n.first().map(String::as_str), Some("Thinking…"), "{n:?}");
    assert!(
        h.asked()
            .iter()
            .any(|a| a.starts_with("Did you mean: ") && a.ends_with('?')),
        "{:?}",
        h.asked()
    );
    assert!(
        matches!(h.last_status(), Some(Status::Done { dry_run: false, .. })),
        "{:?}",
        h.events()
    );
    assert!(!h.world.action_log().is_empty(), "the routine ran");
    assert!(
        n.contains(&format!("Learned: \u{201c}{QUIET}\u{201d}")),
        "{n:?}"
    );
    assert_eq!(h.learned(), vec![QUIET.to_string()]);
    let r = &h.recorder.requests()[0];
    assert_eq!(r.tier, Tier::Plan, "a model pick: {r:?}");
    assert_eq!(r.routine.as_ref().map(|x| x.as_str()), Some("fixture.mute"));
    assert_eq!(r.outcome.as_deref(), Some("done"));
    // The same wording again: tier 1, no call.
    h.typed(QUIET);
    assert_eq!(picker.calls(), 1, "{:?}", h.events());
    let r = &h.recorder.requests()[1];
    assert_eq!(r.tier, Tier::Reflex);
    // Muted already by the first run.
    assert_eq!(r.outcome.as_deref(), Some("goal_already_true"), "{r:?}");
    let p = &h.loader.learned_phrases().unwrap()[0];
    assert_eq!((p.successes, p.failures), (2, 0), "the tier 1 run counted");
}

#[test]
fn a_declined_pick_runs_nothing_learns_nothing_and_is_not_offered_again() {
    let picker = FakePicker::new(picks("fixture.mute", &[]));
    let mut h = harness(ExecMode::Drive, false, picker.clone(), |_| {});
    h.typed(QUIET);
    assert!(h.world.action_log().is_empty());
    assert!(h.learned().is_empty());
    h.typed(QUIET);
    assert_eq!(h.asked().len(), 1, "asked once: {:?}", h.asked());
    let seen = picker.seen.lock().unwrap();
    assert!(seen[0].1.iter().any(|o| o.id.as_str() == "fixture.mute"));
    assert!(
        !seen[1].1.iter().any(|o| o.id.as_str() == "fixture.mute"),
        "not offered again for the same wording"
    );
    drop(seen);
    assert_eq!(
        h.outcomes(),
        vec![Some("pick_declined".into()), Some("no_match".into())]
    );
}

#[test]
fn no_pick_is_no_match() {
    let picker = FakePicker::new(Box::new(|_| Ok(RoutinePick::default())));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |_| {});
    h.typed(QUIET);
    assert_eq!(picker.calls(), 1);
    assert!(h.asked().is_empty());
    assert_eq!(h.outcomes(), vec![Some("no_match".into())]);
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
}

#[test]
fn a_routine_that_was_not_offered_is_never_run() {
    let picker = FakePicker::new(picks("fixture.quit", &[]));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |_| {});
    h.typed(QUIET);
    assert!(h.asked().is_empty());
    assert!(h.world.action_log().is_empty());
    assert_eq!(h.outcomes(), vec![Some("no_match".into())]);
}

#[test]
fn irreversible_shadow_and_quit_routines_are_never_offered() {
    let picker = FakePicker::new(Box::new(|_| Ok(RoutinePick::default())));
    let mut h = harness(ExecMode::DryRun, true, picker.clone(), |_| {});
    h.typed("do something to the fixture please");
    let seen = picker.seen.lock().unwrap();
    let ids: Vec<&str> = seen[0].1.iter().map(|o| o.id.as_str()).collect();
    assert!(!ids.is_empty());
    assert!(ids.len() <= reflex_app::pick::MAX_ROUTINE_OPTIONS);
    for never in [
        "fixture.quit",
        "fixture.send_message",
        "fixture.delete_transcript",
        "fixture.close_conversation",
        "chrome.quit",
        "slack.send_dm",
    ] {
        assert!(!ids.contains(&never), "{never} offered: {ids:?}");
    }
    // Every shadow routine of the loaded maps, whichever they are today.
    let store = h.loader.load().unwrap().store;
    let shadows = store
        .all_routines(Some(reflex_types::Status::Shadow))
        .unwrap();
    assert!(!shadows.is_empty(), "the maps have shadow routines");
    for r in &shadows {
        assert!(!ids.contains(&r.id.as_str()), "{} offered", r.id);
    }
    assert!(ids.contains(&"fixture.mute"), "{ids:?}");
}

#[test]
fn exactly_the_request_and_the_options_are_sent() {
    let picker = FakePicker::new(Box::new(|_| Ok(RoutinePick::default())));
    let mut h = harness(ExecMode::DryRun, true, picker.clone(), |_| {});
    h.typed("Make the Fixture quiet");
    let seen = picker.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (request, options) = &seen[0];
    assert_eq!(request, "Make the Fixture quiet", "the typed line as is");
    for o in options {
        assert!(o.phrases.len() <= 3, "{o:?}");
        // No entity of the cache: the fixture's contacts.
        let text = format!("{} {:?}", o.sentence, o.phrases);
        for c in fixture_app::CONTACTS {
            assert!(!text.contains(c.name), "{text}");
        }
    }
    let open = options
        .iter()
        .find(|o| o.id.as_str() == "fixture.open_conversation")
        .expect("offered");
    assert_eq!(open.slots, vec!["person".to_string()]);
}

#[test]
fn a_pick_with_slots_fills_them_as_tier_1_would() {
    let picker = FakePicker::new(picks(
        "fixture.open_conversation",
        &[("person", "maria garcia")],
    ));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |_| {});
    h.typed("bring up maria garcia please");
    assert!(
        h.asked().iter().any(|a| a.contains("Maria Garcia")),
        "{:?}",
        h.asked()
    );
    assert!(
        matches!(h.last_status(), Some(Status::Done { .. })),
        "{:?}",
        h.events()
    );
    assert_eq!(h.learned(), vec!["bring up {person} please".to_string()]);
}

#[test]
fn dry_run_asks_shows_and_learns_nothing() {
    let picker = FakePicker::new(picks("fixture.mute", &[]));
    let mut h = harness(ExecMode::DryRun, true, picker.clone(), |_| {});
    h.typed(QUIET);
    assert_eq!(h.asked().len(), 1);
    assert!(
        h.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Step(s) if s.starts_with("would "))),
        "{:?}",
        h.events()
    );
    assert!(h.world.action_log().is_empty());
    assert!(h.learned().is_empty());
    assert!(!h.notices().iter().any(|n| n.starts_with("Learned")));
    h.typed(QUIET);
    assert_eq!(picker.calls(), 2, "nothing learned: asked again");
    assert_eq!(h.outcomes(), vec![Some("dry_run".into()); 2]);
}

#[test]
fn a_budget_refusal_says_so_and_is_no_match() {
    let picker = FakePicker::new(Box::new(|_| {
        Err(PickError::Budget(
            reflex_plan::anthropic::BudgetRefusal::Daily {
                spent_usd: 1.0,
                limit_usd: 1.0,
            },
        ))
    }));
    let mut h = harness(ExecMode::Drive, true, picker, |_| {});
    h.typed(QUIET);
    assert!(
        h.notices().contains(&"Daily budget reached".to_string()),
        "{:?}",
        h.events()
    );
    assert!(h.asked().is_empty());
    assert_eq!(h.outcomes(), vec![Some("no_match".into())]);
}

#[test]
fn esc_twice_during_the_pick_stops_it() {
    let picker = FakePicker::new(Box::new(|cancel| {
        let start = Instant::now();
        while !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(PickError::Llm(LlmError::Cancelled))
    }));
    let mut h = harness(ExecMode::Drive, true, picker, |_| {});
    let kill = h.kill.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        kill.request_stop();
    });
    let start = Instant::now();
    h.typed(QUIET);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert!(
        matches!(h.last_status(), Some(Status::Stopped)),
        "{:?}",
        h.events()
    );
    assert!(h.asked().is_empty());
    assert_eq!(h.outcomes(), vec![Some("stopped".into())]);
}

#[test]
fn a_learned_phrase_that_fails_twice_is_dropped() {
    let picker = FakePicker::new(Box::new(|_| Ok(RoutinePick::default())));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |p| {
        p.sink = Arc::new(Broken);
    });
    let learned = h
        .loader
        .learn_phrase(&reflex_types::LearnedPhrase {
            phrase: QUIET.into(),
            routine: RoutineId::from("fixture.mute"),
            origin: reflex_types::PhraseOrigin::ModelChoice,
            template: true,
            successes: 1,
            failures: 0,
            last_used_unix_ms: 0,
        })
        .unwrap();
    assert_eq!(learned, reflex_store::Learned::Added);
    h.session.handle(Input::Reload);
    h.typed(QUIET);
    assert_eq!(picker.calls(), 0, "tier 1: {:?}", h.events());
    assert_eq!(h.learned(), vec![QUIET.to_string()], "one failure: kept");
    h.typed(QUIET);
    assert!(h.learned().is_empty(), "two failures: dropped");
    assert!(
        h.notices().iter().any(|n| n.starts_with("Forgot")),
        "{:?}",
        h.notices()
    );
    // Gone from tier 1 too: the picker is asked now.
    h.typed(QUIET);
    assert_eq!(picker.calls(), 1);
}

#[test]
fn undo_right_after_a_learning_forgets_the_phrase() {
    let picker = FakePicker::new(picks("fixture.mute", &[]));
    let mut h = harness(ExecMode::Drive, true, picker.clone(), |_| {});
    h.typed(QUIET);
    assert_eq!(h.learned(), vec![QUIET.to_string()]);
    h.session.handle(Input::Undo);
    assert!(h.learned().is_empty());
    assert!(
        h.notices()
            .contains(&format!("Forgot \u{201c}{QUIET}\u{201d}")),
        "{:?}",
        h.notices()
    );
    // Forgotten: the next time the model is asked again.
    h.typed(QUIET);
    assert_eq!(picker.calls(), 2);
}

#[test]
fn a_tier_1_match_never_calls_the_picker() {
    let picker = FakePicker::new(picks("fixture.mute", &[]));
    let mut h = harness(ExecMode::DryRun, true, picker.clone(), |_| {});
    h.typed("mute fixture");
    assert_eq!(picker.calls(), 0);
    assert_eq!(h.outcomes()[0].as_deref(), Some("dry_run"));
}
