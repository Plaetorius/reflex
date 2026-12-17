//! A step delivered but not verified is told to the model as such, with
//! the fresh tree, and not counted as a failed check; and the loop guard:
//! the step just delivered (ok, or delivered but not verified) is never
//! sent again on an unchanged screen. On the scripted provider and the
//! headless fixture app; one test runs the real executor over reads that
//! are always partial, the case seen in a real run.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_plan::{
    PlannerConfig, ScriptedProvider, TextPlanner, Turn, DELIVERED_UNVERIFIED, REPEATED_STEP,
};
use reflex_types::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const GOAL_MARIA: &str = r#"{"goal": "window.title contains \"Maria Garcia\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE_MARIA: &str = r#"{"action": {"type": "{person}"}, "slots": {"person": "Maria"}, "expect": "value(id=search) contains {person}"}"#;
const OPEN_ROW: &str = r#"{"action": {"ax_press": {"role": "Row", "title": "Maria Garcia"}}, "expect": "window.title contains \"Maria Garcia\""}"#;
const MUTE: &str =
    r#"{"action": {"ax_press": {"identifier": "mute"}}, "expect": "!(exists(id=nothing-here))"}"#;
const DONE: &str = r#"{"done": true}"#;

struct Screen(Arc<FixtureWorld>);

impl Observer for Screen {
    fn tree(&self) -> Option<AxTree> {
        self.0.snapshot(&fixture_app::app_id()).ok()
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn request(text: &str) -> PlanRequest {
    PlanRequest {
        request: text.into(),
        now_unix_ms: 1,
        app: Some(fixture_app::app_id()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    Turn::chunked(&t, 7)
}

fn slots(step: &PlanStep) -> SlotValues {
    step.slots
        .iter()
        .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
        .collect()
}

/// Performs each step on the world (when `perform`) and answers with
/// `answer(index)`; records the steps.
fn plan(
    p: &ScriptedProvider,
    world: &Arc<FixtureWorld>,
    perform: bool,
    answer: impl Fn(usize) -> Feedback,
) -> (Result<LlmUsage, PlanError>, TextPlanner, Vec<PlanStep>) {
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    planner.connect(&CancelToken::new()).expect("connect");
    let steps = Mutex::new(Vec::new());
    let w = world.clone();
    let mut exec = |ev: PlanEvent| {
        let PlanEvent::Step { step, .. } = ev else {
            return Feedback::Ok;
        };
        let mut steps = steps.lock().unwrap();
        if perform {
            let action = step.action.render(&slots(&step)).expect("validated");
            w.perform(Some(&fixture_app::app_id()), &action, false)
                .expect("perform");
        }
        steps.push(step);
        answer(steps.len())
    };
    let result = planner.plan(
        &request("open Maria"),
        &Screen(world.clone()),
        &CancelToken::new(),
        &mut exec,
    );
    (result, planner, steps.into_inner().unwrap())
}

fn unverified() -> Feedback {
    Feedback::CheckFailed(format!(
        "{DELIVERED_UNVERIFIED}timed out after 2000 ms; fresh state: unknown"
    ))
}

#[test]
fn the_marker_is_the_executors() {
    assert_eq!(DELIVERED_UNVERIFIED, reflex_act::DELIVERED_UNVERIFIED);
}

#[test]
fn delivered_not_verified_goes_back_with_the_fresh_tree_and_is_no_replan() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA]));
    p.push_turn(turn(&[TYPE_MARIA, OPEN_ROW, DONE]));
    let world = Arc::new(FixtureWorld::new());
    // The first step's check cannot be read; the rest pass.
    let (result, planner, steps) = plan(&p, &world, true, |i| {
        if i == 1 {
            unverified()
        } else {
            Feedback::Ok
        }
    });
    result.expect("the plan goes on and reaches the goal");
    let stats = planner.last_stats();
    assert_eq!(stats.unverified_steps, 1);
    assert_eq!(stats.replans, 0, "not counted as a failed check");
    assert!(!stats.repeat_refused);
    // The rest of the stale turn is not run.
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert_eq!(stats.discarded_steps, 1);
    let texts = p.texts().join("\n");
    assert!(
        texts.contains("step 1 at") && texts.contains("delivered; the check could not be read."),
        "{texts}"
    );
    assert!(texts.contains("Do not send the same step again"), "{texts}");
    assert!(
        texts.contains("FRESH ACCESSIBILITY TREE (captured"),
        "{texts}"
    );
    assert!(!texts.contains("check_failed"), "{texts}");
}

