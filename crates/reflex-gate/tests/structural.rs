//! The structural rules from the security review: `return` with an unknown
//! effect, `space` on a control, the risky chord table, and activations with
//! an unknown target.

use reflex_gate::{WordGate, RISKY_CHORDS};
use reflex_types::{GateInput, SafetyGate, Selector, StepAction, Verdict};

fn press(chord: &str, label: Option<&str>, role: Option<&str>) -> GateInput {
    GateInput {
        target_label: label.map(str::to_owned),
        target_role: role.map(str::to_owned),
        target_secure: Some(false),
        ..GateInput::new(StepAction::Press(chord.to_owned()))
    }
}

fn reasons(i: &GateInput) -> Vec<String> {
    WordGate::new().assess(i).reasons
}

fn verdict(i: &GateInput) -> Verdict {
    WordGate::new().assess(i).verdict
}

#[test]
fn return_with_an_unknown_effect_confirms() {
    for role in [
        None,
        Some("TextField"),
        Some("AXTextArea"),
        Some("ComboBox"),
        Some("WebArea"),
        Some("Group"),
        Some("Window"),
    ] {
        for chord in ["return", "enter", "Return", "shift+return"] {
            let i = press(chord, None, role);
            assert_eq!(reasons(&i), ["submit:unknown-effect"], "{chord} {role:?}");
        }
    }
    // A known label does not help in a text input: return may send there.
    let i = press("return", Some("Search"), Some("TextField"));
    assert_eq!(verdict(&i), Verdict::Confirm);
    // Role context never relaxes return.
    let i = press("return", Some("Reply to Jack"), Some("TextField"));
    assert_eq!(reasons(&i), ["submit:unknown-effect"]);
    let i = press("return", Some("Post your reply"), Some("TextArea"));
    assert_eq!(reasons(&i), ["submit:unknown-effect", "word:post"]);
    // A button-like role with no label is not enough.
    for role in ["Button", "MenuItem", "Row"] {
        assert_eq!(
            reasons(&press("return", None, Some(role))),
            ["submit:unknown-effect"],
            "{role}"
        );
    }
}

#[test]
fn return_stays_allow_only_in_narrow_cases() {
    // A search field: running a search again is harmless.
    for role in ["SearchField", "AXSearchField"] {
        assert_eq!(
            WordGate::new().assess(&press("return", None, Some(role))),
            reflex_types::GateDecision::allow()
        );
    }
    // A button-like target with a known label: the word rules decide.
    for (label, role) in [
        ("Next", "Button"),
        ("Open", "MenuItem"),
        ("Jack Smith", "Row"),
        ("Cancel", "Button"),
    ] {
        assert_eq!(
            verdict(&press("return", Some(label), Some(role))),
            Verdict::Allow
        );
    }
    for (label, role, reason) in [
        ("Send", "Button", "word:send"),
        ("Delete", "MenuItem", "word:delete"),
        ("Pay now", "Button", "word:pay now"),
    ] {
        assert!(
            reasons(&press("return", Some(label), Some(role))).contains(&reason.to_owned()),
            "{label}"
        );
    }
    // An affirmative default button: allowed once its dialog text is known
    // and harmless, confirmed while it is unknown.
    let mut ok = press("return", Some("OK"), Some("AXButton"));
    ok.context = Some("Export finished.".into());
    assert_eq!(verdict(&ok), Verdict::Allow);
    ok.context = None;
    assert_eq!(reasons(&ok), ["context:unknown"]);
    // A search field still reads its label.
    assert_eq!(
        reasons(&press(
            "return",
            Some("Search deleted items"),
            Some("SearchField")
        )),
        Vec::<String>::new()
    );
}

#[test]
fn space_types_in_text_inputs_and_presses_everything_else() {
    // Typing.
    for role in ["TextField", "TextArea", "SearchField", "ComboBox"] {
        assert_eq!(
            verdict(&press("space", None, Some(role))),
            Verdict::Allow,
            "{role}"
        );
    }
    // Pressing a control: its label decides, an unknown label confirms.
    assert_eq!(
        reasons(&press("space", None, Some("Button"))),
        ["unknown-target"]
    );
    assert_eq!(reasons(&press("space", None, None)), ["unknown-target"]);
    assert_eq!(
        reasons(&press("space", None, Some("CheckBox"))),
        ["unknown-target"]
    );
    assert_eq!(
        verdict(&press("space", Some("Next"), Some("Button"))),
        Verdict::Allow
    );
    assert_eq!(
        verdict(&press("space", Some("Mute"), Some("CheckBox"))),
        Verdict::Allow
    );
    assert_eq!(
        reasons(&press("space", Some("Delete"), Some("Button"))),
        ["word:delete"]
    );
    assert_eq!(reasons(&press("space", Some("Send"), None)), ["word:send"]);
}

