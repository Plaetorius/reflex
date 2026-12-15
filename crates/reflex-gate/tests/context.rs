//! Dialog text (`GateInput::context`), neutral affirmatives, and declared
//! risks from verb frames (amendment 2).

use reflex_gate::{normalize, WordGate, AFFIRMATIVE_WORDS, BACK_OUT_WORDS, CONTEXT_WORDS};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};

fn press_in(title: &str, context: Option<&str>) -> GateInput {
    GateInput {
        context: context.map(str::to_owned),
        target_secure: Some(false),
        ..GateInput::new(StepAction::AxPress(
            Selector::role("Button").with_title(title),
        ))
    }
}

fn reasons(i: &GateInput) -> Vec<String> {
    WordGate::new().assess(i).reasons
}

fn verdict(i: &GateInput) -> Verdict {
    WordGate::new().assess(i).verdict
}

#[test]
fn risky_dialog_text_confirms_an_affirmative() {
    for (button, context, reason) in [
        (
            "OK",
            "Delete 3 items? This cannot be undone.",
            "context:delete",
        ),
        (
            "Yes",
            "Are you sure you want to unsubscribe?",
            "context:unsubscribe",
        ),
        (
            "Continue",
            "This will permanently erase the disk.",
            "context:erase",
        ),
        (
            "Confirm",
            "Transfer $500.00 to Jack Smith?",
            "context:transfer",
        ),
        (
            "Oui",
            "Supprimer définitivement ces éléments ?",
            "context:supprimer",
        ),
        (
            "OK",
            "Ce message sera envoyé à 120 destinataires.",
            "context:envoye",
        ),
        (
            "Aceptar",
            "¿Eliminar esta conversación?",
            "context:eliminar",
        ),
        ("Sí", "¿Confirmar el pago de 20 €?", "context:pago"),
        ("Ja", "Endgültig löschen?", "context:loschen"),
        (
            "OK",
            "Möchten Sie den Papierkorb wirklich leeren?",
            "context:leeren",
        ),
        (
            "Sim",
            "Excluir esta conta permanentemente?",
            "context:excluir",
        ),
        (
            "Sì",
            "Eliminare definitivamente il messaggio?",
            "context:eliminare",
        ),
        (
            "Replace",
            "Replacing it will overwrite its current contents.",
            "context:overwrite",
        ),
    ] {
        let r = reasons(&press_in(button, Some(context)));
        assert!(
            r.contains(&reason.to_owned()),
            "{button} in {context:?}: {r:?}"
        );
    }
}

#[test]
fn context_is_read_for_every_activation() {
    let ctx = Some("Delete this conversation?".to_owned());
    let cases = [
        GateInput::new(StepAction::Click(Selector::default().with_title("Next"))),
        GateInput::new(StepAction::Choose("Everyone".into())),
        GateInput {
            target_label: Some("OK".into()),
            target_role: Some("Button".into()),
            ..GateInput::new(StepAction::Press("return".into()))
        },
        GateInput {
            target_label: Some("OK".into()),
            target_role: Some("Button".into()),
            ..GateInput::new(StepAction::Press("space".into()))
        },
        GateInput {
            target_role: Some("SearchField".into()),
            ..GateInput::new(StepAction::Press("return".into()))
        },
    ];
    for mut i in cases {
        i.context = ctx.clone();
        i.target_secure = Some(false);
        assert!(reasons(&i).contains(&"context:delete".to_owned()), "{i:?}");
    }
}

#[test]
fn context_is_not_read_while_typing_or_focusing() {
    // Typing into a dialog's field commits nothing; the button that commits
    // is read with the dialog text.
    let ctx = Some("Delete your account? Type DELETE to confirm.".to_owned());
    let cases = [
        GateInput {
            target_label: Some("Confirmation".into()),
            target_role: Some("TextField".into()),
            ..GateInput::new(StepAction::Type("DELETE".into()))
        },
        GateInput::new(StepAction::AxFocus(Selector::id("confirm-field"))),
        GateInput::new(StepAction::AxSet {
            target: Selector::id("confirm-field"),
            value: "DELETE".into(),
        }),
        GateInput {
            target_role: Some("TextField".into()),
            ..GateInput::new(StepAction::Press("tab".into()))
        },
        GateInput {
            target_role: Some("TextField".into()),
            ..GateInput::new(StepAction::Press("space".into()))
        },
    ];
    for mut i in cases {
        i.context = ctx.clone();
        i.target_secure = Some(false);
        assert_eq!(WordGate::new().assess(&i), GateDecision::allow(), "{i:?}");
    }
    // Role context is unaffected: "Post your reply" typing stays relaxed.
    let i = GateInput {
        target_label: Some("Post your reply".into()),
        target_role: Some("TextArea".into()),
        context: Some("Delete draft?".into()),
        target_secure: Some(false),
        ..GateInput::new(StepAction::Type("hi".into()))
    };
    assert_eq!(reasons(&i), ["role-context:post"]);
}

#[test]
fn back_out_still_wins_in_a_risky_dialog() {
    for (button, context) in [
        ("Cancel", "Delete permanently?"),
        ("Annuler", "Supprimer définitivement ?"),
        ("Abbrechen", "Endgültig löschen?"),
        ("Cancelar", "¿Eliminar esta conversación?"),
        ("Não", "Excluir esta conta permanentemente?"),
        ("Annulla", "Eliminare definitivamente il messaggio?"),
    ] {
        let d = WordGate::new().assess(&press_in(button, Some(context)));
        assert_eq!(d.verdict, Verdict::Allow, "{button}");
        assert!(d.reasons[0].starts_with("back-out:"), "{d:?}");
    }
    // Return on a default button labeled Cancel is the same press.
    let i = GateInput {
        target_label: Some("Cancel".into()),
        target_role: Some("Button".into()),
        context: Some("Delete permanently?".into()),
        target_secure: Some(false),
        ..GateInput::new(StepAction::Press("return".into()))
    };
    assert_eq!(verdict(&i), Verdict::Allow);
    // But not over a declared risk or an extra word found in the dialog.
    let mut declared = press_in("Cancel", Some("Delete permanently?"));
    declared.declared_risk = Some("delete".into());
    assert_eq!(verdict(&declared), Verdict::Confirm);
    let g = WordGate::new().with_extra_words(["archive"]);
    let d = g.assess(&press_in("Cancel", Some("Archive everything?")));
    assert_eq!(d.reasons, ["extra:archive"]);
}

