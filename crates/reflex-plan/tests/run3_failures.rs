//! Causes found in the third comparison run, each through the scripted
//! provider with hand-built trees: a launch that brings another app forward
//! gets that app's tree at once, an empty turn after steps is asked again, a
//! goal that a partial tree cannot settle ends as unknown without replans,
//! moving keys may repeat on an unchanged tree, predicate hints, and the
//! prompt lines for unattended runs.

use reflex_plan::prompt::GLOBAL_CALLS_TEXT;
use reflex_plan::{
    PlanStats, PlannerConfig, ScriptedProvider, TextPlanner, Turn, Validator, EMPTY_TURN,
};
use reflex_types::*;
use std::sync::{Arc, Mutex};

/// Which app is in front and what was typed in its document.
#[derive(Default)]
struct Desk {
    beta: bool,
    typed: String,
    partial: bool,
}

fn app_tree(app: &str, title: &str, value: &str, partial: bool) -> AxTree {
    let mut field = AxNode::new("TextArea");
    field.identifier = Some("doc".into());
    field.focused = true;
    field.value = Some(value.into());
    let mut window = AxNode::new("Window");
    window.title = Some(title.into());
    window.children = vec![field];
    let mut root = AxNode::new("Application");
    root.title = Some(title.into());
    root.children = vec![window];
    AxTree {
        app: app.into(),
        captured_unix_ms: 1,
        partial,
        cuts: vec![],
        root,
        pid: Some(1),
        frontmost: true,
        window_title: Some(title.into()),
    }
}

struct Observe(Arc<Mutex<Desk>>);