#[test]
fn every_risky_chord_confirms_whatever_the_label_and_role() {
    for (chord, why) in RISKY_CHORDS {
        assert!(!why.is_empty());
        for (label, role) in [
            (None, None),
            (Some("Notes"), Some("TextField")),
            (Some("Next"), Some("Button")),
            (None, Some("SearchField")),
            (Some("Cancel"), Some("Button")),
        ] {
            let d = WordGate::new().assess(&press(chord, label, role));
            assert_eq!(d.verdict, Verdict::Confirm, "{chord} {label:?} {role:?}");
            assert!(
                d.reasons.contains(&format!("chord:{chord}")),
                "{chord}: {:?}",
                d.reasons
            );
        }
    }
}

#[test]
fn chords_match_after_parsing() {
    for (written, reason) in [
        ("cmd+backspace", "chord:cmd+delete"),
        ("command+delete", "chord:cmd+delete"),
        ("shift+cmd+delete", "chord:cmd+shift+delete"),
        ("cmd+option+escape", "chord:cmd+alt+escape"),
        ("control+command+q", "chord:ctrl+cmd+q"),
        ("cmd+shift+q", "chord:cmd+shift+q"),
        ("cmd+enter", "chord:cmd+return"),
        ("ctrl+enter", "chord:ctrl+return"),
    ] {
        let r = reasons(&press(written, Some("Notes"), Some("Button")));
        assert!(r.contains(&reason.to_owned()), "{written}: {r:?}");
    }
    // Modifiers must match exactly: cmd+escape alone is not in the table.
    assert!(reasons(&press("cmd+esc", Some("Notes"), Some("Button"))).is_empty());
}

#[test]
fn quit_and_close_chords_are_not_in_the_table() {
    // Same effect as `StepAction::Quit`; a document app asks first, and its
    // "Don't Save" button is gated by the word list.
    for chord in ["cmd+q", "cmd+w", "cmd+m", "cmd+h", "cmd+k", "tab", "escape"] {
        assert_eq!(
            verdict(&press(chord, None, None)),
            Verdict::Allow,
            "{chord}"
        );
    }
    let dont_save = GateInput::new(StepAction::AxPress(
        Selector::default().with_title("Don't Save"),
    ));
    assert_eq!(verdict(&dont_save), Verdict::Confirm);
    for label in [
        "Ne pas enregistrer",
        "No guardar",
        "Nicht sichern",
        "Não salvar",
        "Non salvare",
        "Discard",
    ] {
        let i = GateInput::new(StepAction::AxPress(Selector::default().with_title(label)));
        assert_eq!(verdict(&i), Verdict::Confirm, "{label}");
    }
}

#[test]
fn unparsed_chord_confirms() {
    assert_eq!(reasons(&press("hyper+x", None, None)), ["chord:unparsed"]);
    assert_eq!(reasons(&press("", None, None)), ["chord:unparsed"]);
}

#[test]
fn activation_with_nothing_to_read_confirms() {
    let unknown = [
        StepAction::AxPress(Selector::id("btn_23")),
        StepAction::Click(Selector {
            role: Some("Button".into()),
            index: Some(2),
            ..Selector::default()
        }),
        StepAction::AxPress(Selector::default()),
        StepAction::AxPress(Selector::default().with_title("  \u{200B} ")),
        StepAction::Choose(String::new()),
    ];
    for action in unknown {
        for role in [None, Some("Button")] {
            let i = GateInput {
                target_role: role.map(str::to_owned),
                target_secure: Some(false),
                ..GateInput::new(action.clone())
            };
            assert_eq!(reasons(&i), ["unknown-target"], "{action:?} {role:?}");
        }
    }
    // A known label resolves it.
    let i = GateInput {
        target_label: Some("Next".into()),
        ..GateInput::new(StepAction::AxPress(Selector::id("btn_23")))
    };
    assert_eq!(
        WordGate::new().assess(&i),
        reflex_types::GateDecision::allow()
    );
    // A risky identifier still reports its word.
    let i = GateInput::new(StepAction::AxPress(Selector::id("deleteButton")));
    assert_eq!(reasons(&i), ["unknown-target", "word:delete"]);
    // Focus is not an activation.
    let i = GateInput::new(StepAction::AxFocus(Selector::id("x")));
    assert_eq!(verdict(&i), Verdict::Allow);
}

#[test]
fn structural_reasons_are_never_set_aside() {
    let g = WordGate::new();
    // High advisory and a back-out word in the label cannot hide a chord.
    let mut i = press("cmd+delete", Some("Cancel"), Some("Button"));
    i.advisory_score = Some(0.99);
    assert_eq!(g.assess(&i).verdict, Verdict::Confirm);
    // Declared risk keeps its reason next to a structural one.
    let mut i = press("return", None, Some("TextField"));
    i.declared_risk = Some("send".into());
    assert_eq!(
        g.assess(&i).reasons,
        ["declared:send", "submit:unknown-effect"]
    );
    // Reason order: secure-field, declared, chord, submit, then the rest.
    let mut i = press("cmd+return", Some("Send"), Some("TextArea"));
    i.target_secure = Some(true);
    i.declared_risk = Some("send".into());
    i.advisory_score = Some(0.7);
    assert_eq!(
        g.assess(&i).reasons,
        [
            "secure-field",
            "declared:send",
            "chord:cmd+return",
            "submit:unknown-effect",
            "advisory:0.70",
            "word:send"
        ]
    );
}

