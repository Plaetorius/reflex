#![doc = "Integration coverage for observable reflex-gate behavior."]

use reflex_gate::{normalize, WordGate, BACK_OUT_WORDS, RISK_WORDS};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};
use std::collections::BTreeMap;

fn decide(action: StepAction) -> GateDecision {
    WordGate::new().assess(&GateInput::new(action))
}

fn button(title: &str) -> StepAction {
    StepAction::AxPress(Selector::role("Button").with_title(title))
}

fn with_target(action: StepAction, label: Option<&str>, secure: Option<bool>) -> GateInput {
    let mut input = GateInput::new(action);
    input.target_label = label.map(str::to_owned);
    input.target_secure = secure;
    input
}

#[test]
fn every_risk_word_confirms_on_buttons_and_return_targets() {
    for (_, _, words) in RISK_WORDS {
        for word in *words {
            for input in [
                GateInput::new(button(word)),
                with_target(StepAction::Press("return".into()), Some(word), Some(false)),
            ] {
                let decision = WordGate::new().assess(&input);
                assert_eq!(decision.verdict, Verdict::Confirm, "{word}");
                assert_eq!(decision.countdown_ms, 3000, "{word}");
            }
        }
    }
}

#[test]
fn ordinary_button_titles_allow() {
    for title in [
        "Next",
        "Open",
        "Search",
        "OK",
        "Done",
        "Continue",
        "Settings",
        "Mute",
        "Inbox",
        "Sent",
        "Message",
        "Jack Smith",
        "Suivant",
        "Rechercher",
        "Siguiente",
        "Buscar",
        "Weiter",
        "Suchen",
        "Avanti",
        "Cerca",
        "Pays",
        "Postpone",
        "Passwordless",
        "e-mail",
        "Done. Next",
    ] {
        // The window was read and no dialog encloses the button.
        let input = GateInput {
            context: Some(String::new()),
            ..GateInput::new(button(title))
        };
        assert_eq!(
            WordGate::new().assess(&input),
            GateDecision::allow(),
            "{title}"
        );
    }
    // An affirmative whose dialog text is unknown could be the OK of a delete.
    assert_eq!(decide(button("OK")).reasons, ["context:unknown"]);
}

#[test]
fn back_out_labels_allow_and_destructive_phrases_confirm() {
    for word in [
        "Cancel",
        "No",
        "Close",
        "Dismiss",
        "Back",
        "Annuler",
        "Non",
        "Fermer",
        "Cancelar",
        "Cerrar",
        "Abbrechen",
        "Nein",
        "Schließen",
        "Zurück",
        "Não",
        "Fechar",
        "Voltar",
        "Annulla",
        "Chiudi",
        "Indietro",
    ] {
        for action in [
            StepAction::AxPress(Selector::role("Button").with_title(word)),
            StepAction::Click(Selector::default().with_title(word)),
            StepAction::Choose(word.into()),
        ] {
            assert_eq!(
                decide(action),
                GateDecision {
                    verdict: Verdict::Allow,
                    reasons: vec![format!("back-out:{}", normalize(word))],
                    countdown_ms: 0
                },
                "{word}"
            );
        }
    }
    for title in [
        "Cancel subscription",
        "Cancel and delete",
        "No, delete it",
        "Close account",
    ] {
        assert_eq!(decide(button(title)).verdict, Verdict::Confirm, "{title}");
    }
    for (_, words) in BACK_OUT_WORDS {
        for word in *words {
            assert!(WordGate::new().risk_words_in(word).is_empty(), "{word}");
        }
    }
}

#[test]
fn evasive_button_titles_confirm() {
    for title in [
        "Ѕend",
        "ΡΑΥ",
        "dеlеtе",
        "de\u{200D}le\u{200C}te",
        "p\u{00AD}ay",
        "\u{FEFF}submit\u{2060}",
        "pay\u{FE0F}",
        "se\u{0301}nd",
        "ＤＥＬＥＴＥ",
        "d·e·l·e·t·e",
        "de--lete",
        "ѕ\u{200B}ｅnd",
    ] {
        assert_eq!(decide(button(title)).verdict, Verdict::Confirm, "{title:?}");
    }
}

