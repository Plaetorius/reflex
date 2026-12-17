//! Causes found in the fourth comparison run (thinking off): prose around
//! the plan, verbs written without their `action` wrapper, `id` in an
//! action's selector, punctuation keys spelled out, the invalid-line limit
//! for format errors, key-only goals, and the prompt lines. On the scripted
//! provider, with a hand-built tree.

use reflex_plan::prompt::GLOBAL_CALLS_TEXT;
use reflex_plan::{
    parse_line, parse_line_repaired, session_config, PlanStats, PlannerConfig, ScriptedProvider,
    TextPlanner, Turn, WireLine,
};
use reflex_types::*;
use std::sync::{Arc, Mutex};

/// A text area whose value is what was typed.
#[derive(Default)]
struct Pad {
    typed: Mutex<String>,
}

impl Observer for Pad {
    fn tree(&self) -> Option<AxTree> {
        let mut field = AxNode::new("TextArea");
        field.identifier = Some("doc".into());
        field.focused = true;
        field.value = Some(self.typed.lock().unwrap().clone());
        let mut window = AxNode::new("Window");
        window.title = Some("Pad".into());
        window.children = vec![field];
        let mut root = AxNode::new("Application");
        root.title = Some("Pad".into());
        root.children = vec![window];
        Some(AxTree {
            app: "pad".into(),
            captured_unix_ms: 1,
            partial: false,
            cuts: vec![],
            root,
            pid: Some(1),
            frontmost: true,
            window_title: Some("Pad".into()),
        })
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

struct Outcome {
    result: Result<LlmUsage, PlanError>,
    stats: PlanStats,
    steps: usize,
    typed: String,
}

fn run(turns: &[&str]) -> Outcome {
    let p = ScriptedProvider::new();
    for t in turns {
        p.push_turn(Turn::text(t));
    }
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    planner.connect(&CancelToken::new()).unwrap();
    let pad = Arc::new(Pad::default());
    let pad2 = pad.clone();
    let mut steps = 0;
    let mut on_event = |ev: PlanEvent| {
        if let PlanEvent::Step { step, .. } = ev {
            steps += 1;
            if let StepAction::Type(t) = step.action {
                pad2.typed.lock().unwrap().push_str(&t);
            }
        }
        Feedback::Ok
    };
    let request = PlanRequest {
        request: "write in the pad".into(),
        now_unix_ms: 1,
        app: Some("pad".into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let result = planner.plan(&request, pad.as_ref(), &CancelToken::new(), &mut on_event);
    let typed = pad.typed.lock().unwrap().clone();
    Outcome {
        result,
        stats: planner.last_stats(),
        steps,
        typed,
    }
}

const GOAL: &str = r#"{"goal": "value(id=doc) contains \"red kite\""}"#;
const TYPE: &str =
    r#"{"action": {"type": "red kite"}, "expect": "value(id=doc) contains \"kite\""}"#;
const DONE: &str = r#"{"done": true}"#;

#[test]
fn prose_around_the_plan_is_skipped_and_the_plan_runs() {
    let turn = format!(
        "The pad is open and its text area is focused, so typing goes there.\n\n{GOAL}\n\
         Now the typing:\n{TYPE}\n{DONE}\nThat should do it.\n"
    );
    let o = run(&[&turn]);
    o.result.expect("the plan runs past the prose");
    assert_eq!(o.typed, "red kite");
    assert_eq!(o.stats.prose_lines, 3);
    assert_eq!(o.stats.invalid_lines, 0);
    assert_eq!(o.stats.turns, 1);
}

#[test]
fn a_turn_of_prose_only_is_asked_again_not_counted_invalid() {
    let o = run(&[
        "I will type the words into the pad now.\n",
        &format!("{GOAL}\n{TYPE}\n{DONE}\n"),
    ]);
    o.result.unwrap();
    assert_eq!(o.stats.invalid_lines, 0);
    assert_eq!(o.stats.empty_turns, 1);
}

fn step_of(line: &str) -> (PlanStep, bool) {
    match parse_line_repaired(line) {
        Ok((WireLine::Step(s), repaired)) => (s, repaired),
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn a_verb_without_its_action_wrapper_is_taken_as_that_step() {
    let (s, r) = step_of(r#"{"launch": "Pad", "expect": "frontmost(Pad)"}"#);
    assert!(r);
    assert_eq!(s.action, StepAction::Launch("Pad".into()));
    assert_eq!(s.expect.as_deref(), Some("frontmost(Pad)"));
    let (s, _) = step_of(r#"{"open": "https://example.org"}"#);
    assert_eq!(s.action, StepAction::Open("https://example.org".into()));
    let (s, _) = step_of(r#"{"call": {"name": "window.center"}, "expect": "frontmost(Pad)"}"#);
    assert!(matches!(s.action, StepAction::Call { .. }));
    // Not an action, or two candidate verbs, or a line kind: no repair.
    for bad in [
        r#"{"teleport": "Pad"}"#,
        r#"{"launch": "Pad", "open": "https://example.org"}"#,
        r#"{"goal": "frontmost(Pad)", "expect": "frontmost(Pad)"}"#,
    ] {
        assert!(parse_line_repaired(bad).is_err(), "{bad}");
    }
    // A well-formed line is not marked repaired.
    let (_, r) = step_of(TYPE);
    assert!(!r);
}

#[test]
fn id_in_an_action_selector_is_identifier_and_unknown_keys_are_refused() {
    let (s, r) = step_of(
        r#"{"action": {"ax_press": {"role": "Button", "id": "go"}}, "expect": "focused(id=go)"}"#,
    );
    assert!(r);
    let StepAction::AxPress(sel) = s.action else {
        panic!()
    };
    assert_eq!(sel.identifier.as_deref(), Some("go"));
    assert_eq!(sel.role.as_deref(), Some("Button"));
    // A key the selector does not know would be dropped and widen it.
    for bad in [
        r#"{"action": {"ax_press": {"role": "Button", "label": "Go"}}, "expect": "x"}"#,
        r#"{"action": {"ax_press": {"identifier": "a", "id": "b"}}, "expect": "x"}"#,
        r#"{"action": {"ax_set": {"target": {"name": "a"}, "value": "v"}}, "expect": "x"}"#,
    ] {
        let e = parse_line_repaired(bad).unwrap_err().to_string();
        assert!(e.contains("unknown selector key"), "{bad}: {e}");
    }
}

#[test]
fn punctuation_keys_spelled_out_are_the_key() {
    let (s, r) = step_of(r#"{"action": {"press": "cmd+comma"}, "expect": "x"}"#);
    assert!(r);
    assert_eq!(s.action, StepAction::Press("cmd+,".into()));
    let (s, _) = step_of(r#"{"action": {"press": "Slash"}, "expect": "x"}"#);
    assert_eq!(s.action, StepAction::Press("/".into()));
    let (s, r) = step_of(r#"{"action": {"press": "cmd+k"}, "expect": "x"}"#);
    assert!(!r);
    assert_eq!(s.action, StepAction::Press("cmd+k".into()));
}

#[test]
fn format_errors_get_one_more_try_than_refusals() {
    // Two goals that do not parse, then a good plan: format errors with a
    // fixed hint are allowed up to the limit plus one.
    let bad_goal = r#"{"goal": "value(id=doc) ends with \"kite\""}"#;
    let o = run(&[
        &format!("{bad_goal}\n"),
        &format!("{bad_goal}\n"),
        &format!("{GOAL}\n{TYPE}\n{DONE}\n"),
    ]);
    o.result.expect("recovers after two format errors");
    assert_eq!(o.stats.format_errors, 2);
    assert_eq!(o.stats.invalid_lines, 2);

    // Three format errors end it.
    let o = run(&[
        &format!("{bad_goal}\n"),
        &format!("{bad_goal}\n"),
        &format!("{bad_goal}\n"),
        &format!("{GOAL}\n{TYPE}\n{DONE}\n"),
    ]);
    assert!(matches!(o.result, Err(PlanError::Malformed(_))));
    assert_eq!(o.steps, 0);

    // Two refusals end it, as before.
    let no_expect = r#"{"action": {"type": "red kite"}}"#;
    let o = run(&[
        &format!("{GOAL}\n{no_expect}\n"),
        &format!("{no_expect}\n"),
        &format!("{TYPE}\n{DONE}\n"),
    ]);
    assert!(matches!(o.result, Err(PlanError::Malformed(_))));
    assert_eq!(o.steps, 0, "a refused step never runs");
}

#[test]
fn a_key_only_request_keeps_its_frontmost_goal_but_needs_a_step() {
    let goal = r#"{"goal": "frontmost(pad)"}"#;
    let press = r#"{"action": {"press": "cmd+alt+s"}, "expect": "frontmost(pad)"}"#;
    let o = run(&[&format!("{goal}\n{press}\n{DONE}\n")]);
    o.result.expect("the press ran and the goal holds");
    assert_eq!(o.stats.goals_already_true, 0);
    assert_eq!(o.stats.goal_reached, Some(true));
    assert_eq!(o.steps, 1);

    // Done with no step: not reached until a step runs.
    let o = run(&[&format!("{goal}\n{DONE}\n"), &format!("{press}\n{DONE}\n")]);
    o.result.unwrap();
    assert_eq!(o.steps, 1);
    assert_eq!(o.stats.turns, 2);

    // Any other goal that already holds is still refused.
    let o = run(&[
        "{\"goal\": \"exists(role=TextArea)\"}\n",
        &format!("{GOAL}\n{TYPE}\n{DONE}\n"),
    ]);
    o.result.unwrap();
    assert_eq!(o.stats.goals_already_true, 1);
}

#[test]
fn the_prompt_shows_whole_step_lines_and_no_reply_rule_for_other_apps() {
    let sys = session_config(PlanBackend::Text, &PlannerConfig::step_loop()).system;
    assert!(sys.contains("A verb never stands alone on a line"));
    assert!(sys.contains("a launch step of that app, then stop"));
    assert!(!sys.contains("it needs another app's content"));
    assert!(sys.contains("say the word"));
    // Every whole step line shown parses as it is, with no repair.
    let mut shown = 0;
    for line in GLOBAL_CALLS_TEXT.lines() {
        if line.trim_start().starts_with("{\"action\"") {
            assert!(
                matches!(parse_line(line.trim()), Ok(WireLine::Step(_))),
                "{line}"
            );
            assert!(!parse_line_repaired(line.trim()).unwrap().1);
            shown += 1;
        }
    }
    assert_eq!(shown, 3);
    assert!(GLOBAL_CALLS_TEXT.contains("Goals in Finder"));
}
