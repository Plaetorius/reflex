//! Tests predicate evaluation and explanations over accessibility trees.

use reflex_ax::{eval, explain, judge, judge_knowing, proven, RunningFacts, Truth};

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
        cuts: Vec::new(),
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
        cuts: Vec::new(),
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
        // Two rows present: the real count is at least 2.
        ("count(role=Row) >= 1", true, true),
        ("list.count == 2", true, false),
        ("!exists(role=Slider)", true, false),
        // The focused button is present, and focus is unique.
        ("!focused(role=Row)", true, true),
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
        // Cut somewhere at the root, as a walk records it.
        t.partial = true;
        t.cuts = vec![vec![]];
        assert_eq!(proven(&p, &t), on_partial, "partial {text}");
        t.cuts.clear();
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
    t.cuts = vec![vec![]];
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

/// The Notes shape: a window title, a focused text area with a read value,
/// a list. `condition` picks how complete the tree is.
fn notes(condition: &str) -> AxTree {
    let mut area = AxNode::new("TextArea");
    area.identifier = Some("editor".into());
    area.focused = true;
    area.value = Some("hello".into());
    let mut list = AxNode::new("List");
    list.children = vec![AxNode::new("Row"), AxNode::new("Row")];
    let mut t = tree();
    t.root.children = vec![list, area];
    t.window_title = Some("Notes".into());
    match condition {
        "complete" => {}
        "present" => {
            t.partial = true;
            t.cuts = vec![vec![]];
        }
        "absent" => {
            t.partial = true;
            t.cuts = vec![vec![]];
            t.root.children.pop();
        }
        "failed" => {
            // The walk puts a cut at a node whose value read failed.
            t.partial = true;
            t.cuts = vec![vec![1]];
            t.root.children[1].value = None;
        }
        other => panic!("{other}"),
    }
    t
}

#[test]
fn three_valued_verdicts_over_complete_and_partial_trees() {
    use Truth::{False as F, True as T, Unknown as U};
    // complete, partial with the node present and read, partial with the
    // node absent, partial with its value read failed.
    let table: [(&str, [Truth; 4]); 14] = [
        // The Notes new-note check: decided once the value was read.
        (
            "focused(role=TextArea) && !(focused.value contains \"Reflex trial\")",
            [T, T, U, U],
        ),
        // The map's empty-note check: the value is "hello", so false.
        (
            "focused(role=TextArea) && focused.value == \"\"",
            [F, F, U, U],
        ),
        ("exists(role=TextArea)", [T, T, U, T]),
        ("!exists(role=Slider)", [T, U, U, U]),
        ("exists(role=Slider)", [F, U, U, U]),
        ("count(role=TextArea) == 1", [T, U, U, U]),
        ("count(role=Row) >= 2", [T, T, T, T]),
        ("count(role=Row) < 2", [F, F, F, F]),
        ("children(role=List) != 1", [T, T, T, T]),
        ("window.title contains Notes", [T, T, T, T]),
        ("value(id=editor) contains hello", [T, T, U, U]),
        // With the area's own read failed in part, a mismatch may come
        // from what was not read (cuts carry no reason).
        ("!focused(role=Button)", [T, T, U, U]),
        (
            "focused.value == \"\" || exists(role=TextArea)",
            [T, T, U, T],
        ),
        ("!frontmost(fixture)", [F, F, F, F]),
    ];
    for (text, expected) in table {
        let p = parsed(text);
        for (condition, want) in ["complete", "present", "absent", "failed"]
            .iter()
            .zip(expected)
        {
            let t = notes(condition);
            assert_eq!(judge(&p, &t), want, "{text} on {condition}");
            assert_eq!(proven(&p, &t), want == Truth::True, "{text} on {condition}");
            if !t.partial {
                assert_eq!(judge(&p, &t), if eval(&p, &t) { T } else { F });
            }
        }
    }
    // Read and empty decides `== ""`; the same tree with the read failed
    // does not.
    let mut t = notes("present");
    t.root.children[1].value = Some(String::new());
    let empty = parsed("focused(role=TextArea) && focused.value == \"\"");
    assert_eq!(judge(&empty, &t), T);
    t.root.children[1].value = None;
    assert_eq!(judge(&empty, &t), U);
}

