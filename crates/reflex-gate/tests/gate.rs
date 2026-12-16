#![doc = "Integration tests for the public reflex-gate API."]

use reflex_gate::{
    normalize, normalize_joined, Concept, Lang, WordGate, BACK_OUT_WORDS,
    DEFAULT_ADVISORY_THRESHOLD, DEFAULT_COUNTDOWN_MS, RISK_WORDS,
};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};
use std::collections::BTreeMap;

fn assess(action: StepAction) -> GateDecision {
    WordGate::new().assess(&GateInput::new(action))
}
fn press(label: Option<&str>) -> GateInput {
    let mut input = GateInput::new(StepAction::Press("return".into()));
    input.target_label = label.map(str::to_owned);
    // `return` lands on a default button whose label is known, so the word
    // rules decide (an unknown role would be `submit:unknown-effect`).
    input.target_role = Some("Button".into());
    input.target_secure = Some(false);
    input
}
fn label_input(action: StepAction, label: &str) -> GateInput {
    let mut i = GateInput::new(action);
    i.target_label = Some(label.into());
    i.target_role = Some("Button".into());
    i.target_secure = Some(false);
    i
}

#[test]
fn normalization_and_joined_readings() {
    for (s, n) in [
        ("Sign-in", "sign in"),
        ("Done. Send!", "done send"),
        ("supprimér", "supprimer"),
        ("Löschen", "loschen"),
        ("ѕеnd", "send"),
        ("ρay", "pay"),
        ("ＳＥＮＤ", "send"),
        ("Paßwort", "passwort"),
    ] {
        assert_eq!(normalize(s), n, "{s}");
    }
    for s in ["s-e-n-d", "s.e.n.d", "s_e_n_d"] {
        assert_eq!(normalize_joined(s), "send");
    }
    assert_eq!(normalize_joined("s e n d"), "send");
    assert_eq!(normalize_joined("a b"), "a b");
    assert_eq!(normalize_joined("Done. Send"), "done send");
    for s in [
        "s\u{200b}end",
        "s\u{200d}end",
        "s\u{200c}end",
        "s\u{feff}end",
        "s\u{00ad}end",
        "s\u{2060}end",
        "s\u{202e}end",
        "s\u{fe0f}end",
    ] {
        assert_eq!(normalize(s), "send", "{s:?}");
    }
}

