//! Step planning (`fallback.plan_steps`) switched on for the fixture app
//! only: the planner the app builds (`PlannerConfig::step_loop()`), the
//! `fallback.plan_apps` allowlist checked on the app in front before
//! anything is sent, the planner's goal passed to the executor, a risky
//! step stopped for confirmation, and the per-request spend cap. On the
//! scripted provider against the headless fixture world: no network, no
//! key, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::fallback::{stats_of, step_loop_planner};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, Confirmer, ExecMode, GateDecision, LlmUsage,
    RequestRecord, Tier,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

/// The only app id step planning is allowed for in tests and docs.
const FIXTURE_BUNDLE: &str = fixture_app::BUNDLE_ID;
const OTHER: &str = "com.example.other";
const UNMATCHED: &str = "rearrange the zebra sock drawer";

const GOAL_MARIA: &str = r#"{"goal": "window.title contains \"Maria Garcia\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE_MARIA: &str = r#"{"action": {"type": "{person}"}, "slots": {"person": "Maria"}, "expect": "value(id=search) contains {person}"}"#;
const OPEN_ROW: &str = r#"{"action": {"ax_press": {"role": "Row", "title": "Maria Garcia"}}, "expect": "window.title contains \"Maria Garcia\""}"#;
const DONE: &str = r#"{"done": true}"#;

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    Turn::chunked(&t, 7)
}

/// The fixture world, with the app in front set by the test.
struct Front {
    world: Arc<FixtureWorld>,
    front: Mutex<Option<AppId>>,
}

impl AxSource for Front {
    fn trusted(&self) -> bool {
        self.world.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        match self.front.lock().unwrap().clone() {
            Some(a) => Ok(a),
            None => self.world.frontmost(),
        }
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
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

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    source: Arc<Front>,
    answer: Arc<Answer>,
}

/// A session whose fallback is the step planner the app builds, on
/// `provider`, allowed in `plan_apps`.
fn harness(mode: ExecMode, yes: bool, provider: &ScriptedProvider, plan_apps: &[&str]) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes,
        asked: AtomicUsize::new(0),
    });
    let mut parts = fixture_parts(world.clone(), mode, answer.clone(), recorder.clone()).unwrap();
    let source = Arc::new(Front {
        world: world.clone(),
        front: Mutex::new(None),
    });
    parts.source = source.clone();
    parts.kill = Arc::new(ManualKillSwitch::new());
    let planner = step_loop_planner(Arc::new(provider.clone()), parts.loader.store());
    assert_eq!(
        planner.config(),
        &reflex_plan::PlannerConfig::step_loop(),
        "the app plans steps with the step loop's rules"
    );
    parts.plan_stats = Some(stats_of(&planner));
    parts.planner = Some(planner);
    parts.plan_apps = plan_apps.iter().map(|s| s.to_string()).collect();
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
        source,
        answer,
    }
}

impl H {
    fn typed(&mut self, text: &str) -> RequestRecord {
        self.session.handle(Input::Typed(text.into()));
        let all = self.recorder.requests();
        assert_eq!(all.len(), 1, "one record: {all:?}");
        all[0].clone()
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
}

#[test]
fn the_fixture_on_the_list_is_planned_and_the_goal_decides_success() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let mut h = harness(ExecMode::Drive, false, &p, &[FIXTURE_BUNDLE]);
    let r = h.typed(UNMATCHED);
    assert_eq!(r.tier, Tier::Plan);
    assert!(r.ok, "{r:?} {:?}", h.events.lock().unwrap());
    assert!(r.done_unix_ms.is_some());
    assert_eq!(
        h.world.open_conversation().map(|c| c.name),
        Some("Maria Garcia")
    );
    assert_eq!(p.commits(), 1, "one model turn");
    assert_eq!(h.answer.asked.load(Ordering::SeqCst), 0);
}

#[test]
fn an_empty_list_plans_nowhere_and_sends_nothing() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, DONE]));
    let mut h = harness(ExecMode::Drive, true, &p, &[]);
    let r = h.typed(UNMATCHED);
    assert!(!r.ok);
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::PLAN_NOT_ALLOWED)
    );
    assert_eq!(p.connect_attempts(), 0, "not even connected");
    assert!(p.texts().is_empty() && p.inputs().is_empty());
    assert!(h.world.action_log().is_empty());
}

