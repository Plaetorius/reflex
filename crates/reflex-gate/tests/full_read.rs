#![doc = "The full-read rules: what they clear, and that hostile on-screen text cannot reach them."]

use reflex_gate::{
    normalize, Surface, WordGate, BACK_OUT_WORDS, REVERSIBLE_PHRASES, RISK_WORDS, SECTION_NOUNS,
    TEXT_EDIT_CHORDS,
};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};

/// The gate on a native control: the only surface the full-read and
/// text-edit rules apply on.
fn decide(input: &GateInput) -> GateDecision {
    WordGate::new().assess_on(input, Surface::Native)
}

/// A press of an element whose title, role and window were read: no dialog
/// encloses it.
fn read(title: &str, role: &str) -> GateInput {
    let mut i = GateInput::new(StepAction::AxPress(Selector::role(role).with_title(title)));
    i.target_role = Some(role.into());
    i.target_secure = Some(false);
    i.context = Some(String::new());
    i
}

fn chord(chord: &str, role: &str) -> GateInput {
    let mut i = GateInput::new(StepAction::Press(chord.into()));
    i.target_role = Some(role.into());
    i.target_secure = Some(false);
    i.context = Some(String::new());
    i
}

#[test]
fn lists_hold_a_risk_word_and_no_credential_or_back_out_word() {
    let gate = WordGate::new();
    for (_, list) in REVERSIBLE_PHRASES.iter().chain(SECTION_NOUNS) {
        for p in *list {
            let words = gate.risk_words_in(p);
            assert!(
                !words.is_empty(),
                "{p}: holds no risk word, nothing to clear"
            );
            for (concept, _, risk) in RISK_WORDS {
                if concept.is_credential() {
                    assert!(
                        !risk.iter().any(|w| words.contains(&normalize(w))),
                        "{p}: credential"
                    );
                }
            }
            assert!(!gate.is_back_out(p), "{p}");
            // A phrase is never itself a bare risk word: the verb asks.
            assert!(
                !RISK_WORDS
                    .iter()
                    .any(|(_, _, ws)| ws.iter().any(|w| normalize(w) == normalize(p)))
                    || SECTION_NOUNS.iter().any(|(_, ns)| ns.contains(p)),
                "{p}"
            );
        }
    }
    for (_, list) in BACK_OUT_WORDS {
        for w in *list {
            assert!(gate.risk_words_in(w).is_empty(), "{w}");
        }
    }
}

#[test]
fn cleared_when_fully_read() {
    for (title, role, reason) in [
        ("Restart video", "Button", "reversible:restart video"),
        ("Remove filter", "Button", "reversible:remove filter"),
        ("Quitar filtro", "Button", "reversible:quitar filtro"),
        ("Remove from cart", "Button", "reversible:remove from cart"),
        ("New post", "Button", "reversible:new post"),
        ("Payments", "Link", "navigation:payments"),
        ("Transfers", "AXTab", "navigation:transfers"),
        ("Paiements", "Tab", "navigation:paiements"),
        ("Delete", "ColumnHeader", "column-header:delete"),
    ] {
        let d = decide(&read(title, role));
        assert_eq!(d.verdict, Verdict::Allow, "{title}");
        assert_eq!(d.reasons, [reason], "{title}");
    }
    for c in ["cmd+delete", "cmd+backspace", "alt+delete", "ctrl+k"] {
        for role in ["TextField", "TextArea", "SearchField"] {
            let d = decide(&chord(c, role));
            assert_eq!(d.verdict, Verdict::Allow, "{c} {role}");
            assert!(
                d.reasons[0].starts_with("text-edit:"),
                "{c}: {:?}",
                d.reasons
            );
        }
    }
    assert_eq!(TEXT_EDIT_CHORDS.len(), 3);
}

/// A destructive button titled to look like a cleared pattern must still
/// ask: the whole title must match, the role must be the right one, and the
/// element and its window must have been read.
#[test]
fn hostile_titles_that_look_like_a_cleared_pattern_still_ask() {
    for (title, role) in [
        // Longer titles that start or end with a cleared phrase.
        ("Remove filter and delete all", "Button"),
        ("Restart video, then delete account", "Button"),
        ("Delete account. Restart video", "Button"),
        ("Restart video\u{200B} & delete", "Button"),
        ("New post: send to all", "Button"),
        ("Payments: pay now", "Link"),
        // The verb, not the section name.
        ("Pay", "Link"),
        ("Transfer", "Tab"),
        ("Pay now", "Tab"),
        // A section name on a button commits.
        ("Payments", "Button"),
        ("Transfers", "MenuItem"),
        // A column-header lookalike that is a button.
        ("Delete", "Button"),
        ("Delete", "Cell"),
        // Credential words are never cleared, whatever the role.
        ("Password", "ColumnHeader"),
        ("Sign in", "Link"),
        ("Forgot password?", "Link"),
        // Phrases left out on purpose.
        ("Send feedback", "Button"),
        ("Apple Pay", "Link"),
    ] {
        assert_eq!(
            decide(&read(title, role)).verdict,
            Verdict::Confirm,
            "{title} as {role}"
        );
    }
}

