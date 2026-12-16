//! Tests predicate evaluation and explanations over accessibility trees.

use reflex_ax::{eval, explain, proven};

use reflex_types::{AppId, AxNode, AxTree, CmpOp, Predicate, Selector, TextOp};

fn tree() -> AxTree {
    let mut first = AxNode::new("Button");
    first.title = Some("First".into());
    first.focused = true;
    let second = AxNode::new("Button");
    let mut list = AxNode::new("List");
    list.children = vec![AxNode::new("Row"), AxNode::new("Row")];
    AxTree {
        app: AppId::from("fixture"),
        captured_unix_ms: 0,
        partial: false,
        pid: None,
        frontmost: true,
        window_title: Some("Fixture".into()),
        root: AxNode {
            role: "Application".into(),
            children: vec![first, second, list],
            ..Default::default()
        },
    }
}
fn parsed(s: &str) -> Predicate {
    s.parse().unwrap()
}

#[test]
fn predicate_variants_and_selector_indexing() {
    let mut t = tree();
    let buttons = Selector::role("Button");
    let mut idx1 = buttons.clone();
    idx1.index = Some(1);
    let mut idx2 = buttons.clone();
    idx2.index = Some(2);
    let cases = [
        (Predicate::Focused(buttons.clone()), true),
        (Predicate::Focused(idx1.clone()), false),
        (Predicate::Exists(idx1.clone()), true),
        (Predicate::Exists(idx2), false),
        (Predicate::Frontmost(AppId::from("FIXTURE")), true),
        (Predicate::Frontmost(AppId::from("other")), false),
        (
            Predicate::WindowTitle {
                op: TextOp::Contains,
                text: "fixture".into(),
            },
            true,
        ),
        (
            Predicate::FocusedValue {
                op: TextOp::Equals,
                text: "".into(),
            },
            true,
        ),
        (
            Predicate::Value {
                target: buttons.clone(),
                op: TextOp::Equals,
                text: "".into(),
            },
            true,
        ),
        (
            Predicate::Count {
                target: buttons.clone(),
                op: CmpOp::Eq,
                n: 2,
            },
            true,
        ),
        (
            Predicate::ChildCount {
                target: Selector::role("List"),
                op: CmpOp::Eq,
                n: 2,
            },
            true,
        ),
        (parsed("list.count > 0"), true),
        (
            Predicate::ChildCount {
                target: Selector::id("missing"),
                op: CmpOp::Eq,
                n: 0,
            },
            false,
        ),
        (
            Predicate::ChildCount {
                target: Selector::id("missing"),
                op: CmpOp::Gt,
                n: 0,
            },
            false,
        ),
        (Predicate::All(vec![]), true),
        (Predicate::Any(vec![]), false),
        (
            Predicate::All(vec![
                Predicate::Exists(buttons.clone()),
                Predicate::Frontmost(AppId::from("fixture")),
            ]),
            true,
        ),
        (
            Predicate::Any(vec![
                Predicate::Frontmost(AppId::from("other")),
                Predicate::Exists(buttons.clone()),
            ]),
            true,
        ),
        (
            Predicate::Not(Box::new(Predicate::Exists(Selector::id("missing")))),
            true,
        ),
    ];
    for (p, expected) in cases {
        assert_eq!(eval(&p, &t), expected, "{p}");
    }
    t.root.children[0].focused = false;
    t.root.children[1].focused = true;
    assert!(eval(&Predicate::Focused(idx1), &t));
    assert!(eval(&Predicate::Focused(buttons.clone()), &t));
    t.root.children[1].focused = false;
    assert!(!eval(&Predicate::Focused(buttons), &t));
    t.frontmost = false;
    assert!(!eval(&Predicate::Frontmost(AppId::from("fixture")), &t));
    t.window_title = None;
    assert!(!eval(&parsed("window.title contains Maria"), &t));
    assert!(!eval(
        &Predicate::Value {
            target: Selector::id("absent"),
            op: TextOp::Equals,
            text: "".into()
        },
        &t
    ));
}