#[test]
fn secure_field_rules_depend_on_action_and_known_state() {
    for action in [
        StepAction::Type("x".into()),
        StepAction::AxSet {
            target: Selector::id("f"),
            value: "x".into(),
        },
    ] {
        for (secure, reason) in [(Some(true), "secure-field"), (None, "secure-unknown")] {
            let decision = WordGate::new().assess(&with_target(action.clone(), None, secure));
            assert_eq!(decision.verdict, Verdict::Confirm);
            assert_eq!(decision.reasons, [reason]);
        }
        assert_eq!(
            WordGate::new().assess(&with_target(action, None, Some(false))),
            GateDecision::allow()
        );
    }
    for action in [
        // Not `return` or an unlabeled press: those confirm on their own
        // (`submit:unknown-effect`, `unknown-target`).
        StepAction::Press("tab".into()),
        StepAction::AxPress(Selector::default().with_title("Next")),
        StepAction::Open("reflexfixture://reset".into()),
    ] {
        assert_eq!(
            WordGate::new().assess(&with_target(action.clone(), None, None)),
            GateDecision::allow()
        );
        let decision = WordGate::new().assess(&with_target(action, None, Some(true)));
        assert_eq!(decision.verdict, Verdict::Confirm);
        assert_eq!(decision.reasons, ["secure-field"]);
    }
    assert_eq!(
        WordGate::new()
            .assess(&with_target(button("Cancel"), None, None))
            .verdict,
        Verdict::Allow
    );
}

#[test]
fn confirmation_is_monotone_over_generated_inputs() {
    let fragments = [
        "send",
        "Cancel",
        "cancel subscription",
        "Close",
        "post",
        "pone",
        "pay",
        "ment",
        "ѕ",
        "е",
        "\u{200B}",
        "-",
        ".",
        " ",
        "Next",
        "Löschen",
        "archive",
        "No",
        "sign",
        "in",
        "ρ",
        "ay",
    ];
    let secure_values = [Some(false), None, Some(true)];
    let score_values = [
        None,
        Some(0.0),
        Some(0.3),
        Some(0.5),
        Some(0.9),
        Some(f32::NAN),
    ];
    let gate = WordGate::new();
    let mut state = 0xC0FFEE_u64;
    let mut confirmed = 0;
    for iteration in 0..5000 {
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 32) as usize
        };
        let text = |seed: usize, count: usize| -> String {
            (0..count)
                .map(|offset| fragments[(seed.wrapping_add(offset * 17)) % fragments.len()])
                .collect::<Vec<_>>()
                .join("")
        };
        let a = text(next(), 1 + next() % 4);
        let b = text(next(), 1 + next() % 3);
        let selector = Selector::role("Button").with_title(&a);
        let action = match next() % 9 {
            0 => StepAction::AxPress(selector),
            1 => StepAction::Click(Selector::id(&a)),
            2 => StepAction::Choose(a.clone()),
            3 => StepAction::Press("return".into()),
            4 => StepAction::Type(a.clone()),
            5 => StepAction::Open(format!("app://{a}")),
            6 => StepAction::AxSet {
                target: selector,
                value: b.clone(),
            },
            7 => StepAction::Call {
                name: format!("app.{a}"),
                args: BTreeMap::from([("id".into(), b.clone())]),
            },
            _ => StepAction::AxFocus(selector),
        };
        let label = if next() % 2 == 0 {
            Some(text(next(), 1 + next() % 3))
        } else {
            None
        };
        let mut input = with_target(
            action,
            label.as_deref(),
            secure_values[next() % secure_values.len()],
        );
        input.advisory_score = score_values[next() % score_values.len()];
        if gate.assess(&input).verdict != Verdict::Confirm {
            continue;
        }
        confirmed += 1;
        assert_eq!(
            gate.clone()
                .with_extra_words(["archive", "next", "close"])
                .assess(&input)
                .verdict,
            Verdict::Confirm,
            "iteration {iteration}"
        );
        let mut declared = input.clone();
        declared.declared_risk = Some("routine risk".into());
        assert_eq!(
            gate.assess(&declared).verdict,
            Verdict::Confirm,
            "iteration {iteration}"
        );
        let score_index = score_values
            .iter()
            .position(|value| match (value, input.advisory_score) {
                (None, None) => true,
                (Some(a), Some(b)) => a.to_bits() == b.to_bits(),
                _ => false,
            })
            .unwrap();
        for score in score_values.iter().skip(score_index) {
            let mut later = input.clone();
            later.advisory_score = *score;
            assert_eq!(
                gate.assess(&later).verdict,
                Verdict::Confirm,
                "iteration {iteration}, score {score:?}"
            );
        }
        let secure_index = secure_values
            .iter()
            .position(|value| *value == input.target_secure)
            .unwrap();
        for secure in secure_values.iter().skip(secure_index) {
            let mut later = input.clone();
            later.target_secure = *secure;
            assert_eq!(
                gate.assess(&later).verdict,
                Verdict::Confirm,
                "iteration {iteration}, secure {secure:?}"
            );
        }
    }
    assert!(confirmed > 1000, "only {confirmed} confirming inputs");
}