#[test]
fn the_same_step_again_after_ok_on_an_unchanged_screen_ends_the_plan() {
    // The search field starts focused: cmd+k leaves the screen as it was.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, FOCUS, DONE]));
    let world = Arc::new(FixtureWorld::new());
    let (result, planner, steps) = plan(&p, &world, true, |_| Feedback::Ok);
    match result {
        Err(PlanError::Malformed(why)) => assert_eq!(why, REPEATED_STEP),
        other => panic!("{other:?}"),
    }
    assert_eq!(steps.len(), 1, "sent once");
    assert!(planner.last_stats().repeat_refused);
}

#[test]
fn the_same_step_again_after_the_screen_changed_is_sent() {
    // Each typing changes the field: the same step is a new one.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, TYPE_MARIA, TYPE_MARIA, DONE]));
    let world = Arc::new(FixtureWorld::new());
    let (result, planner, steps) = plan(&p, &world, true, |_| Feedback::Ok);
    assert_eq!(steps.len(), 2, "{result:?} {:?}", p.texts());
    assert!(!planner.last_stats().repeat_refused);
}

#[test]
fn the_same_step_again_after_a_failed_check_is_a_replan_not_a_repeat() {
    // A check that failed did not do its job: trying again is allowed.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    p.push_turn(turn(&[FOCUS, DONE]));
    let world = Arc::new(FixtureWorld::new());
    let (_, planner, steps) = plan(&p, &world, false, |i| {
        if i == 1 {
            Feedback::CheckFailed("expected focused(id=search)".into())
        } else {
            Feedback::Ok
        }
    });
    assert_eq!(steps.len(), 2);
    let stats = planner.last_stats();
    assert!(!stats.repeat_refused);
    assert!(stats.replans >= 1);
}

/// The world's reads, always partial, nowhere said where: no check that
/// needs the whole tree can be told.
struct Partial(Arc<FixtureWorld>);

impl AxSource for Partial {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.0.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.0.snapshot(app)?;
        tree.partial = true;
        tree.cuts.clear();
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.0.subscribe(app)
    }
}

#[test]
fn a_press_the_executor_cannot_verify_is_not_pressed_again() {
    // The real run: the press was delivered, its check unreadable; the
    // model asks for the same press, on the same screen. It is not sent.
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = Arc::new(Partial(world.clone()));
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::default()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build();
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, MUTE]));
    p.push_turn(turn(&[MUTE, DONE]));
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    planner.connect(&CancelToken::new()).expect("connect");
    let ctx = RunContext::new("p1", "repeat", Tier::Plan).with_app(APP_ID);
    let feedbacks = Mutex::new(Vec::new());
    let mut on_event = |ev: PlanEvent| {
        let PlanEvent::Step { step, .. } = ev else {
            return Feedback::Ok;
        };
        let (_, fb) = exec.run_plan_step(&step, &ctx, 0, &CancelToken::new());
        feedbacks.lock().unwrap().push(fb.clone());
        fb
    };
    let result = planner.plan(
        &request("mute it"),
        &Screen(world.clone()),
        &CancelToken::new(),
        &mut on_event,
    );
    let feedbacks = feedbacks.into_inner().unwrap();
    assert_eq!(feedbacks.len(), 1, "{result:?} {:?}", p.texts());
    assert!(
        matches!(&feedbacks[0], Feedback::CheckFailed(t) if t.starts_with(DELIVERED_UNVERIFIED)),
        "{feedbacks:?}"
    );
    assert_eq!(world.action_log().len(), 1, "pressed once");
    // The fixture's mute toggled, so the screen changed after the press;
    // what the guard compares is the screen after the press with the
    // screen when the press is asked again: unchanged.
    match result {
        Err(PlanError::Malformed(why)) => assert_eq!(why, REPEATED_STEP),
        other => panic!("{other:?}"),
    }
    let stats = planner.last_stats();
    assert_eq!(stats.unverified_steps, 1);
    assert_eq!(stats.replans, 0);
    assert!(stats.repeat_refused);
}