#[test]
fn every_concept_language_group_has_handwritten_positive() {
    let samples: &[(Concept, Lang, &str)] = &[
        (Concept::Send, Lang::En, "Send"),
        (Concept::Send, Lang::Fr, "Envoyer"),
        (Concept::Send, Lang::Es, "Enviar"),
        (Concept::Send, Lang::De, "Absenden"),
        (Concept::Send, Lang::Pt, "Enviar"),
        (Concept::Send, Lang::It, "Invia"),
        (Concept::Submit, Lang::En, "Submit"),
        (Concept::Submit, Lang::Fr, "Soumettre"),
        (Concept::Submit, Lang::Es, "Someter"),
        (Concept::Submit, Lang::De, "Einreichen"),
        (Concept::Submit, Lang::Pt, "Submeter"),
        (Concept::Submit, Lang::It, "Sottometti"),
        (Concept::Post, Lang::En, "Publish"),
        (Concept::Post, Lang::Fr, "Publier"),
        (Concept::Post, Lang::Es, "Publicar"),
        (Concept::Post, Lang::De, "Veröffentlichen"),
        (Concept::Post, Lang::Pt, "Postar"),
        (Concept::Post, Lang::It, "Pubblicare"),
        (Concept::Delete, Lang::En, "Delete"),
        (Concept::Delete, Lang::Fr, "Supprimer"),
        (Concept::Delete, Lang::Es, "Eliminar"),
        (Concept::Delete, Lang::De, "Löschen"),
        (Concept::Delete, Lang::Pt, "Excluir"),
        (Concept::Delete, Lang::It, "Eliminare"),
        (Concept::Remove, Lang::En, "Remove"),
        (Concept::Remove, Lang::Fr, "Retirer"),
        (Concept::Remove, Lang::Es, "Quitar"),
        (Concept::Remove, Lang::De, "Entfernen"),
        (Concept::Remove, Lang::Pt, "Remover"),
        (Concept::Remove, Lang::It, "Rimuovi"),
        (Concept::Erase, Lang::En, "Erase"),
        (Concept::Erase, Lang::Fr, "Effacer"),
        (Concept::Erase, Lang::Es, "Borrar"),
        (Concept::Erase, Lang::De, "Tilgen"),
        (Concept::Erase, Lang::Pt, "Apagar"),
        (Concept::Erase, Lang::It, "Cancella"),
        (Concept::Buy, Lang::En, "Buy"),
        (Concept::Buy, Lang::Fr, "Acheter"),
        (Concept::Buy, Lang::Es, "Comprar"),
        (Concept::Buy, Lang::De, "Kaufen"),
        (Concept::Buy, Lang::Pt, "Comprar"),
        (Concept::Buy, Lang::It, "Acquista"),
        (Concept::Pay, Lang::En, "Pay"),
        (Concept::Pay, Lang::Fr, "Payer"),
        (Concept::Pay, Lang::Es, "Pagar"),
        (Concept::Pay, Lang::De, "Zahlen"),
        (Concept::Pay, Lang::Pt, "Pagar"),
        (Concept::Pay, Lang::It, "Pagare"),
        (Concept::Transfer, Lang::En, "Transfer"),
        (Concept::Transfer, Lang::Fr, "Virement"),
        (Concept::Transfer, Lang::Es, "Transferir"),
        (Concept::Transfer, Lang::De, "Überweisen"),
        (Concept::Transfer, Lang::Pt, "Transferir"),
        (Concept::Transfer, Lang::It, "Bonifico"),
        (Concept::Password, Lang::En, "Password"),
        (Concept::Password, Lang::Fr, "Mot de passe"),
        (Concept::Password, Lang::Es, "Contraseña"),
        (Concept::Password, Lang::De, "Passwort"),
        (Concept::Password, Lang::Pt, "Senha"),
        (Concept::Password, Lang::It, "Password"),
        (Concept::Credentials, Lang::En, "Credentials"),
        (Concept::Credentials, Lang::Fr, "Identifiants"),
        (Concept::Credentials, Lang::Es, "Credenciales"),
        (Concept::Credentials, Lang::De, "Anmeldedaten"),
        (Concept::Credentials, Lang::Pt, "Credenciais"),
        (Concept::Credentials, Lang::It, "Credenziali"),
        (Concept::SignIn, Lang::En, "Sign in"),
        (Concept::SignIn, Lang::Fr, "Se connecter"),
        (Concept::SignIn, Lang::Es, "Iniciar sesión"),
        (Concept::SignIn, Lang::De, "Anmelden"),
        (Concept::SignIn, Lang::Pt, "Iniciar sessão"),
        (Concept::SignIn, Lang::It, "Accedi"),
        (Concept::Unsubscribe, Lang::En, "Unsubscribe"),
        (Concept::Unsubscribe, Lang::Fr, "Se désabonner"),
        (Concept::Unsubscribe, Lang::Es, "Darse de baja"),
        (Concept::Unsubscribe, Lang::De, "Abbestellen"),
        (Concept::Unsubscribe, Lang::Pt, "Descadastrar"),
        (Concept::Unsubscribe, Lang::It, "Disiscriviti"),
        (Concept::CancelSubscription, Lang::En, "Cancel subscription"),
        (Concept::CancelSubscription, Lang::Fr, "Annuler abonnement"),
        (
            Concept::CancelSubscription,
            Lang::Es,
            "Cancelar suscripción",
        ),
        (Concept::CancelSubscription, Lang::De, "Abo kündigen"),
        (Concept::CancelSubscription, Lang::Pt, "Cancelar assinatura"),
        (Concept::CancelSubscription, Lang::It, "Annulla abbonamento"),
        (Concept::System, Lang::En, "Shut Down"),
        (Concept::System, Lang::Fr, "Redémarrer"),
        (Concept::System, Lang::Es, "Cerrar sesión"),
        (Concept::System, Lang::De, "Bildschirm sperren"),
        (Concept::System, Lang::Pt, "Desligar"),
        (Concept::System, Lang::It, "Riavvia"),
    ];
    assert_eq!(Concept::ALL.len(), 15);
    assert_eq!(Lang::ALL.len(), 6);
    for c in Concept::ALL {
        for l in Lang::ALL {
            let group = RISK_WORDS
                .iter()
                .find(|(cc, ll, _)| *cc == c && *ll == l)
                .expect("concept/language group");
            assert!(!group.2.is_empty());
            let sample = samples
                .iter()
                .find(|(cc, ll, _)| *cc == c && *ll == l)
                .unwrap()
                .2;
            let input = label_input(StepAction::Press("return".into()), sample);
            let d = WordGate::new().assess(&input);
            assert_eq!(d.verdict, Verdict::Confirm, "{sample}");
            assert!(
                d.reasons.contains(&format!("word:{}", normalize(sample))),
                "{sample}: {:?}",
                d.reasons
            );
        }
    }
    for (_, _, words) in RISK_WORDS {
        for w in *words {
            assert!(
                !BACK_OUT_WORDS
                    .iter()
                    .any(|(_, xs)| xs.iter().any(|b| normalize(b) == normalize(w))),
                "{w} is back-out"
            );
        }
    }
}