/// A focused text field. `how`: "unread" (its subrole read failed, so the
/// walk marked it secure and cut it), "secure" (read as secure), "plain".
fn field(how: &str) -> AxTree {
    let mut f = AxNode::new("TextField");
    f.identifier = Some("pw".into());
    f.focused = true;
    let mut t = tree();
    t.root.children[0].focused = false;
    t.root.children.push(f);
    t.partial = true;
    t.cuts = vec![vec![]];
    let f = &mut t.root.children[3];
    match how {
        "unread" => {
            f.secure = true;
            t.cuts.push(vec![3]);
        }
        "secure" => {
            f.secure = true;
            f.subrole = Some("SecureTextField".into());
        }
        "plain" => f.value = Some("abc".into()),
        other => panic!("{other}"),
    }
    t
}

#[test]
fn a_secure_value_gives_no_verdict_known_or_possibly_secure() {
    use Truth::{False as F, True as T, Unknown as U};
    // (predicate, [unread, secure, plain])
    // A secure value, known or possible, decides nothing: unknown plain or
    // negated, on a partial tree and on a complete one.
    let table: [(&str, [Truth; 3]); 9] = [
        ("focused.value == \"\"", [U, U, F]),
        ("!(focused.value == \"\")", [U, U, T]),
        ("focused.value contains b", [U, U, T]),
        ("!(focused.value contains b)", [U, U, F]),
        ("value(id=pw) == abc", [U, U, T]),
        ("!(value(id=pw) == abc)", [U, U, F]),
        // Predicates that do not read the value are unaffected.
        ("focused(role=TextField)", [T, T, T]),
        ("exists(id=pw) && !(focused.value == x)", [U, U, T]),
        // A mismatch on the cut node may come from an unread attribute.
        ("!focused(role=Button)", [U, T, T]),
    ];
    for (text, expected) in table {
        let p = parsed(text);
        for (how, want) in ["unread", "secure", "plain"].iter().zip(expected) {
            assert_eq!(judge(&p, &field(how)), want, "{text} on {how}");
            if how != &"unread" {
                // Complete: the same verdicts.
                let mut t = field(how);
                t.partial = false;
                t.cuts.clear();
                assert_eq!(judge(&p, &t), want, "{text} on complete {how}");
            }
        }
    }
    // `eval` stays two-valued: a negated secure value holds there, which is
    // why nothing that decides may use it.
    let mut t = field("secure");
    t.partial = false;
    t.cuts.clear();
    assert!(eval(&parsed("!(focused.value == x)"), &t));
    // Value predicates never pass on a secure node, so `||` still decides
    // through another part.
    assert_eq!(judge(&parsed("focused.value == x || exists(id=pw)"), &t), T);
}

#[test]
fn running_is_read_from_the_process_list_not_the_tree() {
    use Truth::{False as F, True as T, Unknown as U};
    let t = tree();
    // A tree alone: its own app runs (case ignored); any other is unknown,
    // and a negation of unknown is unknown.
    for (text, want) in [
        (r#"running("fixture")"#, T),
        (r#"running("FIXTURE")"#, T),
        (r#"!running("fixture")"#, F),
        (r#"running("other")"#, U),
        (r#"!running("other")"#, U),
        (r#"!running("other") || exists(role=List)"#, T),
    ] {
        assert_eq!(judge(&parsed(text), &t), want, "{text}");
    }
    // Plain `eval` stays two-valued: false for another app.
    assert!(!eval(&parsed(r#"running("other")"#), &t));
    assert!(eval(&parsed(r#"running("fixture")"#), &t));
    // With the source's answers.
    let mut running = RunningFacts::default();
    running.insert("other".into(), false);
    running.insert("fixture".into(), false);
    for (text, want) in [
        (r#"running("other")"#, F),
        (r#"!running("other")"#, T),
        // The answer is fresher than the tree: the app has quit since.
        (r#"running("fixture")"#, F),
        (r#"running("third")"#, U),
    ] {
        assert_eq!(judge_knowing(&parsed(text), &t, &running), want, "{text}");
    }
    assert_eq!(running.get(&"OTHER".into()), Some(false));
    assert!(explain(&parsed(r#"running("other")"#), &t).contains("process list"));
}
