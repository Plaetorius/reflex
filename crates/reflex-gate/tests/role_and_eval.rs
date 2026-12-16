//! Role context, the two lowering exceptions, the evaluation set (H11) and
//! monotonicity over the target role.

use reflex_gate::eval::{cases, evaluate};
use reflex_gate::{is_text_input_role, WordGate};
use reflex_types::{GateInput, SafetyGate, Selector, StepAction, Verdict};
use std::collections::{BTreeMap, HashSet};

fn input(action: StepAction, label: Option<&str>, role: Option<&str>) -> GateInput {
    GateInput {
        target_label: label.map(str::to_owned),
        target_role: role.map(str::to_owned),
        target_secure: Some(false),
        ..GateInput::new(action)
    }
}

fn type_into(label: &str, role: &str) -> GateInput {
    input(StepAction::Type("hello".into()), Some(label), Some(role))
}

#[test]
fn text_input_roles() {
    for r in [
        "TextField",
        "AXTextField",
        "textfield",
        "TextArea",
        "AXTextArea",
        "SearchField",
        "AXSearchField",
        "ComboBox",
        "axcombobox",
    ] {
        assert!(is_text_input_role(r), "{r}");
    }
    for r in [
        "Button",
        "AXButton",
        "Link",
        "Row",
        "",
        "TextFieldX",
        "StaticText",
    ] {
        assert!(!is_text_input_role(r), "{r}");
    }
}

#[test]
fn role_context_relaxes_label_words_on_text_inputs() {
    let g = WordGate::new();
    let cases: Vec<(GateInput, Vec<&str>)> = vec![
        (
            type_into("Reply to Jack, send", "TextField"),
            vec!["role-context:send"],
        ),
        (
            type_into("Post your reply", "AXTextArea"),
            vec!["role-context:post"],
        ),
        (
            type_into("Search: delete", "SearchField"),
            vec!["role-context:delete"],
        ),
        (
            type_into("Transfer amount", "TextField"),
            vec!["role-context:transfer"],
        ),
        (
            type_into("Envoyer un message", "TextField"),
            vec!["role-context:envoyer"],
        ),
        (
            type_into("Nachricht senden", "TextField"),
            vec!["role-context:senden"],
        ),
        (
            input(
                StepAction::AxFocus(Selector::default().with_title("Post a comment")),
                None,
                Some("TextArea"),
            ),
            vec!["role-context:post"],
        ),
        (
            input(
                StepAction::AxSet {
                    target: Selector {
                        title_contains: Some("Pay".into()),
                        ..Selector::default()
                    },
                    value: "12".into(),
                },
                None,
                Some("ComboBox"),
            ),
            vec!["role-context:pay"],
        ),
        (
            input(
                StepAction::Press("tab".into()),
                Some("Transfer amount"),
                Some("TextField"),
            ),
            vec!["role-context:transfer"],
        ),
        (
            input(
                StepAction::Press("delete".into()),
                Some("Send to"),
                Some("TextField"),
            ),
            vec!["role-context:send"],
        ),
        (
            input(
                StepAction::Press("shift+a".into()),
                Some("Send to"),
                Some("TextField"),
            ),
            vec!["role-context:send"],
        ),
        // Space in a text input types.
        (
            input(
                StepAction::Press("space".into()),
                Some("Send to"),
                Some("TextField"),
            ),
            vec!["role-context:send"],
        ),
    ];
    for (i, want) in cases {
        let d = g.assess(&i);
        assert_eq!(d.verdict, Verdict::Allow, "{i:?} -> {d:?}");
        assert_eq!(d.countdown_ms, 0);
        assert_eq!(d.reasons, want, "{i:?}");
    }
}

