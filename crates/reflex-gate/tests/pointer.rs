#![doc = "Pointer gestures: right, middle, double, triple and held clicks, drags and strokes."]

use reflex_gate::{normalize, Surface, WordGate, DROP_TARGET_WORDS};
use reflex_types::{
    FramePoint, GateDecision, GateInput, MouseButton, SafetyGate, Selector, StepAction, Verdict,
};

const SURFACES: [Surface; 3] = [Surface::Native, Surface::Web, Surface::Unknown];

fn on(input: &GateInput, surface: Surface) -> GateDecision {
    WordGate::new().assess_on(input, surface)
}

/// An element whose title, role and window were read, known not secure.
fn read(action: StepAction, label: Option<&str>, role: &str) -> GateInput {
    let mut i = GateInput::new(action);
    i.target_label = label.map(str::to_owned);
    i.target_role = Some(role.into());
    i.target_secure = Some(false);
    i.context = Some(String::new());
    i
}

fn click(sel: Selector, button: MouseButton, count: u8, hold_ms: u32) -> StepAction {
    StepAction::PointerClick {
        target: sel,
        button,
        count,
        hold_ms,
    }
}

fn right(sel: Selector) -> StepAction {
    click(sel, MouseButton::Right, 1, 0)
}

fn drag(from: Selector, to: Selector) -> StepAction {
    StepAction::Drag {
        from,
        to,
        from_at: None,
        to_at: None,
        hold_ms: 0,
    }
}

fn stroke(sel: Selector) -> StepAction {
    StepAction::Stroke {
        target: sel,
        points: vec![FramePoint::CENTRE, FramePoint::new(0.9, 0.9).unwrap()],
    }
}

fn title(t: &str) -> Selector {
    Selector::default().with_title(t)
}

fn allowed(d: &GateDecision) -> bool {
    d.verdict == Verdict::Allow
}

// ---------------------------------------------------------------- rule 1: right click

#[test]
fn a_native_right_click_opens_a_menu_even_on_a_risky_label() {
    for (sel, label) in [
        (title("Delete"), None),
        (title("Supprimer"), None),
        (Selector::id("delete-button"), Some("Send")),
        (Selector::id("row-3"), Some("Envoyer maintenant")),
    ] {
        let d = on(&read(right(sel.clone()), label, "Button"), Surface::Native);
        assert!(allowed(&d), "{sel:?} {label:?}: {d:?}");
        assert!(
            d.reasons.iter().all(|r| r.starts_with("context-menu:")),
            "{d:?}"
        );
        assert!(!d.reasons.is_empty(), "the words set aside are reported");
    }
    // With nothing to read it still only opens a menu.
    let d = on(
        &read(right(Selector::id("icon")), None, "Image"),
        Surface::Native,
    );
    assert_eq!(d, GateDecision::allow());
}

#[test]
fn a_right_click_off_a_native_surface_is_judged_as_a_press() {
    for surface in [Surface::Web, Surface::Unknown] {
        let d = on(&read(right(title("Delete")), None, "Button"), surface);
        assert_eq!(d.verdict, Verdict::Confirm, "{surface:?}");
        assert_eq!(d.reasons, ["word:delete"]);
        let d = on(&read(right(Selector::id("icon")), None, "Button"), surface);
        assert_eq!(d.reasons, ["unknown-target"], "{surface:?}");
        // A web right click on a harmless label passes, as a click would.
        assert!(allowed(&on(
            &read(right(title("Bold")), None, "Button"),
            surface
        )));
    }
    // `assess` knows no surface.
    let i = read(right(title("Delete")), None, "Button");
    assert_eq!(WordGate::new().assess(&i).verdict, Verdict::Confirm);
}