#[test]
fn secure_values_never_match_or_appear_in_explanations() {
    let mut n = AxNode::new("TextField");
    n.identifier = Some("password".into());
    n.secure = true;
    n.value = Some("hunter2".into());
    n.focused = true;
    let t = AxTree {
        app: AppId::from("fixture"),
        captured_unix_ms: 0,
        partial: false,
        pid: None,
        frontmost: true,
        window_title: None,
        root: AxNode {
            role: "Application".into(),
            children: vec![n],
            ..Default::default()
        },
    };
    let focused = parsed("focused.value contains hunter2");
    let value = parsed("value(id=password) == hunter2");
    assert!(!eval(&focused, &t));
    assert!(!eval(&value, &t));
    assert!(eval(&parsed("!(value(id=password) == hunter2)"), &t));
    for p in [
        focused,
        value,
        parsed("(focused.value contains hunter2) && (value(id=password) == hunter2)"),
        parsed("(focused.value contains hunter2) || (value(id=password) == hunter2)"),
        parsed("!(focused.value contains hunter2)"),
    ] {
        assert!(!explain(&p, &t).contains("hunter2"));
    }
}

#[test]
fn explain_is_nonempty_and_describes_expected_and_seen_text() {
    let t = tree();
    let p = parsed("window.title contains Maria");
    let message = explain(&p, &t);
    assert!(!message.is_empty());
    assert!(message.contains("Maria"));
    assert!(message.contains("Fixture"));
    assert!(!explain(&parsed("exists(id=missing)"), &t).is_empty());
}

#[test]
fn a_partial_tree_proves_only_what_present_nodes_show() {
    let mut t = tree();
    t.root.children[1].value = Some("on".into());
    t.root.children[1].identifier = Some("toggle".into());
    // (predicate, true on the tree, proven when the tree is partial)
    let cases = [
        ("exists(role=Row)", true, true),
        ("exists(role=Row, index=1)", true, true),
        ("focused(role=Button)", true, true),
        ("focused(role=Button, index=0)", true, false),
        ("window.title contains Fix", true, true),
        ("window.title == \"\"", false, false),
        ("frontmost(fixture)", true, true),
        // The focused button's value was not read (`None`): unknown.
        ("focused.value == \"\"", true, false),
        ("value(id=toggle) == on", true, true),
        ("value(id=toggle) contains o", true, true),
        ("count(role=Row) == 2", true, false),
        ("count(role=Row) >= 1", true, false),
        ("list.count == 2", true, false),
        ("!exists(role=Slider)", true, false),
        ("!focused(role=Row)", true, false),
        ("exists(role=Row) && window.title contains Fix", true, true),
        ("exists(role=Row) && !exists(role=Slider)", true, false),
        ("!exists(role=Slider) || exists(role=Row)", true, true),
        ("exists(role=Slider)", false, false),
    ];
    for (text, holds, on_partial) in cases {
        let p = parsed(text);
        t.partial = false;
        assert_eq!(eval(&p, &t), holds, "eval {text}");
        assert_eq!(proven(&p, &t), holds, "complete {text}");
        t.partial = true;
        assert_eq!(proven(&p, &t), on_partial, "partial {text}");
    }
}

#[test]
fn explanations_leave_out_identifiers_built_from_shown_text() {
    let mut t = tree();
    let mut item = AxNode::new("MenuItem");
    item.title = Some("Homebase".into());
    item.identifier = Some("merge-calendar-with-Homebase".into());
    item.focused = true;
    t.root.children[0].focused = false;
    t.root.children.push(item);
    let why = explain(&parsed("focused(id=search)"), &t);
    assert!(!why.contains("merge-calendar"), "{why}");
    // A predicate quoting such an identifier is printed without it.
    let why = explain(
        &parsed("exists(id=merge-calendar-with-Homebase) && exists(id=nothing)"),
        &t,
    );
    assert!(!why.contains("merge-calendar"), "{why}");
    assert!(why.contains("nothing"), "{why}");
}

#[test]
fn an_empty_value_proves_only_when_it_was_read() {
    let mut t = tree();
    t.partial = true;
    let mut area = AxNode::new("TextArea");
    area.identifier = Some("editor".into());
    area.focused = true;
    t.root.children[0].focused = false;
    t.root.children.push(area);
    let focused_empty = parsed("focused(role=TextArea) && focused.value == \"\"");
    let value_empty = parsed("value(id=editor) == \"\"");
    // Read and empty: proven on a partial tree.
    t.root.children[3].value = Some(String::new());
    assert!(proven(&focused_empty, &t));
    assert!(proven(&value_empty, &t));
    // The read failed (`None`): it looks empty to `eval`, but proves nothing.
    t.root.children[3].value = None;
    assert!(eval(&focused_empty, &t));
    assert!(!proven(&focused_empty, &t));
    assert!(!proven(&value_empty, &t));
    // On a complete tree nothing changes.
    t.partial = false;
    assert!(proven(&focused_empty, &t));
}