#[test]
fn another_app_in_front_is_refused_before_anything_is_sent() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, DONE]));
    let mut h = harness(ExecMode::Drive, true, &p, &[FIXTURE_BUNDLE]);
    *h.source.front.lock().unwrap() = Some(AppId::from(OTHER));
    let r = h.typed(UNMATCHED);
    assert!(!r.ok);
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::PLAN_NOT_ALLOWED)
    );
    assert_eq!(p.connect_attempts(), 0);
    assert_eq!(p.commits(), 0);
    assert!(
        p.texts().is_empty() && p.inputs().is_empty(),
        "no tree sent"
    );
    assert!(h.world.action_log().is_empty());
    assert!(
        h.notices()
            .iter()
            .any(|n| n.starts_with("step planning is not allowed in")),
        "{:?}",
        h.notices()
    );
    // The pill says plainly why.
    assert_eq!(
        h.last_status(),
        Some(Status::Failed(reflex_app::session::PLAN_OFF_LINE.into()))
    );
}

#[test]
fn a_risky_step_stops_for_confirmation_and_a_no_sends_nothing() {
    let p = ScriptedProvider::new();
    let risky = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)", "risk": "send"}"#;
    p.push_turn(turn(&[GOAL_MARIA, risky, DONE]));
    let mut h = harness(ExecMode::Drive, false, &p, &[FIXTURE_BUNDLE]);
    let r = h.typed(UNMATCHED);
    assert_eq!(h.answer.asked.load(Ordering::SeqCst), 1, "the gate asked");
    assert!(!r.ok);
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::NOT_CONFIRMED)
    );
    assert!(h.world.action_log().is_empty(), "nothing delivered");
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
}

#[test]
fn a_goal_that_never_holds_is_a_failure() {
    let p = ScriptedProvider::new();
    // Focus only, then "done": the goal (Maria's conversation) is false.
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, DONE]));
    p.set_reactor(|_| Some(turn(&[DONE])));
    let mut h = harness(ExecMode::Drive, false, &p, &[FIXTURE_BUNDLE]);
    let r = h.typed(UNMATCHED);
    assert!(!r.ok, "{r:?}");
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::CHECK_FAILED),
        "the planner's goal error is a failed check: {r:?}"
    );
    assert!(
        matches!(h.last_status(), Some(Status::Failed(why)) if why.contains("goal did not hold")),
        "{:?}",
        h.last_status()
    );
}

#[test]
fn the_per_request_spend_cap_still_applies() {
    let p = ScriptedProvider::new();
    p.set_usage_per_turn(LlmUsage {
        calls: 1,
        tokens_in: 2_000,
        tokens_out: 100,
        cost_usd: Some(0.008),
    });
    // A model that keeps going without reaching the goal or saying done.
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    // It alternates two steps: asking for the same step twice in a row on
    // an unchanged screen ends the plan before the cap is reached.
    let flip = std::sync::atomic::AtomicBool::new(false);
    p.set_reactor(move |_| {
        let odd = flip.fetch_xor(true, std::sync::atomic::Ordering::SeqCst);
        Some(turn(&[if odd { FOCUS } else { TYPE_MARIA }]))
    });
    let mut h = harness(ExecMode::Drive, false, &p, &[FIXTURE_BUNDLE]);
    let r = h.typed(UNMATCHED);
    assert!(!r.ok);
    // $0.008 + $0.008; a third turn could pass $0.02: refused.
    assert_eq!(p.commits(), 2);
    assert!(
        matches!(h.last_status(), Some(Status::Failed(why)) if why.contains("budget")),
        "{:?}",
        h.last_status()
    );
}

#[test]
fn a_plan_that_moves_to_an_app_off_the_list_stops_before_the_launch() {
    // A plan may move between apps (each step acts on the app it moved
    // to), but only between apps on the list: the launch of another app
    // is refused and nothing of it is sent or read.
    let p = ScriptedProvider::new();
    let launch_other = r#"{"action": {"launch": "com.example.other"}, "expect": "frontmost(\"com.example.other\")"}"#;
    p.push_turn(turn(&[GOAL_MARIA, launch_other, FOCUS, DONE]));
    let mut h = harness(ExecMode::Drive, true, &p, &[FIXTURE_BUNDLE]);
    let r = h.typed(UNMATCHED);
    assert!(!r.ok, "{r:?}");
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::PLAN_NOT_ALLOWED),
        "{:?}",
        h.events.lock().unwrap()
    );
    assert!(h.world.action_log().is_empty(), "nothing delivered");
    assert!(
        h.notices()
            .iter()
            .any(|n| n.starts_with("step planning is not allowed in")),
        "{:?}",
        h.notices()
    );
}