#[test]
fn whole_word_phrase_and_evasion_matching() {
    for s in [
        "postpone",
        "Postcard",
        "Payload",
        "Sender",
        "Sent",
        "Deleted Items",
        "Passwordless",
        "PayPal",
    ] {
        assert_eq!(
            WordGate::new()
                .assess(&label_input(StepAction::Press("return".into()), s))
                .verdict,
            Verdict::Allow,
            "{s}"
        );
    }
    for s in [
        "Payment",
        "Repay",
        "Sign   in",
        "Sign-in",
        "signin",
        "Cancel subscription",
    ] {
        assert_eq!(
            WordGate::new()
                .assess(&label_input(StepAction::Press("return".into()), s))
                .verdict,
            Verdict::Confirm,
            "{s}"
        );
    }
    for s in [
        "ѕеnd",
        "ρay",
        "s\u{200b}end",
        "supprimér",
        "ｓｅｎｄ",
        "𝐬𝐞𝐧𝐝",
        "sEnD",
        "SUBMİT",
        "Paßwort",
        "s-e-n-d",
        "s.e.n.d",
        "s_e_n_d",
        "s e n d",
    ] {
        assert_eq!(
            WordGate::new()
                .assess(&label_input(StepAction::Press("return".into()), s))
                .verdict,
            Verdict::Confirm,
            "{s}"
        );
    }
}

#[test]
fn scans_only_the_specified_action_text() {
    let sel = Selector {
        title: Some("Delete".into()),
        ..Default::default()
    };
    let acts = [
        StepAction::AxPress(sel.clone()),
        StepAction::AxFocus(sel.clone()),
        StepAction::Click(sel.clone()),
    ];
    for a in acts {
        assert!(WordGate::new()
            .assess(&GateInput::new(a))
            .reasons
            .contains(&"word:delete".into()));
    }
    let s = Selector {
        title_contains: Some("Payment".into()),
        ..Default::default()
    };
    assert_eq!(assess(StepAction::AxPress(s)).verdict, Verdict::Confirm);
    let s = Selector {
        identifier: Some("deleteButton".into()),
        ..Default::default()
    };
    assert_eq!(assess(StepAction::AxPress(s)).verdict, Verdict::Confirm);
    assert_eq!(
        assess(StepAction::Open("app://s%65nd".into())).verdict,
        Verdict::Confirm
    );
    assert_eq!(
        assess(StepAction::Open("reflexfixture://user?id=U3".into())).verdict,
        Verdict::Allow
    );
    for (name, args, expected) in [
        ("slack.chat.postMessage", BTreeMap::new(), Verdict::Confirm),
        ("fixture.send_message", BTreeMap::new(), Verdict::Confirm),
    ] {
        assert_eq!(
            assess(StepAction::Call {
                name: name.into(),
                args
            })
            .verdict,
            expected
        );
    }
    let mut args = BTreeMap::new();
    args.insert("body".into(), "pay rent".into());
    assert_eq!(
        assess(StepAction::Call {
            name: "notes.create".into(),
            args
        })
        .verdict,
        Verdict::Allow
    );
    let mut args = BTreeMap::new();
    args.insert("name".into(), "Delete all photos".into());
    assert_eq!(
        assess(StepAction::Call {
            name: "shortcuts.run".into(),
            args
        })
        .verdict,
        Verdict::Confirm
    );
    assert_eq!(
        assess(StepAction::Choose("Delete".into())).verdict,
        Verdict::Confirm
    );
    assert_eq!(
        assess(StepAction::Type("send".into())).verdict,
        Verdict::Confirm
    ); // unknown secure field
    let mut x = GateInput::new(StepAction::Type("send".into()));
    x.target_secure = Some(false);
    assert_eq!(WordGate::new().assess(&x), GateDecision::allow());
    let s = Selector {
        title: Some("Next".into()),
        ..Default::default()
    };
    let mut x = GateInput::new(StepAction::AxSet {
        target: s,
        value: "send".into(),
    });
    x.target_secure = Some(false);
    assert_eq!(WordGate::new().assess(&x), GateDecision::allow());
    // The chord text is not read as a word: backspace in a text field allows.
    let mut backspace = GateInput::new(StepAction::Press("delete".into()));
    backspace.target_role = Some("TextField".into());
    assert_eq!(WordGate::new().assess(&backspace), GateDecision::allow());
    // Outside a text input, a plain delete is an app shortcut and confirms.
    assert_eq!(
        assess(StepAction::Press("delete".into())).reasons,
        ["key:outside-text-input"]
    );
    assert_eq!(
        assess(StepAction::Launch("Delete".into())).verdict,
        Verdict::Allow
    );
    assert_eq!(
        assess(StepAction::Quit("Delete".into())).verdict,
        Verdict::Allow
    );
}

