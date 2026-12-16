//! Learning (`learn.enabled`): a step-planned request in the fixture app
//! (on `fallback.plan_apps`) whose every step passed its check is lifted,
//! off the request path, into a routine stored in shadow; that routine
//! then runs only after "I learned this from last time: ... Run it?",
//! earns `active` after a replay with another value and two clean runs,
//! and is demoted by a failed check. On the scripted provider against the
//! headless fixture world: no network, no key, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::fallback::{stats_of, step_loop_planner};
use reflex_app::learn::{LearnBudget, LearnParts, LearnSource};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{
    ActError, AppId, Confirmer, ExecMode, GateDecision, InputSink, Routine, Source,
    Status as RoutineStatus, StepAction, Store,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A word no routine knows, typed into the search field: it stands for
/// what a request carries, and must never reach a log or the store.
const SECRET: &str = "quillfeather";
const REQUEST: &str = "zorp quillfeather";
const OTHER_REQUEST: &str = "zorp wei";

const GOAL: &str = r#"{"goal": "value(id=search) contains \"quillfeather\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE_WORD: &str = r#"{"action": {"type": "{word}"}, "slots": {"word": "quillfeather"}, "expect": "value(id=search) contains {word}"}"#;
const DONE: &str = r#"{"done": true}"#;

fn plan_turn() -> Turn {
    Turn::chunked(&format!("{GOAL}\n{FOCUS}\n{TYPE_WORD}\n{DONE}\n"), 7)
}

/// The model's lift of the plan above: the same two steps with the word
/// as a slot.
fn lift_turn() -> Turn {
    let answer = serde_json::json!({
        "routine": {
            "id": "learned",
            "triggers": ["zorp {word}"],
            "negatives": [],
            "opposites": [],
            "slots": {"word": {"type": "String"}},
            "goal": "value(id=search) contains {word}",
            "reversible": true,
            "routes": [{"via": "ui", "steps": [
                {"press": "cmd+k", "expect": "focused(id=search)"},
                {"type": "{word}", "expect": "value(id=search) contains {word}"}
            ]}]
        },
        "bindings": {"word": SECRET}
    });
    Turn::text(&answer.to_string())
}

/// Says yes or no, and keeps every question.
struct Answer {
    yes: AtomicBool,
    asked: Mutex<Vec<String>>,
}

impl Confirmer for Answer {
    fn confirm(&self, question: &str, _: &GateDecision) -> bool {
        self.asked.lock().unwrap().push(question.to_owned());
        self.yes.load(Ordering::SeqCst)
    }
}

/// The fixture's input, dropping typed text (and saying it was delivered)
/// while `fail` is set: the step's check then fails.
struct Breakable {
    inner: Arc<dyn InputSink>,
    fail: AtomicBool,
}

impl InputSink for Breakable {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        if self.fail.load(Ordering::SeqCst) && matches!(action, StepAction::Type(_)) {
            return Ok(());
        }
        self.inner.perform(app, action, background)
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    answer: Arc<Answer>,
    store: Arc<dyn Store>,
    checker: Arc<Breakable>,
}

/// A session planning steps in the fixture on `provider`, learning when
/// `learn` is on, with `budget` checked before each learning call.
fn harness(provider: &ScriptedProvider, learn: bool, budget: Option<LearnBudget>) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes: AtomicBool::new(true),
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
    let checker = Arc::new(Breakable {
        inner: parts.sink.clone(),
        fail: AtomicBool::new(false),
    });
    parts.sink = checker.clone();
    let store = parts.loader.store().unwrap();
    let planner = step_loop_planner(Arc::new(provider.clone()), Some(store.clone()));
    parts.plan_stats = Some(stats_of(&planner));
    parts.planner = Some(planner);
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    parts.learn = LearnParts {
        enabled: learn,
        source: Some(LearnSource {
            provider: Arc::new(provider.clone()),
            budget,
        }),
        ..Default::default()
    };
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
        answer,
        store,
        checker,
    }
}

