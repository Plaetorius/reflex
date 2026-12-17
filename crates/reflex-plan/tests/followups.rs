//! Untitled elements named by their value, open context menus under the
//! tree budget, role-only presses, identifiers copied from the tree, the
//! drag and URL rules, and the pick body's cacheable order. On the
//! scripted provider and hand-built trees; no network.

use reflex_plan::anthropic::AnthropicConfig;
use reflex_plan::pick::{
    fixed_part_cacheable, request_body, request_text, routines_text, system_prompt as pick_system,
    RoutineOption, MAX_ROUTINE_OPTIONS, MIN_CACHEABLE_TOKENS, PICK_MAX_TOKENS,
};
use reflex_plan::prompt::{
    compact_tree_text, user_turn_extras, TurnExtras, GLOBAL_CALLS_TEXT, POINTER_TEXT,
};
use reflex_plan::tree_budget::budget_tree_text;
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

fn field(value: &str, y: i32) -> AxNode {
    let mut n = framed("TextField", None, None, 10, y);
    n.value = Some(value.into());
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

fn tree_of(app_children: Vec<AxNode>) -> AxTree {
    let mut root = AxNode::new("Application");
    root.children = app_children;
    AxTree {
        app: "files".into(),
        captured_unix_ms: 1,
        partial: false,
        cuts: vec![],
        root,
        pid: Some(1),
        frontmost: true,
        window_title: Some("Folder".into()),
    }
}

fn tree(children: Vec<AxNode>) -> AxTree {
    let mut window = framed("Window", Some("Folder"), None, 0, 0);
    window.frame = Some(NodeFrame {
        x: 0,
        y: 0,
        w: 600,
        h: 400,
    });
    window.children = children;
    tree_of(vec![window])
}

fn run(t: AxTree, line: &str) -> (Vec<StepAction>, PlanStats) {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&format!("{line}\n{{\"done\": true}}\n")));
    let planner = TextPlanner::new(
        Arc::new(p),
        PlannerConfig {
            limits: TurnLimits::step_loop(),
            ..PlannerConfig::default()
        },
    );
    planner.connect(&CancelToken::new()).unwrap();
    let request = PlanRequest {
        request: "open the item".into(),
        now_unix_ms: 1,
        app: Some("files".into()),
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

#[test]
fn an_untitled_field_is_written_the_way_a_selector_names_it() {
    let t = tree(vec![field("plan.txt", 50)]);
    let text = compact_tree_text(&t, 50);
    let node = &t.root.children[0].children[0];
    let by_value = Selector {
        title: Some("plan.txt".into()),
        ..Selector::default()
    };
    if by_value.matches(node) {
        assert!(text.contains("TextField \"plan.txt\""), "{text}");
        assert!(
            !text.contains("=\"plan.txt\""),
            "the value is not written twice: {text}"
        );
    } else {
        assert!(text.contains("=\"plan.txt\""), "{text}");
    }
    // A body never names anything: its value stays a value.
    let mut body = framed("TextArea", None, None, 10, 90);
    body.value = Some("plan.txt".into());
    let text = compact_tree_text(&tree(vec![body]), 50);
    assert!(text.contains("TextArea =\"plan.txt\""), "{text}");
}

#[test]
fn an_index_on_untitled_fields_is_pinned_to_their_value() {
    let t = tree(vec![field("b.txt", 80), field("a.txt", 40)]);
    let (a, stats) = run(t.clone(), &press(r#"{"role": "TextField", "index": 0}"#));
    assert_eq!(stats.invalid_lines, 0, "{:?}", stats.rejections);
    let [StepAction::AxPress(s)] = a.as_slice() else {
        panic!("{a:?}")
    };
    let found = t.root.find(s).expect("the executor finds it");
    assert_eq!(
        found.value.as_deref(),
        Some("a.txt"),
        "the first shown: {s:?}"
    );
}

#[test]
fn a_role_only_press_is_refused_when_the_role_repeats() {
    let two = tree(vec![
        framed("Button", Some("One"), None, 10, 50),
        framed("Button", Some("Two"), None, 100, 50),
    ]);
    let (a, stats) = run(two, &press(r#"{"role": "Button"}"#));
    assert!(a.is_empty());
    assert_eq!(stats.invalid_lines, 1, "{:?}", stats.rejections);

    let one = tree(vec![framed("Button", Some("One"), None, 10, 50)]);
    let (a, stats) = run(one, &press(r#"{"role": "Button"}"#));
    assert_eq!(stats.invalid_lines, 0, "{:?}", stats.rejections);
    assert_eq!(a.len(), 1);
}

#[test]
fn an_identifier_not_in_the_tree_is_refused_with_how_to_copy_it() {
    let t = tree(vec![framed("Outline", None, Some("ListView"), 10, 50)]);
    let (a, stats) = run(t.clone(), &press(r#"{"identifier": "list view"}"#));
    assert!(a.is_empty());
    assert_eq!(stats.invalid_lines, 1);
    assert!(
        stats.rejections[0].contains("#ListView"),
        "{:?}",
        stats.rejections
    );
    let (a, stats) = run(t, &press(r#"{"identifier": "ListView"}"#));
    assert_eq!(stats.invalid_lines, 0, "{:?}", stats.rejections);
    assert_eq!(a.len(), 1);
}

#[test]
fn an_open_context_menu_keeps_every_item_under_the_budget() {
    // A long list fills the budget; a context menu (outside the menu bar)
    // is open with many items, all of which must stay.
    let rows: Vec<AxNode> = (0..1500)
        .map(|i| framed("Row", Some(&format!("entry number {i}")), None, 10, i))
        .collect();
    let mut list = framed("List", None, Some("items"), 0, 0);
    list.children = rows;
    let mut menu = framed("Menu", None, None, 200, 200);
    menu.children = (0..30)
        .map(|i| framed("MenuItem", Some(&format!("Choice {i}")), None, 200, 200 + i))
        .collect();
    let mut window = framed("Window", Some("Folder"), None, 0, 0);
    window.children = vec![list];
    let t = tree_of(vec![window, menu]);
    let b = budget_tree_text(&t, &[], 3_000);
    assert!(b.left_out > 0, "the list was cut");
    for i in 0..30 {
        assert!(
            b.text.contains(&format!("Choice {i}\"")),
            "item {i}: {}",
            b.text
        );
    }
}

#[test]
fn drag_is_offered_for_finder_moves_only_with_the_pointer_route() {
    assert!(POINTER_TEXT.contains("one drag from the file to the folder"));
    assert!(GLOBAL_CALLS_TEXT.contains("unless POINTER GESTURES are listed"));
    assert!(GLOBAL_CALLS_TEXT.contains("always open, even when the request spells out keys"));
    let req = PlanRequest {
        request: "move the file into the folder".into(),
        now_unix_ms: 1,
        app: Some("files".into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let t = tree(vec![field("a.txt", 40)]);
    let on = TurnExtras {
        pointer: true,
        ..TurnExtras::default()
    };
    let with = user_turn_extras(&req, Some(&t), &on, TurnLimits::step_loop());
    let without = user_turn_extras(
        &req,
        Some(&t),
        &TurnExtras::default(),
        TurnLimits::step_loop(),
    );
    assert!(with.contains("one drag from the file to the folder"));
    assert!(!without.contains("POINTER GESTURES (the pixel route"));
}

fn typical(i: usize) -> RoutineOption {
    RoutineOption {
        id: format!("app{i}.do_thing").as_str().into(),
        sentence: format!("Open the weekly summary view number {i} in the app"),
        phrases: vec![
            format!("show summary {i}"),
            "open the weekly view".into(),
            "weekly summary please".into(),
        ],
        slots: vec![],
    }
}

#[test]
fn the_pick_sends_routines_before_the_request_and_caches_them_when_long_enough() {
    let cfg = AnthropicConfig::default();
    let req = "show the weekly summary";
    for n in [2, 10, MAX_ROUTINE_OPTIONS] {
        let opts: Vec<RoutineOption> = (0..n).map(typical).collect();
        let body = request_body(&cfg, req, &opts).unwrap();
        let content = &body["messages"][0]["content"];
        assert_eq!(content[0]["text"], routines_text(&opts).as_str());
        assert_eq!(content[1]["text"], request_text(req).as_str());
        assert!(content[1].get("cache_control").is_none());
        let fixed = pick_system().len() + routines_text(&opts).len();
        let cached = content[0].get("cache_control").is_some();
        assert_eq!(cached, fixed_part_cacheable(&opts));
        assert_eq!(cached, fixed / 4 >= MIN_CACHEABLE_TOKENS, "{n}: {fixed} B");
        assert_eq!(body["max_tokens"], PICK_MAX_TOKENS);
        println!(
            "options {n}: body {} B, fixed part {fixed} B, cached {cached}",
            body.to_string().len()
        );
    }
    let few: Vec<RoutineOption> = (0..2).map(typical).collect();
    assert!(!fixed_part_cacheable(&few));
    let all: Vec<RoutineOption> = (0..MAX_ROUTINE_OPTIONS).map(typical).collect();
    assert!(fixed_part_cacheable(&all));
}