#[test]
fn a_native_right_click_still_asks_for_a_declared_risk_an_extra_word_or_a_secure_field() {
    let base = read(right(title("Delete")), None, "Button");
    let declared = GateInput {
        declared_risk: Some("delete".into()),
        ..base.clone()
    };
    assert_eq!(on(&declared, Surface::Native).verdict, Verdict::Confirm);
    let secure = GateInput {
        target_secure: Some(true),
        ..base.clone()
    };
    assert_eq!(on(&secure, Surface::Native).verdict, Verdict::Confirm);
    let advisory = GateInput {
        advisory_score: Some(0.9),
        ..base.clone()
    };
    assert_eq!(on(&advisory, Surface::Native).verdict, Verdict::Confirm);
    let extra = WordGate::new().with_extra_words(["archive"]);
    let archive = read(right(title("Archive")), None, "Button");
    assert!(allowed(&on(&archive, Surface::Native)));
    assert_eq!(
        extra.assess_on(&archive, Surface::Native).reasons,
        ["extra:archive"]
    );
}

#[test]
fn only_a_single_unheld_right_click_counts_as_opening_a_menu() {
    for action in [
        click(title("Delete"), MouseButton::Right, 2, 0),
        click(title("Delete"), MouseButton::Right, 1, 800),
        click(title("Delete"), MouseButton::Middle, 1, 0),
    ] {
        let d = on(&read(action.clone(), None, "Button"), Surface::Native);
        assert_eq!(d.verdict, Verdict::Confirm, "{action:?}");
    }
}

// ---------------------------------------------------------------- rule 2: other clicks

#[test]
fn double_triple_middle_and_held_clicks_are_judged_as_a_press() {
    let gate = WordGate::new();
    let kinds = [
        (MouseButton::Left, 2, 0),
        (MouseButton::Left, 3, 0),
        (MouseButton::Middle, 1, 0),
        (MouseButton::Left, 1, 800),
        (MouseButton::Left, 1, 0),
    ];
    let targets: [(Selector, Option<&str>, &str, Option<&str>); 7] = [
        (title("Delete"), None, "Button", Some("")),
        (title("Envoyer"), None, "Button", Some("")),
        (Selector::id("x"), Some("Publish now"), "Button", Some("")),
        (Selector::id("x"), None, "Button", Some("")),
        (title("OK"), None, "Button", None),
        (title("OK"), None, "Button", Some("Delete 3 items?")),
        (title("Cancel"), None, "Button", Some("Delete 3 items?")),
    ];
    for surface in SURFACES {
        for (sel, label, role, context) in &targets {
            let mut press = read(StepAction::Click(sel.clone()), *label, role);
            press.context = context.map(str::to_owned);
            let want = gate.assess_on(&press, surface);
            for (button, count, hold) in kinds {
                let gesture = GateInput {
                    action: click(sel.clone(), button, count, hold),
                    ..press.clone()
                };
                let got = gate.assess_on(&gesture, surface);
                assert_eq!(got, want, "{gesture:?} on {surface:?}");
            }
        }
    }
    // Spot checks of what that means.
    let i = read(
        click(title("Delete"), MouseButton::Left, 2, 0),
        None,
        "Button",
    );
    assert_eq!(on(&i, Surface::Native).reasons, ["word:delete"]);
    let i = read(
        click(Selector::id("icon"), MouseButton::Left, 2, 0),
        None,
        "Button",
    );
    assert_eq!(on(&i, Surface::Native).reasons, ["unknown-target"]);
}

#[test]
fn a_full_read_clears_a_double_click_as_it_clears_a_press() {
    // A column header sorts, however many times it is clicked.
    let i = read(
        click(title("Delete"), MouseButton::Left, 2, 0),
        None,
        "ColumnHeader",
    );
    let d = on(&i, Surface::Native);
    assert!(allowed(&d), "{d:?}");
    assert_eq!(d.reasons, ["column-header:delete"]);
    assert_eq!(on(&i, Surface::Web).verdict, Verdict::Confirm);
}

// ---------------------------------------------------------------- rule 3: drag