impl H {
    /// Types a request on a fresh fixture window (so a goal never already
    /// holds from the run before).
    fn typed(&mut self, text: &str) -> Option<Status> {
        self.world.reset();
        self.events.lock().unwrap().clear();
        self.session.handle(Input::Typed(text.into()));
        self.session.wait_learning();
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

    fn learned(&self) -> Vec<Routine> {
        self.store
            .all_routines(None)
            .unwrap()
            .into_iter()
            .filter(|r| r.source == Source::Learned)
            .collect()
    }

    fn notices(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    fn asked(&self) -> Vec<String> {
        self.answer.asked.lock().unwrap().clone()
    }
}

fn done(s: &Option<Status>) -> bool {
    matches!(s, Some(Status::Done { dry_run: false, .. }))
}

/// Learns from one planned request; returns the harness.
fn learned_once() -> (H, ScriptedProvider) {
    let p = ScriptedProvider::new();
    p.push_turn(plan_turn());
    p.push_turn(lift_turn());
    let mut h = harness(&p, true, None);
    let s = h.typed(REQUEST);
    assert!(done(&s), "{s:?} {:?}", h.events.lock().unwrap());
    let learned = h.learned();
    assert_eq!(learned.len(), 1, "{:?}", h.notices());
    (h, p)
}

#[test]
fn a_verified_planned_request_is_learned_in_shadow() {
    let (h, p) = learned_once();
    let r = &h.learned()[0];
    assert_eq!(r.status, RoutineStatus::Shadow);
    assert_eq!(r.triggers, vec!["zorp {word}".to_owned()]);
    assert!(!r.reversible, "a learned routine is never reversible");
    assert_eq!(p.commits(), 2, "one plan turn, one lift turn");
    // What was sent to lift: the request and its steps, never a tree.
    let sent = p.texts().join("\n");
    assert!(!sent.contains("private transcript"), "no window text sent");
    assert!(h
        .notices()
        .iter()
        .any(|n| n.starts_with("Learned a routine")));
}

#[test]
fn nothing_is_learned_when_learning_is_off() {
    let p = ScriptedProvider::new();
    p.push_turn(plan_turn());
    p.push_turn(lift_turn());
    let mut h = harness(&p, false, None);
    assert!(done(&h.typed(REQUEST)));
    assert!(h.learned().is_empty());
    assert_eq!(p.commits(), 1, "only the plan: no lift call");
}

#[test]
fn nothing_is_learned_from_an_unverified_run() {
    let p = ScriptedProvider::new();
    p.push_turn(plan_turn());
    p.push_turn(lift_turn());
    let mut h = harness(&p, true, None);
    // Typed text is lost: its check fails, the run is not verified.
    h.checker.fail.store(true, Ordering::SeqCst);
    let s = h.typed(REQUEST);
    assert!(!done(&s), "{s:?}");
    assert!(h.learned().is_empty());
    // The planner may re-plan; learning is never tried.
    assert!(
        !h.notices().iter().any(|n| n.contains("earned")),
        "{:?}",
        h.notices()
    );
    let _ = p;
}

#[test]
fn nothing_is_learned_over_the_spend_cap() {
    let p = ScriptedProvider::new();
    p.push_turn(plan_turn());
    p.push_turn(lift_turn());
    let budget: LearnBudget = Arc::new(|| Err("Daily budget reached".to_owned()));
    let mut h = harness(&p, true, Some(budget));
    assert!(done(&h.typed(REQUEST)));
    assert!(h.learned().is_empty());
    assert_eq!(p.commits(), 1, "no lift call over the cap");
    assert!(h
        .notices()
        .iter()
        .any(|n| n == "Not learned: Daily budget reached"));
}

#[test]
fn a_shadow_routine_asks_first_and_runs_only_on_yes() {
    let (mut h, p) = learned_once();
    let before = h.asked().len();
    h.answer.yes.store(false, Ordering::SeqCst);
    let s = h.typed(OTHER_REQUEST);
    assert!(!done(&s), "declined: {s:?}");
    let asked = h.asked();
    assert_eq!(asked.len(), before + 1);
    assert!(
        asked[before].starts_with("I learned this from last time: ")
            && asked[before].ends_with(". Run it?"),
        "{asked:?}"
    );
    assert_eq!(h.world.model().search(), "", "nothing typed");
    assert_eq!(p.commits(), 2, "not sent to the planner either");
    // A no proves nothing.
    assert_eq!(h.learned()[0].status, RoutineStatus::Shadow);
    assert!(!h.learned()[0].promotion.replay_ok);

    h.answer.yes.store(true, Ordering::SeqCst);
    let s = h.typed(OTHER_REQUEST);
    assert!(done(&s), "{s:?} {:?}", h.events.lock().unwrap());
    assert_eq!(h.world.model().search(), "wei");
    assert_eq!(p.commits(), 2, "tier 1 ran it, no model call");
}

#[test]
fn clean_runs_with_another_value_promote_it_and_then_it_stops_asking() {
    let (mut h, _p) = learned_once();
    // The same value as learned proves nothing about generalising.
    assert!(done(&h.typed(REQUEST)));
    let r = &h.learned()[0];
    assert_eq!(r.status, RoutineStatus::Shadow);
    assert!(!r.promotion.replay_ok);
    // A replay with another value, then two clean runs.
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert!(h.learned()[0].promotion.replay_ok);
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert_eq!(h.learned()[0].status, RoutineStatus::Shadow);
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert_eq!(h.learned()[0].status, RoutineStatus::Active);
    assert!(h
        .notices()
        .iter()
        .any(|n| n.contains("now runs without asking")));
    // Active, with no risky step: no question.
    let before = h.asked().len();
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert_eq!(h.asked().len(), before);
}

#[test]
fn a_failed_check_demotes_it() {
    let (mut h, _p) = learned_once();
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert!(h.learned()[0].promotion.replay_ok);
    h.checker.fail.store(true, Ordering::SeqCst);
    let s = h.typed(OTHER_REQUEST);
    assert!(!done(&s), "{s:?}");
    let r = &h.learned()[0];
    assert_eq!(r.status, RoutineStatus::Demoted);
    assert!(!r.promotion.replay_ok, "progress cleared");
    assert!(h
        .notices()
        .iter()
        .any(|n| n.contains("asks again before it runs")));
    // Demoted: asks again.
    h.checker.fail.store(false, Ordering::SeqCst);
    let before = h.asked().len();
    assert!(done(&h.typed(OTHER_REQUEST)));
    assert_eq!(h.asked().len(), before + 1);
}

#[test]
fn the_run_values_reach_no_log_and_no_store() {
    let (h, _p) = learned_once();
    // The store: the learned routine holds a placeholder, never the word.
    let routines = serde_json::to_string(&h.store.all_routines(None).unwrap()).unwrap();
    assert!(!routines.contains(SECRET), "store routines");
    let entities = format!("{:?}", h.store.entities().unwrap_or_default());
    assert!(!entities.contains(SECRET), "store entities");
    // The log: learning writes no record of its own (one per request).
    assert_eq!(h.recorder.requests().len(), 1);
    for r in h.recorder.records() {
        assert_ne!(r.tier, reflex_types::Tier::Reflex, "no extra run: {r:?}");
    }
    // What the user sees about learning names no value either.
    for n in h.notices() {
        assert!(!n.contains(SECRET), "{n}");
    }
}

/// Stores a copy of the learned routine under another id, with these
/// triggers and slots, and reloads.
fn store_copy(h: &mut H, id: &str, triggers: &[&str], slots: Option<serde_json::Value>) {
    let mut v = serde_json::to_value(&h.learned()[0]).unwrap();
    v["id"] = serde_json::json!(id);
    v["triggers"] = serde_json::json!(triggers);
    if let Some(slots) = slots {
        v["slots"] = slots;
    }
    let r: Routine = serde_json::from_value(v).unwrap();
    h.store.put_routine(&r).unwrap();
    h.session.handle(Input::Reload);
}

#[test]
fn an_active_learned_routine_never_runs_through_the_learned_path() {
    let (mut h, p) = learned_once();
    let id = h.learned()[0].id.clone();
    h.store.set_status(&id, RoutineStatus::Active).unwrap();
    h.session.handle(Input::Reload);
    // Misheard: tier 1 does not fire it with confidence, so it escalates;
    // the learned path must not run it (the planner, out of turns, fails).
    let before = h.asked().len();
    let s = h.typed("zorpity zorp quack wei");
    assert!(!done(&s), "{s:?}");
    assert_eq!(h.asked().len(), before, "{:?}", h.asked());
    assert_eq!(h.world.model().search(), "", "nothing typed");
    let _ = p;
}

#[test]
fn two_learned_candidates_run_nothing() {
    let (mut h, _p) = learned_once();
    store_copy(&mut h, "learned.copy", &["zorp {word}"], None);
    assert_eq!(h.learned().len(), 2);
    let before = h.asked().len();
    let s = h.typed(OTHER_REQUEST);
    assert!(!done(&s), "{s:?}");
    assert_eq!(h.asked().len(), before, "never asked: {:?}", h.asked());
    assert_eq!(h.world.model().search(), "");
}

#[test]
fn an_unresolved_slot_runs_nothing() {
    let (mut h, _p) = learned_once();
    // The only learned routine for these words takes a contact this
    // fixture does not know.
    let id = h.learned()[0].id.clone();
    store_copy(
        &mut h,
        "learned.contact",
        &["blorp {word}"],
        Some(
            serde_json::json!({"word": {"type": "Contact", "resolve": "entity_cache", "app": "fixture"}}),
        ),
    );
    let _ = id;
    let before = h.asked().len();
    let s = h.typed("blorp nobodyweknow");
    assert!(!done(&s), "{s:?}");
    assert_eq!(h.asked().len(), before, "never asked: {:?}", h.asked());
    assert_eq!(h.world.model().search(), "");
}
