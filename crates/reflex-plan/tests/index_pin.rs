//! A selector's `index` names the element the model counted on the tree it
//! was shown (reading order, shown elements only), never another one the
//! executor would count to in document order. On the scripted provider,
//! with hand-built trees.

use reflex_plan::{PlanStats, PlannerConfig, ScriptedProvider, TextPlanner, Turn, TurnLimits};
use reflex_types::*;
use std::sync::{Arc, Mutex};

fn framed(role: &str, title: Option<&str>, id: Option<&str>, x: i32, y: i32) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = title.map(str::to_owned);
    n.identifier = id.map(str::to_owned);
    n.frame = Some(NodeFrame { x, y, w: 80, h: 20 });
    n
}

struct Fixed(AxTree);

impl Observer for Fixed {
    fn tree(&self) -> Option<AxTree> {
        Some(self.0.clone())
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn tree(children: Vec<AxNode>) -> AxTree {
    let mut window = AxNode::new("Window");
    window.title = Some("Page".into());
    window.frame = Some(NodeFrame {
        x: 0,
        y: 0,
        w: 600,
        h: 400,
    });
    window.children = children;
    let mut root = AxNode::new("Application");
    root.children = vec![window];
    AxTree {
        app: "web".into(),
        captured_unix_ms: 1,
        partial: false,
        cuts: vec![],
        root,
        pid: Some(1),
        frontmost: true,
        window_title: Some("Page".into()),
    }
}

/// Runs one turn with `line` and returns the actions handed to the caller
/// and the stats.
fn run(t: AxTree, line: &str, limits: TurnLimits) -> (Vec<StepAction>, PlanStats) {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&format!("{line}\n{{\"done\": true}}\n")));
    let planner = TextPlanner::new(
        Arc::new(p),
        PlannerConfig {
            limits,
            ..PlannerConfig::default()
        },
    );
    planner.connect(&CancelToken::new()).unwrap();
    let request = PlanRequest {
        request: "press the link".into(),
        now_unix_ms: 1,
        app: Some("web".into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let _ = planner.plan(&request, &Fixed(t), &CancelToken::new(), &mut |ev| {
        if let PlanEvent::Step { step, .. } = ev {
            s.lock().unwrap().push(step.action);
        }
        Feedback::Ok
    });
    let actions = seen.lock().unwrap().clone();
    (actions, planner.last_stats())
}

fn press(sel: &str) -> String {
    format!(r#"{{"action": {{"ax_press": {sel}}}, "expect": "exists(role=Window)"}}"#)
}

fn pressed(actions: &[StepAction]) -> Selector {
    match actions {
        [StepAction::AxPress(s)] => s.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_leftmost_link_is_the_one_pressed_whatever_the_document_order() {
    // Document order: the right link first. Shown in reading order: the
    // left one first, so index 0 means "Left".
    let t = tree(vec![
        framed("Link", Some("Right"), None, 300, 50),
        framed("Link", Some("Left"), None, 10, 50),
    ]);
    let (a, stats) = run(
        t,
        &press(r#"{"role": "Link", "index": 0}"#),
        TurnLimits::step_loop(),
    );
    assert_eq!(stats.invalid_lines, 0, "{:?}", stats.rejections);
    let s = pressed(&a);
    assert_eq!(s.title.as_deref(), Some("Left"));
    assert_eq!(s.index, None, "the title makes it unique");
    assert_eq!(s.role.as_deref(), Some("Link"));
}

#[test]
fn an_identifier_is_preferred_when_titles_repeat() {
    let t = tree(vec![
        framed("Link", Some("More"), Some("more-b"), 300, 50),
        framed("Link", Some("More"), Some("more-a"), 10, 50),
    ]);
    let (a, _) = run(
        t,
        &press(r#"{"role": "Link", "index": 0}"#),
        TurnLimits::step_loop(),
    );
    let s = pressed(&a);
    assert_eq!(s.identifier.as_deref(), Some("more-a"));
    assert_eq!(s.index, None);
}

#[test]
fn hidden_matches_before_the_target_do_not_shift_it() {
    // An empty group (not written) comes first in the document; the two
    // written groups have the same title and no identifier. The model's
    // index 1 is the second written group: third match in the document.
    let mut empty = AxNode::new("Group");
    empty.frame = Some(NodeFrame {
        x: 0,
        y: 0,
        w: 10,
        h: 10,
    });
    let mut a = framed("Group", Some("Pane"), None, 10, 100);
    a.children = vec![framed("Button", Some("One"), None, 10, 100)];
    let mut b = framed("Group", Some("Pane"), None, 10, 200);
    b.children = vec![framed("Button", Some("Two"), None, 10, 200)];
    let t = tree(vec![empty, a, b]);
    let (acts, stats) = run(
        t.clone(),
        &press(r#"{"role": "Group", "title": "Pane", "index": 1}"#),
        TurnLimits::step_loop(),
    );
    assert_eq!(stats.invalid_lines, 0, "{:?}", stats.rejections);
    let s = pressed(&acts);
    assert_eq!(s.index, Some(1), "the empty group does not match the title");
    let found = t.root.find(&s).expect("the executor finds it");
    assert_eq!(found.children[0].title.as_deref(), Some("Two"));

    // Without the title the empty group matches too, and comes first in
    // the document: the index the executor counts is shifted by one.
    let (acts, _) = run(
        t.clone(),
        &press(r#"{"role": "Group", "index": 1}"#),
        TurnLimits::step_loop(),
    );
    let s = pressed(&acts);
    let found = t.root.find(&s).expect("the executor finds it");
    assert_eq!(found.children[0].title.as_deref(), Some("Two"), "{s:?}");
}

#[test]
fn an_index_past_what_was_shown_is_refused_and_nothing_runs() {
    let t = tree(vec![
        framed("Link", Some("Right"), None, 300, 50),
        framed("Link", Some("Left"), None, 10, 50),
    ]);
    let (a, stats) = run(
        t,
        &press(r#"{"role": "Link", "index": 2}"#),
        TurnLimits::step_loop(),
    );
    assert!(a.is_empty());
    assert_eq!(stats.invalid_lines, 1);
    assert!(
        stats.rejections[0].contains("index"),
        "{:?}",
        stats.rejections
    );
}

#[test]
fn a_target_among_elements_left_out_is_refused() {
    // Over the node limit the later links are not written: an index that
    // reaches them is refused, not counted on to something unseen.
    let links: Vec<AxNode> = (0..10)
        .map(|i| framed("Link", Some(&format!("L{i}")), None, 10, 30 * i))
        .collect();
    let t = tree(links);
    let limits = TurnLimits {
        tree_nodes: 4,
        tree_budget_bytes: None,
        compact_tree: true,
        ..TurnLimits::step_loop()
    };
    let (a, stats) = run(t.clone(), &press(r#"{"role": "Link", "index": 7}"#), limits);
    assert!(a.is_empty());
    assert_eq!(stats.invalid_lines, 1);
    // Within what was shown, it resolves.
    let (a, _) = run(t, &press(r#"{"role": "Link", "index": 1}"#), limits);
    assert_eq!(pressed(&a).title.as_deref(), Some("L1"));
}

#[test]
fn a_selector_without_index_is_untouched() {
    let t = tree(vec![
        framed("Link", Some("Right"), None, 300, 50),
        framed("Link", Some("Left"), None, 10, 50),
    ]);
    let (a, _) = run(
        t,
        &press(r#"{"role": "Link", "title": "Right"}"#),
        TurnLimits::step_loop(),
    );
    assert_eq!(
        pressed(&a),
        Selector {
            role: Some("Link".into()),
            title: Some("Right".into()),
            ..Selector::default()
        }
    );
}