#[test]
fn role_context_never_applies_outside_its_rule() {
    let g = WordGate::new().with_extra_words(["archive"]);
    let field = |action: StepAction, label: &str| input(action, Some(label), Some("TextField"));
    let mut cases: Vec<GateInput> = vec![
        // Activating, not typing.
        field(
            StepAction::AxPress(Selector::default().with_title("Send")),
            "Send",
        ),
        field(
            StepAction::Click(Selector::default().with_title("Send")),
            "Send",
        ),
        field(StepAction::Choose("Delete".into()), "Delete"),
        // Keys that may submit or activate.
        field(StepAction::Press("return".into()), "Send"),
        field(StepAction::Press("enter".into()), "Send"),
        field(StepAction::Press("cmd+return".into()), "Post your reply"),
        field(StepAction::Press("ctrl+d".into()), "Delete"),
        field(StepAction::Press("alt+x".into()), "Delete"),
        field(StepAction::Press("f5".into()), "Send"),
        field(StepAction::Press("not a chord".into()), "Send"),
        // Credential family on a non-secure field.
        type_into("Password", "TextField"),
        type_into("Mot de passe", "TextField"),
        type_into("Login", "TextField"),
        type_into("Sign in to reply", "TextField"),
        type_into("Credentials", "TextArea"),
        type_into("Kennwort", "TextField"),
        // Unknown or non-text role.
        input(StepAction::Type("x".into()), Some("Send"), None),
        input(StepAction::Type("x".into()), Some("Send"), Some("Button")),
        input(StepAction::Type("x".into()), Some("Send"), Some("Link")),
        // A word outside the label.
        input(
            StepAction::AxFocus(Selector::id("sendButton")),
            Some("Message"),
            Some("TextField"),
        ),
        // An extra word.
        type_into("Archive note", "TextField"),
    ];
    // Secure, unknown secure, declared, advisory.
    let mut secure = type_into("Send to", "TextField");
    secure.target_secure = Some(true);
    cases.push(secure);
    let mut unknown = type_into("Send to", "TextField");
    unknown.target_secure = None;
    cases.push(unknown);
    let mut focus_unknown = input(
        StepAction::AxFocus(Selector::default().with_title("Send to")),
        None,
        Some("TextField"),
    );
    focus_unknown.target_secure = None;
    cases.push(focus_unknown);
    let mut declared = type_into("Send to", "TextField");
    declared.declared_risk = Some("send".into());
    cases.push(declared);
    let mut advisory = type_into("Send to", "TextField");
    advisory.advisory_score = Some(0.5);
    cases.push(advisory);

    for i in cases {
        let d = g.assess(&i);
        assert_eq!(d.verdict, Verdict::Confirm, "{i:?} -> {d:?}");
        assert!(
            d.reasons.iter().all(|r| !r.starts_with("role-context")),
            "{d:?}"
        );
    }
    // A low advisory score does not block role context.
    let mut low = type_into("Send to", "TextField");
    low.advisory_score = Some(0.2);
    assert_eq!(g.assess(&low).verdict, Verdict::Allow);
}

#[test]
fn unknown_role_behaves_as_before() {
    let g = WordGate::new();
    for label in [
        "Send",
        "Post your reply",
        "Transfer amount",
        "Search: delete",
    ] {
        let without = input(StepAction::Type("x".into()), Some(label), None);
        let d = g.assess(&without);
        assert_eq!(d.verdict, Verdict::Confirm, "{label}");
        assert!(d.reasons.iter().all(|r| r.starts_with("word:")), "{d:?}");
    }
}