impl Observer for Observe {
    fn tree(&self) -> Option<AxTree> {
        let d = self.0.lock().unwrap();
        Some(if d.beta {
            app_tree("beta", "Beta pad", &d.typed, d.partial)
        } else {
            app_tree("alpha", "Alpha list", "", d.partial)
        })
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

struct Outcome {
    result: Result<LlmUsage, PlanError>,
    texts: String,
    stats: PlanStats,
    steps: Vec<StepAction>,
    desk: Arc<Mutex<Desk>>,
}

fn run(turns: &[&[&str]], app: &str, desk: Desk) -> Outcome {
    let p = ScriptedProvider::new();
    for lines in turns {
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        p.push_turn(Turn::text(&text));
    }
    let planner = TextPlanner::new(
        Arc::new(p.clone()),
        PlannerConfig {
            plan_apps: Some(vec!["alpha".into(), "beta".into()]),
            ..PlannerConfig::step_loop()
        },
    );
    planner.connect(&CancelToken::new()).unwrap();
    let desk = Arc::new(Mutex::new(desk));
    let d = desk.clone();
    let steps = Arc::new(Mutex::new(Vec::new()));
    let s = steps.clone();
    let mut on_event = |ev: PlanEvent| {
        if let PlanEvent::Step { step, .. } = ev {
            s.lock().unwrap().push(step.action.clone());
            let mut d = d.lock().unwrap();
            match step.action {
                StepAction::Launch(_) => d.beta = true,
                StepAction::Type(t) => d.typed.push_str(&t),
                _ => {}
            }
        }
        Feedback::Ok
    };
    let request = PlanRequest {
        request: "write the words in the pad".into(),
        now_unix_ms: 1,
        app: Some(app.into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let result = planner.plan(
        &request,
        &Observe(desk.clone()),
        &CancelToken::new(),
        &mut on_event,
    );
    let steps = steps.lock().unwrap().clone();
    Outcome {
        result,
        texts: p.texts().join("\n"),
        stats: planner.last_stats(),
        steps,
        desk,
    }
}

const GOAL_HELLO: &str = r#"{"goal": "value(id=doc) contains \"hello\""}"#;
const LAUNCH_BETA: &str = r#"{"action": {"launch": "beta"}, "expect": "frontmost(beta)"}"#;
const TYPE_HELLO: &str =
    r#"{"action": {"type": "hello"}, "expect": "value(id=doc) contains \"hello\""}"#;
const DONE: &str = r#"{"done": true}"#;

#[test]
fn a_launch_that_brings_another_app_forward_ends_the_turn_with_its_tree() {
    // The first turn was written on alpha's tree: the typing after the
    // launch was meant for a window the model had not seen.
    let stale =
        r#"{"action": {"type": "stale words"}, "expect": "value(id=doc) contains \"stale\""}"#;
    let o = run(
        &[&[GOAL_HELLO, LAUNCH_BETA, stale, DONE], &[TYPE_HELLO, DONE]],
        "alpha",
        Desk::default(),
    );
    o.result.expect("the goal holds in beta");
    assert_eq!(o.stats.app_switches, 1);
    assert_eq!(o.stats.goal_reached, Some(true));
    assert_eq!(o.stats.turns, 2);
    let typed = o.desk.lock().unwrap().typed.clone();
    assert_eq!(typed, "hello", "the stale step was not run");
    assert_eq!(o.steps.len(), 2, "{:?}", o.steps);
    assert!(o.texts.contains("beta is in front now"), "{}", o.texts);
    assert!(o.texts.contains("Beta pad"), "{}", o.texts);
}

#[test]
fn staying_in_the_same_app_is_no_switch() {
    let o = run(
        &[&[GOAL_HELLO, TYPE_HELLO, DONE]],
        "beta",
        Desk {
            beta: true,
            ..Desk::default()
        },
    );
    o.result.unwrap();
    assert_eq!(o.stats.app_switches, 0);
    assert_eq!(o.stats.turns, 1);
}

#[test]
fn an_empty_turn_after_steps_is_asked_again_and_the_plan_goes_on() {
    let goal = r#"{"goal": "value(id=doc) contains \"hello world\""}"#;
    let rest = r#"{"action": {"type": " world"}, "expect": "value(id=doc) contains \"world\""}"#;
    let o = run(
        &[&[goal, TYPE_HELLO, DONE], &[], &[rest, DONE]],
        "beta",
        Desk {
            beta: true,
            ..Desk::default()
        },
    );
    o.result.expect("the third turn finishes the plan");
    assert_eq!(o.stats.empty_turns, 1);
    assert_eq!(o.stats.turns, 3);
    assert_eq!(o.desk.lock().unwrap().typed, "hello world");
    assert!(o.texts.contains(EMPTY_TURN.trim_end()), "{}", o.texts);
}

#[test]
fn a_goal_a_partial_tree_cannot_settle_ends_as_unknown_without_replans() {
    // "No Sidebar window" cannot be proven on a tree read only in part,
    // and nothing in it refutes the goal either.
    let goal = r#"{"goal": "!exists(role=Window, title=\"Sidebar\")"}"#;
    let key = r#"{"action": {"press": "cmd+alt+s"}, "expect": "exists(role=Window)"}"#;
    let o = run(
        &[&[goal, key, DONE], &[key, DONE], &[key, DONE]],
        "beta",
        Desk {
            beta: true,
            partial: true,
            ..Desk::default()
        },
    );
    match o.result {
        Err(PlanError::GoalNotReached { .. }) => {}
        other => panic!("{other:?}"),
    }
    assert!(o.stats.goal_unknown);
    assert_eq!(o.stats.goal_reached, None);
    assert_eq!(o.stats.turns, 1, "no turn spent on what cannot be read");
}

#[test]
fn moving_keys_may_repeat_on_an_unchanged_tree() {
    // Each shift+right selects one more character: the tree does not show
    // the selection, yet the step did something.
    let key = r#"{"action": {"press": "shift+right"}, "expect": "frontmost(beta)"}"#;
    let o = run(
        &[&[GOAL_HELLO, key, key, key, TYPE_HELLO, DONE]],
        "beta",
        Desk {
            beta: true,
            ..Desk::default()
        },
    );
    o.result.unwrap();
    assert_eq!(o.steps.len(), 4, "{:?}", o.steps);
    assert!(!o.stats.repeat_refused);
}

#[test]
fn hints_name_the_fix_for_ends_with_and_comparing_with_false() {
    let v = Validator::new(None, &[]).strict(true);
    let step = |expect: &str| PlanStep {
        action: StepAction::Press("cmd+down".into()),
        slots: Default::default(),
        expect: Some(expect.into()),
        risk: None,
        via: None,
        check: None,
    };
    let e = v
        .step(&step(r#"value(id=doc) ends with "end""#))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no ends_with: use contains"), "{e}");
    let e = v
        .step(&step(r#"exists(role=Window) == false"#))
        .unwrap_err()
        .to_string();
    assert!(e.contains("negate with !(...)"), "{e}");
}

#[test]
fn the_prompt_covers_other_apps_and_unattended_runs() {
    for needle in [
        r#"{"launch": "#,
        "cmd+tab",
        "ax_focus",
        "Nobody can answer you during a request",
        "never ask the user to choose or confirm",
        "scroll",
    ] {
        assert!(GLOBAL_CALLS_TEXT.contains(needle), "{needle}");
    }
}