#[test]
fn a_drag_onto_a_trash_or_a_send_target_asks_with_a_drop_reason() {
    for (to, reason) in [
        ("Trash", "drop:trash"),
        ("Bin", "drop:bin"),
        ("Recycle Bin", "drop:recycle bin"),
        ("Corbeille", "drop:corbeille"),
        ("Poubelle", "drop:poubelle"),
        ("Éléments supprimés", "drop:elements supprimes"),
        ("AirDrop", "drop:airdrop"),
        ("Outbox", "drop:outbox"),
        ("Boîte d'envoi", "drop:boite d envoi"),
        ("Delete", "drop:delete"),
        ("Supprimer", "drop:supprimer"),
        ("Send", "drop:send"),
        ("Envoyer", "drop:envoyer"),
    ] {
        for surface in SURFACES {
            let i = read(
                drag(Selector::id("file"), title(to)),
                Some("Report.pdf"),
                "Cell",
            );
            let d = on(&i, surface);
            assert_eq!(d.verdict, Verdict::Confirm, "{to} on {surface:?}");
            assert!(
                d.reasons.iter().any(|r| normalize(r) == normalize(reason)),
                "{to}: {:?}",
                d.reasons
            );
        }
    }
    // Found by identifier: read split, as any identifier.
    let i = read(
        drag(
            Selector::id("file"),
            Selector::id("dockTrash").with_title("Dock"),
        ),
        Some("Report.pdf"),
        "Cell",
    );
    assert!(on(&i, Surface::Native)
        .reasons
        .contains(&"drop:trash".to_owned()));
}

#[test]
fn drop_target_words_are_read_in_a_drop_target_only() {
    let gate = WordGate::new();
    for (_, words) in DROP_TARGET_WORDS {
        for w in *words {
            // A press of the sidebar's Trash opens it.
            let press = read(StepAction::Click(title(w)), None, "Row");
            let is_risk_word = !gate.risk_words_in(w).is_empty();
            if !is_risk_word {
                assert!(
                    allowed(&gate.assess_on(&press, Surface::Native)),
                    "{w}: a click on it asks"
                );
            }
            // A drop on it asks.
            let i = read(drag(Selector::id("f"), title(w)), Some("a.txt"), "Cell");
            assert_eq!(
                gate.assess_on(&i, Surface::Native).verdict,
                Verdict::Confirm,
                "{w}"
            );
            // Dragging it somewhere harmless is judged on its own label.
            let i = read(drag(title(w), title("Documents")), Some(w), "Row");
            assert_eq!(
                gate.assess_on(&i, Surface::Native).verdict == Verdict::Allow,
                !is_risk_word,
                "{w}"
            );
        }
    }
}

#[test]
fn a_drag_is_judged_as_a_press_on_its_source_and_its_drop_target() {
    // Harmless both ends.
    let ok = read(
        drag(Selector::id("file"), title("Documents")),
        Some("Report.pdf"),
        "Cell",
    );
    assert_eq!(on(&ok, Surface::Native), GateDecision::allow());
    assert_eq!(on(&ok, Surface::Web), GateDecision::allow());
    // A risky source.
    let i = read(
        drag(Selector::id("b"), title("Documents")),
        Some("Delete"),
        "Button",
    );
    assert_eq!(on(&i, Surface::Native).reasons, ["word:delete"]);
    // Nothing to read at either end.
    let i = read(drag(Selector::id("a"), title("Documents")), None, "Cell");
    assert_eq!(on(&i, Surface::Native).reasons, ["unknown-target"]);
    let i = read(
        drag(Selector::id("a"), Selector::id("b")),
        Some("Report.pdf"),
        "Cell",
    );
    assert_eq!(on(&i, Surface::Native).reasons, ["drop:unknown-target"]);
    // Both: the stricter verdict, with every reason.
    let i = read(drag(title("Send"), title("Trash")), None, "Button");
    let d = on(&i, Surface::Native);
    assert_eq!(d.verdict, Verdict::Confirm);
    assert!(d.reasons.contains(&"drop:trash".to_owned()), "{d:?}");
    assert!(d.reasons.contains(&"word:send".to_owned()), "{d:?}");
    // A drag commits what its dialog proposes.
    let i = GateInput {
        context: Some("Delete 3 items?".into()),
        ..ok.clone()
    };
    assert_eq!(on(&i, Surface::Native).reasons, ["context:delete"]);
    // A back-out label clears no drag.
    let i = read(drag(title("Cancel"), title("Trash")), None, "Button");
    assert_eq!(on(&i, Surface::Native).verdict, Verdict::Confirm);
    // An extra word in the drop target counts.
    let extra = WordGate::new().with_extra_words(["documents"]);
    assert_eq!(
        extra.assess_on(&ok, Surface::Native).reasons,
        ["extra:documents"]
    );
}