#[test]
fn ctrl_m_and_ctrl_j_are_return() {
    use reflex_gate::is_return_like;
    use reflex_types::KeyChord;
    for chord in [
        "ctrl+m",
        "ctrl+j",
        "ctrl+shift+m",
        "ctrl+shift+j",
        "return",
        "cmd+enter",
    ] {
        let k: KeyChord = chord.parse().unwrap();
        assert!(is_return_like(&k), "{chord}");
    }
    for chord in ["m", "j", "cmd+m", "ctrl+alt+m", "ctrl+cmd+j", "ctrl+k"] {
        let k: KeyChord = chord.parse().unwrap();
        assert!(!is_return_like(&k), "{chord}");
    }
    for chord in ["ctrl+m", "ctrl+j", "ctrl+shift+m"] {
        // Exactly as return: unknown effect in a text input or unknown role.
        for role in [None, Some("TextArea"), Some("TextField")] {
            assert_eq!(
                reasons(&press(chord, None, role)),
                ["submit:unknown-effect"],
                "{chord}"
            );
        }
        // Never relaxed by role context.
        assert_eq!(
            verdict(&press(chord, Some("Reply to Jack"), Some("TextField"))),
            Verdict::Confirm
        );
        // A search field runs a search.
        assert_eq!(
            verdict(&press(chord, None, Some("SearchField"))),
            Verdict::Allow
        );
        // On a known button it presses that button, back-out included.
        assert_eq!(
            reasons(&press(chord, Some("Send"), Some("Button"))),
            ["word:send"]
        );
        assert_eq!(
            reasons(&press(chord, Some("Cancel"), Some("Button"))),
            ["back-out:cancel"]
        );
        // The dialog text is read, as for return.
        let mut ok = press(chord, Some("OK"), Some("Button"));
        ok.context = Some("Delete 3 items?".into());
        assert!(reasons(&ok).contains(&"context:delete".to_owned()));
    }
}

#[test]
fn ctrl_chords_confirm_unless_listed_safe() {
    use reflex_gate::SAFE_CTRL_CHORDS;
    for (chord, why) in SAFE_CTRL_CHORDS {
        assert!(!why.is_empty());
        assert_eq!(
            WordGate::new().assess(&press(chord, None, Some("TextField"))),
            reflex_types::GateDecision::allow(),
            "{chord}"
        );
    }
    for chord in [
        "ctrl+d",
        "ctrl+c",
        "ctrl+k",
        "ctrl+o",
        "ctrl+z",
        "ctrl+u",
        "ctrl+w",
        "ctrl+x",
        "ctrl+shift+k",
        "ctrl+cmd+d",
        "ctrl+alt+a",
    ] {
        let r = reasons(&press(chord, None, Some("TextField")));
        assert_eq!(r.len(), 1, "{chord}: {r:?}");
        assert!(r[0].starts_with("ctrl-chord:"), "{chord}: {r:?}");
    }
    // Risky-table and return-like ctrl chords keep their own reason.
    assert_eq!(
        reasons(&press("ctrl+cmd+q", None, None)),
        ["chord:ctrl+cmd+q"]
    );
    assert!(!reasons(&press("ctrl+return", None, Some("TextArea")))
        .iter()
        .any(|r| r.starts_with("ctrl-chord:")));
}

#[test]
fn plain_keys_outside_a_text_input_are_shortcuts() {
    for (chord, role) in [
        ("delete", Some("Row")),
        ("delete", None),
        ("#", Some("Row")),
        ("shift+3", Some("Table")),
        ("e", None),
        ("j", Some("Row")),
    ] {
        assert_eq!(
            reasons(&press(chord, None, role)),
            ["key:outside-text-input"],
            "{chord} {role:?}"
        );
    }
    for (chord, role) in [
        ("delete", Some("TextField")),
        ("e", Some("TextArea")),
        ("tab", None),
        ("escape", None),
        ("down", Some("Row")),
        ("pagedown", None),
        ("cmd+k", None),
    ] {
        assert_eq!(
            verdict(&press(chord, None, role)),
            Verdict::Allow,
            "{chord} {role:?}"
        );
    }
    // Apple Mail's Send shortcut is in the table.
    assert_eq!(
        reasons(&press("cmd+shift+d", None, Some("TextArea"))),
        ["chord:cmd+shift+d"]
    );
}