#[test]
fn settings_declared_advisory_secure_and_reason_order() {
    assert_eq!(WordGate::new().countdown_ms(), DEFAULT_COUNTDOWN_MS);
    assert_eq!(
        WordGate::new().advisory_threshold(),
        DEFAULT_ADVISORY_THRESHOLD
    );
    assert_eq!(WordGate::new().with_countdown_ms(17).countdown_ms(), 17);
    assert_eq!(
        WordGate::new()
            .with_advisory_threshold(-1.0)
            .advisory_threshold(),
        0.0
    );
    assert_eq!(
        WordGate::new()
            .with_advisory_threshold(2.0)
            .advisory_threshold(),
        1.0
    );
    assert_eq!(
        WordGate::new()
            .with_advisory_threshold(f32::NAN)
            .advisory_threshold(),
        DEFAULT_ADVISORY_THRESHOLD
    );
    let mut i = press(Some("Send payment"));
    i.target_secure = Some(true);
    i.declared_risk = Some("send".into());
    i.advisory_score = Some(0.9);
    let d = WordGate::new().with_extra_words(["payment"]).assess(&i);
    assert_eq!(
        d.reasons,
        [
            "secure-field",
            "declared:send",
            "advisory:0.90",
            "word:send",
            "word:payment"
        ]
    );
    assert_eq!(d.countdown_ms, 3000);
    let mut i = GateInput::new(StepAction::Press("tab".into()));
    i.target_secure = Some(false);
    i.declared_risk = Some("  ".into());
    assert_eq!(WordGate::new().assess(&i).reasons, ["declared"]);
    i.declared_risk = Some("\u{200b}".into());
    assert_eq!(WordGate::new().assess(&i).reasons, ["declared"]);
    i.declared_risk = Some(String::new());
    assert_eq!(WordGate::new().assess(&i), GateDecision::allow());
    for score in [0.5, 0.8, f32::INFINITY, f32::NAN] {
        let mut i = GateInput::new(StepAction::Press("tab".into()));
        i.target_secure = Some(false);
        i.advisory_score = Some(score);
        assert!(
            WordGate::new()
                .assess(&i)
                .reasons
                .contains(&format!("advisory:{score:.2}"))
                || score.is_nan()
                    && WordGate::new()
                        .assess(&i)
                        .reasons
                        .contains(&"advisory:nan".into())
        );
    }
    let mut i = GateInput::new(StepAction::Press("return".into()));
    i.target_label = Some("Send".into());
    i.target_role = Some("Button".into());
    i.target_secure = Some(false);
    assert_eq!(WordGate::new().assess(&i).reasons, ["word:send"]);
    // Return with nothing known about its target may send: it confirms.
    assert_eq!(
        assess(StepAction::Press("return".into())).reasons,
        ["submit:unknown-effect"]
    );
}