// ---------------------------------------------------------------- rule 4: stroke

#[test]
fn a_stroke_on_a_native_drawing_surface_passes_without_a_title() {
    for role in ["Canvas", "AXCanvas", "AXLayoutArea", "LayoutArea"] {
        let i = read(stroke(Selector::id("canvas")), None, role);
        assert_eq!(on(&i, Surface::Native), GateDecision::allow(), "{role}");
    }
}

#[test]
fn a_stroke_anywhere_else_asks() {
    let canvas = read(stroke(Selector::id("canvas")), None, "Canvas");
    for surface in [Surface::Web, Surface::Unknown] {
        let d = on(&canvas, surface);
        assert_eq!(d.reasons, ["stroke:surface-not-native"], "{surface:?}");
    }
    assert_eq!(
        WordGate::new().assess(&canvas).verdict,
        Verdict::Confirm,
        "assess knows no surface"
    );
    // Roles: a group in a drawing app is not enough.
    for role in [
        "Group",
        "Button",
        "List",
        "ScrollArea",
        "TextArea",
        "WebArea",
        "Image",
        "AXImage",
    ] {
        let i = read(stroke(Selector::id("x")), None, role);
        let d = on(&i, Surface::Native);
        assert_eq!(d.reasons, ["stroke:not-a-drawing-surface"], "{role}");
    }
    let mut unknown_role = canvas.clone();
    unknown_role.target_role = None;
    assert_eq!(
        on(&unknown_role, Surface::Native).reasons,
        ["stroke:not-a-drawing-surface"]
    );
    // Never on a secure field, nor one whose state is unknown.
    let secure = GateInput {
        target_secure: Some(true),
        ..canvas.clone()
    };
    assert_eq!(on(&secure, Surface::Native).reasons, ["secure-field"]);
    let unknown = GateInput {
        target_secure: None,
        ..canvas.clone()
    };
    assert_eq!(
        on(&unknown, Surface::Native).reasons,
        ["stroke:secure-unknown"]
    );
    // A risky label, a declared risk, an advisory score still ask.
    let i = read(stroke(title("Send")), None, "Canvas");
    assert_eq!(on(&i, Surface::Native).reasons, ["word:send"]);
    let declared = GateInput {
        declared_risk: Some("sign".into()),
        ..canvas.clone()
    };
    assert_eq!(on(&declared, Surface::Native).verdict, Verdict::Confirm);
    let advisory = GateInput {
        advisory_score: Some(0.7),
        ..canvas.clone()
    };
    assert_eq!(on(&advisory, Surface::Native).verdict, Verdict::Confirm);
}

// ---------------------------------------------------------------- monotonicity