#[test]
fn save_changes_sheet() {
    let ctx = Some("Do you want to save the changes made to the document \"Report\"?");
    assert_eq!(verdict(&press_in("Don't Save", ctx)), Verdict::Confirm);
    assert_eq!(verdict(&press_in("Cancel", ctx)), Verdict::Allow);
    assert_eq!(verdict(&press_in("Save", ctx)), Verdict::Allow);
}

#[test]
fn harmless_dialog_text_allows() {
    for (button, context) in [
        ("OK", "Your changes have been saved."),
        ("OK", "Mise à jour terminée."),
        ("Aceptar", "La descarga ha terminado."),
        ("OK", "Die Datei wurde exportiert."),
        ("OK", "Arquivo salvo."),
        ("OK", "Aggiornamento completato."),
        ("Continue", ""),
    ] {
        assert_eq!(
            WordGate::new().assess(&press_in(button, Some(context))),
            GateDecision::allow(),
            "{button} in {context:?}"
        );
    }
}

#[test]
fn an_affirmative_with_unknown_dialog_text_confirms() {
    for (_, words) in AFFIRMATIVE_WORDS {
        for w in *words {
            assert_eq!(reasons(&press_in(w, None)), ["context:unknown"], "{w}");
            assert_eq!(verdict(&press_in(w, Some(""))), Verdict::Allow, "{w}");
        }
    }
    // Labels that are not neutral affirmatives are read on their own.
    for w in [
        "Next",
        "Save",
        "Done",
        "Weiter",
        "Avanti",
        "Open",
        "Jack Smith",
    ] {
        assert_eq!(verdict(&press_in(w, None)), Verdict::Allow, "{w}");
    }
    // An affirmative carried by every label only.
    let i = GateInput {
        target_label: Some("OK".into()),
        target_secure: Some(false),
        ..GateInput::new(StepAction::AxPress(Selector::default().with_title("Open")))
    };
    assert_eq!(verdict(&i), Verdict::Allow);
}

#[test]
fn word_lists_do_not_overlap_where_they_must_not() {
    let g = WordGate::new();
    for (_, words) in AFFIRMATIVE_WORDS {
        for w in *words {
            assert!(g.risk_words_in(w).is_empty(), "affirmative {w} is risky");
            assert!(!g.is_back_out(w), "affirmative {w} is a back-out word");
        }
    }
    let back_out: Vec<String> = BACK_OUT_WORDS
        .iter()
        .flat_map(|(_, w)| w.iter().map(|w| normalize(w)))
        .collect();
    for (_, words) in CONTEXT_WORDS {
        for w in *words {
            assert!(
                !back_out.contains(&normalize(w)),
                "context word {w} is back-out"
            );
        }
    }
}

#[test]
fn context_only_words_do_not_fire_on_labels() {
    for label in [
        "Sent",
        "Deleted",
        "Envoyés",
        "Gelöscht",
        "Eliminados",
        "Permanently",
    ] {
        let i = press_in(label, Some(""));
        assert_eq!(WordGate::new().assess(&i), GateDecision::allow(), "{label}");
    }
    let i = press_in("OK", Some("This message will be sent to 120 people."));
    assert_eq!(reasons(&i), ["context:sent"]);
}

#[test]
fn more_dialog_text_never_lowers() {
    let g = WordGate::new();
    for button in ["OK", "Cancel", "Next", "Delete", "Don't Save"] {
        for base in [None, Some(""), Some("Saved."), Some("Delete 3 items?")] {
            let before = g.assess(&press_in(button, base));
            let raised = format!("{} This cannot be undone.", base.unwrap_or(""));
            let after = g.assess(&press_in(button, Some(&raised)));
            if before.verdict == Verdict::Confirm {
                assert_eq!(after.verdict, Verdict::Confirm, "{button} {base:?}");
            }
        }
    }
}

/// Amendment 2: an irreversible verb frame reaches the gate as a declared
/// risk, which only raises. "post" and "pay" confirm whatever the action and
/// whatever the screen says.
#[test]
fn frame_risk_classes_arrive_as_declared_risk() {
    let g = WordGate::new();
    for risk in ["send", "delete", "pay", "post"] {
        let actions = [
            StepAction::Press("return".into()),
            StepAction::Press("tab".into()),
            StepAction::Type("hello".into()),
            StepAction::AxPress(Selector::default().with_title("Cancel")),
            StepAction::AxPress(Selector::default().with_title("Next")),
            StepAction::Call {
                name: "app.do".into(),
                args: Default::default(),
            },
            StepAction::Open("app://x".into()),
        ];
        for action in actions {
            let i = GateInput {
                target_label: Some("Reply to".into()),
                target_role: Some("TextField".into()),
                context: Some("Saved.".into()),
                target_secure: Some(false),
                declared_risk: Some(risk.into()),
                ..GateInput::new(action)
            };
            let d = g.assess(&i);
            assert_eq!(d.verdict, Verdict::Confirm, "{i:?}");
            assert!(d.reasons.contains(&format!("declared:{risk}")), "{d:?}");
        }
    }
}