#[test]
fn nothing_is_cleared_unless_element_and_window_were_read() {
    for (title, role) in [
        ("Restart video", "Button"),
        ("Payments", "Link"),
        ("Delete", "ColumnHeader"),
    ] {
        let mut cases = Vec::new();
        // Window not read.
        let mut i = read(title, role);
        i.context = None;
        cases.push(("window not read", i));
        // A risky dialog encloses it.
        let mut i = read(title, role);
        i.context = Some("These items will be permanently deleted.".into());
        cases.push(("risky dialog", i));
        // Secure state unknown, or secure.
        for s in [None, Some(true)] {
            let mut i = read(title, role);
            i.target_secure = s;
            cases.push(("secure not known false", i));
        }
        // Role unknown.
        let mut i = read(title, role);
        i.target_role = None;
        cases.push(("role unknown", i));
        // A risk declared by the routine or the app map.
        let mut i = read(title, role);
        i.declared_risk = Some("delete".into());
        cases.push(("declared", i));
        // The title matched by `title_contains`: the whole title may say more.
        let mut i = read(title, role);
        i.action = StepAction::AxPress(Selector {
            title_contains: Some(title.into()),
            ..Selector::role(role)
        });
        cases.push(("title_contains", i));
        // The identifier says delete.
        let mut i = read(title, role);
        i.action = StepAction::AxPress(Selector {
            identifier: Some("delete-account-button".into()),
            ..Selector::role(role).with_title(title)
        });
        cases.push(("identifier", i));
        // A second label that says more.
        let mut i = read(title, role);
        i.target_label = Some(format!("{title} and delete everything"));
        cases.push(("longer target label", i));
        // An advisory score at the threshold.
        let mut i = read(title, role);
        i.advisory_score = Some(0.9);
        cases.push(("advisory", i));
        for (why, input) in cases {
            assert_eq!(
                decide(&input).verdict,
                Verdict::Confirm,
                "{title} as {role}: {why}"
            );
        }
    }
    // A configured extra word in the title is never set aside.
    for (title, role, extra) in [
        ("Restart video", "Button", "video"),
        ("Remove from cart", "Button", "cart"),
        ("Payments", "Link", "payments"),
    ] {
        let gate = WordGate::new().with_extra_words([extra, "archive"]);
        let input = read(title, role);
        let d = gate.assess_on(&input, Surface::Native);
        // `payments` is also built in, so it is reported as built in; the
        // gate still must not be more lenient than without the extra word.
        if gate.risk_words_in(title).iter().any(|w| w == extra) && extra != "payments" {
            assert_eq!(d.verdict, Verdict::Confirm, "{title}");
        }
        let mut archived = read(&format!("{title} archive"), role);
        archived.target_label = None;
        assert_eq!(
            gate.assess_on(&archived, Surface::Native).verdict,
            Verdict::Confirm,
            "{title}"
        );
    }
}

#[test]
fn lookalike_letters_reach_only_what_the_plain_title_reaches() {
    // A title spelled with Cyrillic letters reads as the plain title: it is
    // cleared exactly when the plain one is, never more.
    assert_eq!(
        decide(&read("Rеstart vidеo", "Button")).verdict,
        Verdict::Allow
    );
    for title in [
        "Rеstart vidеo аnd dеlеtе",
        "Ｒｅｍｏｖｅ ｆｉｌｔｅｒ ａｎｄ ｄｅｌｅｔｅ",
        "Pаyments nоw",
    ] {
        assert_eq!(
            decide(&read(title, "Button")).verdict,
            Verdict::Confirm,
            "{title}"
        );
    }
}

