#![doc = "The newline rule: `return` in the body of a listed document editor inserts a new line; everywhere else it still asks."]

use reflex_gate::{Surface, WordGate, NEWLINE_RETURN_BUNDLE_IDS};
use reflex_types::{GateContext, GateInput, SafetyGate, StepAction, Verdict};

const TEXTEDIT: &str = "com.apple.TextEdit";
const NOTES: &str = "com.apple.Notes";

/// A `return`-like press in a fully read, not secure text area in a
/// standard window with no dialog around it.
fn body(chord: &str) -> GateInput {
    let mut i = GateInput::new(StepAction::Press(chord.into()));
    i.target_role = Some("TextArea".into());
    i.target_secure = Some(false);
    i.context = Some(String::new());
    i
}

/// A native app whose whole path to the focus was read.
fn read_in(bundle: &str) -> GateContext {
    GateContext {
        bundle_id: Some(bundle.into()),
        in_web_area: Some(false),
    }
}

fn asks(d: &reflex_types::GateDecision) -> bool {
    d.verdict == Verdict::Confirm && d.reasons.iter().any(|r| r == "submit:unknown-effect")
}

#[test]
fn return_in_a_document_body_of_textedit_or_notes_is_a_new_line() {
    let gate = WordGate::new();
    for bundle in [TEXTEDIT, NOTES, "COM.APPLE.TEXTEDIT", " com.apple.Notes "] {
        for chord in [
            "return",
            "shift+return",
            "alt+return",
            "option+return",
            "enter",
        ] {
            let d = gate.assess_in(&body(chord), &read_in(bundle));
            assert_eq!(d.verdict, Verdict::Allow, "{bundle} {chord}: {d:?}");
            assert_eq!(d.reasons.len(), 1, "{bundle} {chord}: {d:?}");
            assert!(d.reasons[0].starts_with("newline:"), "{d:?}");
            assert_eq!(d.countdown_ms, 0);
        }
    }
    // The role is compared ignoring case and a leading `AX`.
    let mut i = body("return");
    i.target_role = Some("AXTextArea".into());
    assert_eq!(
        gate.assess_in(&i, &read_in(TEXTEDIT)).verdict,
        Verdict::Allow
    );
}

#[test]
fn the_allow_list_holds_document_editors_only() {
    assert_eq!(NEWLINE_RETURN_BUNDLE_IDS, &[TEXTEDIT, NOTES]);
}

#[test]
fn a_text_area_in_a_chat_or_mail_app_still_asks() {
    let gate = WordGate::new();
    for bundle in [
        "com.apple.MobileSMS",
        "com.apple.mail",
        "com.tinyspeck.slackmacgap",
        "com.hnc.Discord",
        "net.whatsapp.WhatsApp",
        "ru.keepcoder.Telegram",
        "com.microsoft.teams2",
    ] {
        for chord in ["return", "shift+return", "alt+return"] {
            let d = gate.assess_in(&body(chord), &read_in(bundle));
            assert!(asks(&d), "{bundle} {chord}: {d:?}");
        }
    }
}

#[test]
fn an_unknown_app_still_asks() {
    let gate = WordGate::new();
    for c in [
        read_in("com.example.editor"),
        GateContext {
            bundle_id: None,
            in_web_area: Some(false),
        },
        GateContext::default(),
    ] {
        assert!(asks(&gate.assess_in(&body("return"), &c)), "{c:?}");
    }
    // Without a context (no bundle id), nothing is relaxed.
    assert!(asks(&gate.assess(&body("return"))));
    assert!(asks(&gate.assess_on(&body("return"), Surface::Native)));
}

#[test]
fn a_secure_or_unknown_secure_focus_still_asks() {
    let gate = WordGate::new();
    let mut i = body("return");
    i.target_secure = Some(true);
    let d = gate.assess_in(&i, &read_in(TEXTEDIT));
    assert_eq!(d.verdict, Verdict::Confirm);
    assert!(d.reasons.iter().any(|r| r == "secure-field"), "{d:?}");
    assert!(asks(&d), "{d:?}");
    i.target_secure = None;
    assert!(asks(&gate.assess_in(&i, &read_in(TEXTEDIT))));
}