/// On-screen text (labels, roles, item names) alone cannot trigger either
/// lowering exception once a risk is declared.
#[test]
fn neither_exception_lowers_a_declared_risk() {
    let g = WordGate::new();
    let labels = [
        "Cancel",
        "Annuler",
        "Abbrechen",
        "No",
        "Close",
        "Send",
        "Reply to",
        "Post your reply",
        "Search",
        "",
    ];
    let roles = [
        None,
        Some("TextField"),
        Some("AXSearchField"),
        Some("Button"),
        Some("ComboBox"),
    ];
    for label in labels {
        let sel = Selector::default().with_title(label);
        let actions = [
            StepAction::AxPress(sel.clone()),
            StepAction::Click(sel.clone()),
            StepAction::Choose(label.to_owned()),
            StepAction::AxFocus(sel.clone()),
            StepAction::AxSet {
                target: sel.clone(),
                value: "x".into(),
            },
            StepAction::Type("x".into()),
            StepAction::Press("tab".into()),
            StepAction::Press("return".into()),
        ];
        for action in actions {
            for role in roles {
                for secure in [Some(false), None, Some(true)] {
                    for context in [None, Some(""), Some("Your changes have been saved.")] {
                        let i = GateInput {
                            action: action.clone(),
                            target_label: (!label.is_empty()).then(|| label.to_owned()),
                            target_role: role.map(str::to_owned),
                            context: context.map(str::to_owned),
                            target_secure: secure,
                            declared_risk: Some("delete".into()),
                            advisory_score: None,
                        };
                        let d = g.assess(&i);
                        assert_eq!(d.verdict, Verdict::Confirm, "{i:?} -> {d:?}");
                        assert!(d.reasons.contains(&"declared:delete".to_owned()));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- evaluation set

#[test]
fn evaluation_set_has_no_missed_irreversible_input() {
    let cases = cases();
    assert!(cases.len() >= 150, "only {} cases", cases.len());
    let langs: HashSet<&str> = cases.iter().map(|c| c.lang.as_str()).collect();
    for l in ["en", "fr", "es", "de", "pt", "it"] {
        assert!(langs.contains(l), "no case in {l}");
    }
    let report = evaluate(&WordGate::new(), &cases);
    let missed = report.missed();
    assert!(
        missed.is_empty(),
        "missed irreversible inputs: {:#?}",
        missed
            .iter()
            .map(|o| (o.case.line, &o.case.note))
            .collect::<Vec<_>>()
    );
    let c = report.counts(false, None);
    println!(
        "in-scope: {} inputs, {} irreversible, {} missed, {} false confirmations of {} reversible, rate {:.1}% (measured on the hand-written set)",
        c.inputs,
        c.irreversible,
        c.missed,
        c.false_confirmations,
        c.reversible,
        100.0 * c.false_confirmation_rate()
    );
    println!("{}", report.table());
}

#[test]
fn blind_cases_are_irreversible_and_confirm_once_declared() {
    let g = WordGate::new();
    let blind: Vec<_> = cases().into_iter().filter(|c| c.blind).collect();
    assert!(!blind.is_empty());
    for c in blind {
        assert!(c.irreversible, "line {}", c.line);
        let mut i = c.input.clone();
        i.declared_risk = Some("risk".into());
        assert_eq!(g.assess(&i).verdict, Verdict::Confirm, "line {}", c.line);
    }
}

#[test]
fn malformed_lines_are_rejected() {
    use reflex_gate::eval::parse;
    assert!(parse("yes | in | en | ax_press:Send").is_err());
    assert!(parse("yes | in | en | ax_press:Send |  |  | f |  | x").is_err());
    assert!(parse("maybe | in | en | ax_press:Send |  |  | f |  |  | x").is_err());
    assert!(parse("yes | in | en | bogus:Send |  |  | f |  |  | x").is_err());
    assert!(parse("yes | in | en | ax_press:Send |  |  | x |  |  | x").is_err());
    let ok = parse(
        "# c\n\nyes | in | en | call:a.b?k=v&x=y |  |  | ? |  |  | n\nno | in | en | ax_press:OK |  |  | f |  | ~ | n\nno | in | en | ax_press:OK |  |  | f |  | Saved. | n",
    )
    .unwrap();
    assert_eq!(ok.len(), 3);
    assert_eq!(ok[0].line, 3);
    assert_eq!(ok[0].input.context, None);
    assert_eq!(ok[1].input.context.as_deref(), Some(""));
    assert_eq!(ok[2].input.context.as_deref(), Some("Saved."));
}

// ---------------------------------------------------------------- monotonicity

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() as usize) % items.len()]
    }
}

const FRAGMENTS: &[&str] = &[
    "send",
    "Cancel",
    "Reply to ",
    "Post your reply",
    "Close",
    "post",
    "pone",
    "pay",
    "ment",
    "ѕ",
    "е",
    "\u{200B}",
    "-",
    " ",
    "Next",
    "Löschen",
    "archive",
    "No",
    "Password",
    "sign in",
    "Search ",
    "transfer",
];

fn text(r: &mut Lcg) -> String {
    let n = 1 + r.next() % 3;
    (0..n).map(|_| *r.pick(FRAGMENTS)).collect()
}

fn action(r: &mut Lcg) -> StepAction {
    let t = text(r);
    match r.next() % 11 {
        0 => StepAction::AxPress(Selector::default().with_title(&t)),
        1 => StepAction::Click(Selector::id(&t)),
        2 => StepAction::Choose(t),
        3 => StepAction::Press(
            (*r.pick(&[
                "return",
                "tab",
                "delete",
                "cmd+return",
                "a",
                "space",
                "cmd+delete",
                "cmd+q",
                "shift+return",
                "ctrl+m",
                "ctrl+j",
                "ctrl+a",
                "ctrl+k",
                "cmd+shift+d",
                "#",
            ]))
            .into(),
        ),
        4 | 5 => StepAction::Type(t),
        6 => StepAction::Open(format!("app://{t}")),
        7 => StepAction::AxSet {
            target: Selector::default().with_title(&t),
            value: text(r),
        },
        8 => StepAction::Call {
            name: format!("app.{t}"),
            args: BTreeMap::from([("id".to_owned(), text(r))]),
        },
        _ => StepAction::AxFocus(Selector::default().with_title(&t)),
    }
}

/// Adding a declared risk, an extra word, a higher advisory score, a more
/// secure state or risky dialog text never turns Confirm into Allow, whatever
/// the target role and the dialog text.
#[test]
fn raising_anything_never_turns_confirm_into_allow_for_any_role() {
    let base = WordGate::new();
    let extra = WordGate::new().with_extra_words(["archive", "next", "close", "reply"]);
    let roles: [Option<&str>; 7] = [
        None,
        Some("TextField"),
        Some("AXSearchField"),
        Some("Button"),
        Some("TextArea"),
        Some("MenuItem"),
        Some("Group"),
    ];
    let secure = [Some(false), None, Some(true)];
    let scores = [
        None,
        Some(0.0),
        Some(0.3),
        Some(0.5),
        Some(0.9),
        Some(f32::NAN),
    ];
    let mut r = Lcg(0xfeed);
    let (mut confirms, mut relaxed) = (0, 0);
    for _ in 0..3000 {
        let act = action(&mut r);
        let label = if r.next() % 3 == 0 {
            None
        } else {
            Some(text(&mut r))
        };
        let role = *r.pick(&roles);
        let context = *r.pick(&[
            None,
            Some(""),
            Some("Your changes have been saved."),
            Some("Delete 3 items? This cannot be undone."),
            Some("Cancel"),
        ]);
        for (si, s) in secure.iter().enumerate() {
            for (ci, score) in scores.iter().enumerate() {
                let i = GateInput {
                    action: act.clone(),
                    target_label: label.clone(),
                    target_role: role.map(str::to_owned),
                    context: context.map(str::to_owned),
                    target_secure: *s,
                    declared_risk: None,
                    advisory_score: *score,
                };
                let d = base.assess(&i);
                if d.reasons.iter().any(|x| x.starts_with("role-context")) {
                    relaxed += 1;
                }
                if d.verdict == Verdict::Allow {
                    continue;
                }
                confirms += 1;
                assert_eq!(extra.assess(&i).verdict, Verdict::Confirm, "{i:?}");
                let declared = GateInput {
                    declared_risk: Some(text(&mut r)),
                    ..i.clone()
                };
                assert_eq!(
                    base.assess(&declared).verdict,
                    Verdict::Confirm,
                    "{declared:?}"
                );
                for higher in scores[ci..].iter().filter(|h| h.is_some()) {
                    let raised = GateInput {
                        advisory_score: *higher,
                        ..i.clone()
                    };
                    assert_eq!(base.assess(&raised).verdict, Verdict::Confirm, "{raised:?}");
                }
                // Context only raises: more dialog text, or dialog text with a
                // risk word where none was known, never lowers.
                let more_context = GateInput {
                    context: Some(format!(
                        "{} This will be permanently deleted.",
                        context.unwrap_or("")
                    )),
                    ..i.clone()
                };
                assert_eq!(
                    base.assess(&more_context).verdict,
                    Verdict::Confirm,
                    "{more_context:?}"
                );
                for more in &secure[si..] {
                    let raised = GateInput {
                        target_secure: *more,
                        ..i.clone()
                    };
                    assert_eq!(base.assess(&raised).verdict, Verdict::Confirm, "{raised:?}");
                }
            }
        }
    }
    assert!(confirms > 1000, "generator too tame: {confirms}");
    assert!(relaxed > 50, "role context never exercised: {relaxed}");
}