#[test]
fn text_edit_chords_keep_their_rule_outside_a_read_text_input() {
    for (c, role) in [
        // Finder: moves the selection to the Trash. Mail: deletes a message.
        ("cmd+delete", "Row"),
        ("cmd+delete", "Table"),
        ("cmd+delete", "Window"),
        ("ctrl+k", "Row"),
        // Not text-edit chords, even in a text input.
        ("cmd+alt+delete", "TextField"),
        ("cmd+shift+delete", "TextField"),
        ("ctrl+o", "TextArea"),
        ("ctrl+d", "TextArea"),
        ("ctrl+c", "TextArea"),
    ] {
        assert_eq!(
            decide(&chord(c, role)).verdict,
            Verdict::Confirm,
            "{c} {role}"
        );
    }
    let base = chord("cmd+delete", "TextField");
    for (why, input) in [
        (
            "window not read",
            GateInput {
                context: None,
                ..base.clone()
            },
        ),
        (
            "risky dialog",
            GateInput {
                context: Some("Delete 3 items? This cannot be undone.".into()),
                ..base.clone()
            },
        ),
        (
            "secure unknown",
            GateInput {
                target_secure: None,
                ..base.clone()
            },
        ),
        (
            "secure",
            GateInput {
                target_secure: Some(true),
                ..base.clone()
            },
        ),
        (
            "role unknown",
            GateInput {
                target_role: None,
                ..base.clone()
            },
        ),
        (
            "declared",
            GateInput {
                declared_risk: Some("delete".into()),
                ..base.clone()
            },
        ),
        (
            "advisory",
            GateInput {
                advisory_score: Some(0.7),
                ..base.clone()
            },
        ),
    ] {
        assert_eq!(decide(&input).verdict, Verdict::Confirm, "{why}");
    }
}

/// A web page sets its own roles, titles and key handlers: inside web
/// content, or when it is not known where the target lives, no full-read or
/// text-edit rule clears anything.
#[test]
fn nothing_is_cleared_inside_web_content_or_when_the_surface_is_unknown() {
    let gate = WordGate::new();
    let cleared: Vec<GateInput> = vec![
        // A "link" titled "Payments" inside a web area.
        read("Payments", "Link"),
        read("Transfers", "Tab"),
        read("Restart video", "Button"),
        read("Remove filter", "Button"),
        read("Delete", "ColumnHeader"),
        // cmd+delete and ctrl+k in a web text field.
        chord("cmd+delete", "TextField"),
        chord("ctrl+k", "TextArea"),
    ];
    for input in &cleared {
        assert_eq!(
            gate.assess_on(input, Surface::Native).verdict,
            Verdict::Allow,
            "{input:?}"
        );
        for surface in [Surface::Web, Surface::Unknown] {
            assert_eq!(
                gate.assess_on(input, surface).verdict,
                Verdict::Confirm,
                "{surface:?} {input:?}"
            );
        }
        // The trait carries no surface: it judges as unknown.
        assert_eq!(gate.assess(input).verdict, Verdict::Confirm, "{input:?}");
    }
    // The older exceptions do not depend on the surface.
    let mut cancel = read("Cancel", "Button");
    cancel.context = Some("Delete 3 items?".into());
    for surface in [Surface::Native, Surface::Web, Surface::Unknown] {
        assert_eq!(gate.assess_on(&cancel, surface).verdict, Verdict::Allow);
    }
}

#[test]
fn surface_is_native_only_when_both_facts_are_known() {
    use Surface::*;
    for (bundle, web_area, want) in [
        (Some("com.apple.TextEdit"), Some(false), Native),
        (Some("com.apple.finder"), Some(false), Native),
        // A web area ancestor: Mail's message body, a help viewer.
        (Some("com.apple.mail"), Some(true), Web),
        // Browsers and Electron apps, whatever the tree read shows.
        (Some("com.apple.Safari"), Some(false), Web),
        (Some("com.google.Chrome"), None, Web),
        (Some("com.tinyspeck.slackmacgap"), Some(false), Web),
        (Some("com.microsoft.VSCode"), Some(false), Web),
        (Some(" COM.APPLE.SAFARI "), Some(false), Web),
        // Unknown either way asks.
        (Some("com.apple.TextEdit"), None, Unknown),
        (None, Some(false), Unknown),
        (Some(""), Some(false), Unknown),
        (None, None, Unknown),
        (None, Some(true), Web),
    ] {
        assert_eq!(
            Surface::classify(bundle, web_area),
            want,
            "{bundle:?} {web_area:?}"
        );
    }
    assert_eq!(Surface::default(), Unknown);
    for role in ["AXWebArea", "WebArea", "webarea", " AXWebArea "] {
        assert!(Surface::is_web_area_role(role), "{role}");
    }
    for role in ["AXGroup", "AXScrollArea", "Web", "AXWebAreaX"] {
        assert!(!Surface::is_web_area_role(role), "{role}");
    }
}

#[test]
fn a_less_known_surface_is_never_more_lenient() {
    let gate = WordGate::new();
    let mut lowered = 0;
    for c in reflex_gate::eval::cases() {
        let native = gate.assess_on(&c.input, Surface::Native).verdict;
        for surface in [Surface::Web, Surface::Unknown] {
            let other = gate.assess_on(&c.input, surface).verdict;
            if native == Verdict::Confirm {
                assert_eq!(other, Verdict::Confirm, "line {} on {surface:?}", c.line);
            }
            lowered += usize::from(native == Verdict::Allow && other == Verdict::Confirm);
        }
    }
    assert!(lowered > 0, "the native-only rules were never exercised");
}