/// On every surface, for every gesture: a declared risk, a more secure
/// state, an advisory score or an extra word never turns Confirm into
/// Allow, and a native surface is the only one that allows more.
#[test]
fn raising_anything_never_lowers_a_gesture() {
    let base = WordGate::new();
    let extra = WordGate::new().with_extra_words(["report", "documents", "canvas"]);
    let sels = [
        title("Delete"),
        title("Report"),
        title("Trash"),
        Selector::id("canvas"),
        Selector::id("deleteButton"),
        title("Cancel"),
        title("OK"),
    ];
    let mut actions = Vec::new();
    for s in &sels {
        for (b, c, h) in [
            (MouseButton::Right, 1, 0),
            (MouseButton::Right, 2, 0),
            (MouseButton::Left, 2, 0),
            (MouseButton::Middle, 1, 0),
            (MouseButton::Left, 1, 500),
        ] {
            actions.push(click(s.clone(), b, c, h));
        }
        actions.push(stroke(s.clone()));
        for t in &sels {
            actions.push(drag(s.clone(), t.clone()));
        }
    }
    let roles = [None, Some("Button"), Some("Canvas"), Some("ColumnHeader")];
    let labels = [None, Some("Report"), Some("Send"), Some("Cancel")];
    let contexts = [None, Some(""), Some("Delete 3 items?")];
    let secure = [Some(false), None, Some(true)];
    let (mut allows, mut confirms) = (0, 0);
    for a in &actions {
        for role in roles {
            for label in labels {
                for context in contexts {
                    for (si, s) in secure.iter().enumerate() {
                        let i = GateInput {
                            action: a.clone(),
                            target_label: label.map(str::to_owned),
                            target_role: role.map(str::to_owned),
                            context: context.map(str::to_owned),
                            target_secure: *s,
                            declared_risk: None,
                            advisory_score: None,
                        };
                        for surface in SURFACES {
                            let d = base.assess_on(&i, surface);
                            if allowed(&d) {
                                allows += 1;
                                if surface != Surface::Native {
                                    assert!(allowed(&base.assess_on(&i, Surface::Native)), "{i:?}");
                                }
                                continue;
                            }
                            confirms += 1;
                            let raised = [
                                GateInput {
                                    declared_risk: Some("x".into()),
                                    ..i.clone()
                                },
                                GateInput {
                                    advisory_score: Some(0.9),
                                    ..i.clone()
                                },
                            ];
                            for r in raised.iter().chain(
                                secure[si..]
                                    .iter()
                                    .map(|m| GateInput {
                                        target_secure: *m,
                                        ..i.clone()
                                    })
                                    .collect::<Vec<_>>()
                                    .iter(),
                            ) {
                                assert_eq!(
                                    base.assess_on(r, surface).verdict,
                                    Verdict::Confirm,
                                    "{r:?} on {surface:?}"
                                );
                            }
                            assert_eq!(
                                extra.assess_on(&i, surface).verdict,
                                Verdict::Confirm,
                                "{i:?}"
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(allows > 500 && confirms > 500, "{allows} {confirms}");
}

/// A selector that names part of a title proves nothing about the rest:
/// the element's whole label (`target_label`, read for every action) is
/// judged, whatever the selector says.
#[test]
fn a_partial_title_selector_is_judged_on_the_whole_label() {
    let part = |t: &str| Selector {
        title_contains: Some(t.into()),
        ..Selector::default()
    };
    for (action, label, role) in [
        (
            click(part("Del"), MouseButton::Left, 2, 0),
            "Delete",
            "Button",
        ),
        (
            click(part("Se"), MouseButton::Middle, 1, 0),
            "Send",
            "Button",
        ),
        (stroke(part("Si")), "Sign and send", "Canvas"),
        (drag(part("Del"), title("Documents")), "Delete", "Button"),
    ] {
        let i = read(action.clone(), Some(label), role);
        let d = on(&i, Surface::Native);
        assert_eq!(d.verdict, Verdict::Confirm, "{action:?}: {d:?}");
    }
    // The drop target has no label of its own in the input: the executor
    // replaces a partial title by the found element's title. As written,
    // with a partial title, the gate cannot know it is the Trash; with the
    // whole title it asks.
    let found = read(
        drag(Selector::id("f"), title("Trash")),
        Some("a.txt"),
        "Cell",
    );
    assert!(on(&found, Surface::Native)
        .reasons
        .contains(&"drop:trash".to_owned()));
}