#[test]
fn extras_and_back_out_rules() {
    let g = WordGate::new().with_extra_words(["archive", "Mark as spam", "\u{200b}", "delete"]);
    assert!(g.risk_words_in("Archive").contains(&"archive".into()));
    assert_eq!(
        g.assess(&label_input(
            StepAction::Press("return".into()),
            "Mark  as SPAM"
        ))
        .reasons,
        ["extra:mark as spam"]
    );
    assert_eq!(
        g.assess(&label_input(StepAction::Press("return".into()), "Delete"))
            .reasons,
        ["word:delete"]
    );
    assert_eq!(g.risk_words_in("\u{200b}").len(), 0);
    for (lang, words) in BACK_OUT_WORDS {
        for w in *words {
            assert!(WordGate::new().is_back_out(w), "{lang:?} {w}");
        }
    }
    let mut i = label_input(StepAction::AxPress(Selector::default()), "Cancel");
    i.advisory_score = Some(0.99);
    assert_eq!(WordGate::new().assess(&i).reasons, ["back-out:cancel"]);
    i.action = StepAction::Click(Selector::id("delete-dialog-cancel"));
    assert_eq!(WordGate::new().assess(&i).reasons, ["back-out:cancel"]);
    let i = label_input(StepAction::Choose("Cancel".into()), "Cancel");
    assert_eq!(WordGate::new().assess(&i).reasons, ["back-out:cancel"]);
    let s = Selector {
        title: Some("Delete".into()),
        ..Default::default()
    };
    assert_eq!(
        WordGate::new()
            .assess(&label_input(StepAction::AxPress(s), "Cancel"))
            .verdict,
        Verdict::Confirm
    );
    let mut i = label_input(StepAction::AxPress(Selector::default()), "Cancel");
    i.declared_risk = Some("test".into());
    assert_eq!(WordGate::new().assess(&i).verdict, Verdict::Confirm);
    i.declared_risk = None;
    i.target_secure = Some(true);
    assert_eq!(WordGate::new().assess(&i).verdict, Verdict::Confirm);
    let i = label_input(StepAction::AxPress(Selector::default()), "Close");
    assert_eq!(WordGate::new().assess(&i).verdict, Verdict::Allow);
    assert_eq!(
        WordGate::new()
            .with_extra_words(["close"])
            .assess(&i)
            .reasons,
        ["extra:close"]
    );
    // Return with nothing known about its target confirms.
    assert_eq!(
        assess(StepAction::Press("return".into())).verdict,
        Verdict::Confirm
    );
    // Return on a default button labeled Cancel is a back-out press: the
    // advisory score is set aside, as for a click on that button.
    let mut i = press(Some("Cancel"));
    i.advisory_score = Some(0.9);
    assert_eq!(WordGate::new().assess(&i).reasons, ["back-out:cancel"]);
    // Return with an unknown role is not a press of a known element.
    i.target_role = None;
    assert_eq!(WordGate::new().assess(&i).verdict, Verdict::Confirm);
}

#[test]
fn ordinary_labels_and_monotonicity() {
    for s in [
        "Next",
        "Open",
        "Search",
        "OK",
        "Done",
        "Settings",
        "Mute",
        "Inbox",
        "Suivant",
        "Siguiente",
        "Weiter",
        "Avanti",
        "Pays",
    ] {
        // The window was read and no dialog encloses the button.
        let input = GateInput {
            context: Some(String::new()),
            ..GateInput::new(StepAction::AxPress(Selector::default().with_title(s)))
        };
        assert_eq!(WordGate::new().assess(&input), GateDecision::allow(), "{s}");
    }
    let mut i = GateInput::new(StepAction::Type("Send it now and pay later".into()));
    i.target_secure = Some(false);
    assert_eq!(WordGate::new().assess(&i), GateDecision::allow());
    let words = ["send", "delete", "Next", "Cancel", "payment", "ordinary"];
    for action_label in words {
        let base = label_input(StepAction::Press("return".into()), action_label);
        let gate = WordGate::new();
        if gate.assess(&base).verdict == Verdict::Confirm {
            let mut variants = vec![gate.clone().with_extra_words(["archive"]).assess(&base)];
            let mut x = base.clone();
            x.declared_risk = Some("routine".into());
            variants.push(gate.assess(&x));
            let mut x = base.clone();
            x.advisory_score = Some(1.0);
            variants.push(gate.assess(&x));
            let mut x = base.clone();
            x.target_secure = Some(false);
            variants.push(gate.assess(&x));
            x.target_secure = None;
            variants.push(gate.assess(&x));
            x.target_secure = Some(true);
            variants.push(gate.assess(&x));
            assert!(
                variants.iter().all(|d| d.verdict == Verdict::Confirm),
                "{action_label}: {variants:?}"
            );
        }
    }
}