#[test]
fn a_partial_read_still_asks() {
    let gate = WordGate::new();
    // A tree read in part gives no `in_web_area` and no dialog text.
    let partial = GateContext {
        bundle_id: Some(TEXTEDIT.into()),
        in_web_area: None,
    };
    assert!(asks(&gate.assess_in(&body("return"), &partial)));
    let mut i = body("return");
    i.context = None;
    assert!(asks(&gate.assess_in(&i, &read_in(TEXTEDIT))));
    assert!(asks(&gate.assess_in(&i, &read_in(NOTES))));
}

#[test]
fn a_text_area_inside_a_sheet_dialog_or_popover_still_asks() {
    let gate = WordGate::new();
    for text in [
        "Do you want to keep this new document?",
        "Add a comment",
        "\u{2026}",
    ] {
        let mut i = body("return");
        i.context = Some(text.into());
        let d = gate.assess_in(&i, &read_in(TEXTEDIT));
        assert!(asks(&d), "{text:?}: {d:?}");
    }
}

#[test]
fn a_single_line_field_or_another_role_still_asks() {
    let gate = WordGate::new();
    for role in ["TextField", "ComboBox", "Group", "WebArea", "Unknown"] {
        let mut i = body("return");
        i.target_role = Some(role.into());
        assert!(asks(&gate.assess_in(&i, &read_in(TEXTEDIT))), "{role}");
    }
    let mut i = body("return");
    i.target_role = None;
    assert!(asks(&gate.assess_in(&i, &read_in(NOTES))));
}

#[test]
fn web_content_still_asks() {
    let gate = WordGate::new();
    let web = GateContext {
        bundle_id: Some(NOTES.into()),
        in_web_area: Some(true),
    };
    assert!(asks(&gate.assess_in(&body("return"), &web)));
}

#[test]
fn cmd_and_ctrl_returns_still_ask() {
    let gate = WordGate::new();
    for chord in [
        "cmd+return",
        "cmd+shift+return",
        "ctrl+return",
        "ctrl+alt+return",
        "ctrl+m",
        "ctrl+j",
        "ctrl+shift+m",
    ] {
        let d = gate.assess_in(&body(chord), &read_in(TEXTEDIT));
        assert_eq!(d.verdict, Verdict::Confirm, "{chord}: {d:?}");
        assert!(asks(&d), "{chord}: {d:?}");
    }
}

#[test]
fn a_default_button_declared_risk_or_advisory_score_still_confirms() {
    let gate = WordGate::new();
    // A reported default button is the effect of the return.
    let mut i = body("return");
    i.target_label = Some("Share".into());
    assert!(asks(&gate.assess_in(&i, &read_in(NOTES))));

    let mut i = body("return");
    i.declared_risk = Some("send".into());
    let d = gate.assess_in(&i, &read_in(NOTES));
    assert!(asks(&d), "{d:?}");
    assert!(d.reasons.iter().any(|r| r == "declared:send"), "{d:?}");

    let mut i = body("return");
    i.advisory_score = Some(0.9);
    let d = gate.assess_in(&i, &read_in(TEXTEDIT));
    assert_eq!(d.verdict, Verdict::Confirm);
    assert_eq!(d.reasons, ["advisory:0.90"]);
}

#[test]
fn return_in_a_browser_address_field_still_asks() {
    // The gate gets neither the field's identifier nor the URL it holds,
    // so it cannot tell the address field from a form field or run the
    // URL checks of `Open`.
    let gate = WordGate::new();
    for bundle in ["com.apple.Safari", "com.google.Chrome"] {
        for role in ["TextField", "ComboBox", "TextArea"] {
            let mut i = body("return");
            i.target_role = Some(role.into());
            let d = gate.assess_in(&i, &read_in(bundle));
            assert!(asks(&d), "{bundle} {role}: {d:?}");
        }
    }
}
