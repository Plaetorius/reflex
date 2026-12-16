//! Tests predicate evaluation and explanations over accessibility trees.

use reflex_ax::{eval, explain};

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
