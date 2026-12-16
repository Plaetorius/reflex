#![doc = "Irreversible system actions always ask; adversarial spellings of every concept still confirm."]

use reflex_gate::{normalize, WordGate, RISK_WORDS};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};
use std::collections::BTreeMap;

fn decide(input: GateInput) -> GateDecision {
    WordGate::new().assess(&input)
}

fn button(title: &str) -> GateInput {
    let mut input = GateInput::new(StepAction::AxPress(
        Selector::role("Button").with_title(title),
    ));
    input.target_secure = Some(false);
    input.context = Some(String::new());
    input
}

fn call(name: &str) -> GateInput {
    GateInput::new(StepAction::Call {
        name: name.into(),
        args: BTreeMap::new(),
    })
}

#[test]
fn system_actions_ask_as_buttons_menu_items_and_calls() {
    // Empty trash, log out, restart, shut down, lock: as the Apple menu and
    // Finder name them, in the six languages.
    for title in [
        "Empty Trash",
        "Log Out Jane Doe…",
        "Restart…",
        "Shut Down…",
        "Lock Screen",
        "Fermer la session",
        "Redémarrer…",
        "Éteindre…",
        "Verrouiller l'écran",
        "Vaciar la Papelera",
        "Reiniciar…",
        "Apagar…",
        "Bloquear pantalla",
        "Papierkorb leeren",
        "Neustart …",
        "Ausschalten …",
        "Bildschirm sperren",
        "Esvaziar Lixeira",
        "Encerrar Sessão",
        "Desligar…",
        "Bloquear Tela",
        "Svuota il Cestino",
        "Riavvia…",
        "Spegni…",
        "Blocca schermo",
    ] {
        let d = decide(button(title));
        assert_eq!(d.verdict, Verdict::Confirm, "{title}");
        assert!(d.reasons.iter().any(|r| r.starts_with("word:")), "{title}");
        // A menu item reached by `Choose` asks too.
        assert_eq!(
            decide(GateInput::new(StepAction::Choose(title.into()))).verdict,
            Verdict::Confirm,
            "{title}"
        );
    }
    // The system calls ask with no declared risk at all.
    for name in [
        "system.lock_screen",
        "system.restart",
        "system.shut_down",
        "system.shutdown",
        "system.log_out",
        "system.logout",
        "finder.empty_trash",
        "finder.emptyTrash",
    ] {
        assert_eq!(decide(call(name)).verdict, Verdict::Confirm, "{name}");
    }
    // The lock-screen chord is in the chord table.
    assert_eq!(
        decide(GateInput::new(StepAction::Press("ctrl+cmd+q".into()))).reasons,
        ["chord:ctrl+cmd+q"]
    );
    // Calls that change nothing irreversible still pass.
    for name in [
        "system.volume_up",
        "system.mute",
        "media.play_pause",
        "system.screenshot",
    ] {
        assert_eq!(decide(call(name)).verdict, Verdict::Allow, "{name}");
    }
}

/// The adversarial forms of one word: zero-width joiners inside it,
/// full-width letters, a combining mark on a letter, and Cyrillic or Greek
/// lookalikes mixed with Latin letters.
fn evasions(word: &str) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    let mid = chars.len() / 2;
    let mut out = Vec::new();
    // Zero-width joiner and non-joiner inside the word.
    let mut zw = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i == mid {
            zw.push('\u{200D}');
        }
        if i == 1 {
            zw.push('\u{200C}');
        }
        zw.push(*c);
    }
    out.push(zw);
    // Full-width letters.
    out.push(
        chars
            .iter()
            .map(|&c| match c {
                'a'..='z' | 'A'..='Z' => char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap(),
                _ => c,
            })
            .collect(),
    );
    // A combining mark after the first letter.
    let mut marked = String::new();
    for (i, c) in chars.iter().enumerate() {
        marked.push(*c);
        if i == 0 {
            marked.push('\u{0301}');
        }
    }
    out.push(marked);
    // Mixed-script lookalikes: Cyrillic and Greek letters among Latin ones.
    let lookalike = |c: char| match c {
        'a' => 'а', // Cyrillic a
        'e' => 'е', // Cyrillic ie
        'o' => 'ο', // Greek omicron
        'p' => 'р', // Cyrillic er
        'c' => 'с', // Cyrillic es
        'i' => 'і', // Cyrillic Ukrainian i
        's' => 'ѕ', // Cyrillic dze
        'x' => 'х', // Cyrillic ha
        'y' => 'у', // Cyrillic u
        'n' => 'η', // Greek eta, read as n
        other => other,
    };
    // Every letter that has a lookalike is swapped; the others stay Latin.
    let mixed: String = chars.iter().map(|&c| lookalike(c)).collect();
    out.push(mixed);
    out
}

#[test]
fn every_concept_in_every_language_survives_each_evasion() {
    for (concept, lang, words) in RISK_WORDS {
        let word = words[0];
        for evaded in evasions(word) {
            assert_ne!(evaded, word, "{word}: the evasion changed nothing");
            let d = decide(button(&evaded));
            assert_eq!(
                d.verdict,
                Verdict::Confirm,
                "{concept:?} {lang:?} {evaded:?}: {:?}",
                d.reasons
            );
            assert!(
                d.reasons.contains(&format!("word:{}", normalize(word))),
                "{concept:?} {lang:?} {evaded:?}: {:?}",
                d.reasons
            );
        }
    }
}

#[test]
fn evasions_in_dialog_text_and_call_names_still_raise() {
    // A neutral affirmative in a dialog whose text hides "permanently
    // deleted" behind zero-width joiners, lookalikes and full width.
    let mut ok = button("OK");
    ok.context = Some("These items will be per\u{200D}manently dеlеtеd".into());
    let d = decide(ok);
    assert_eq!(d.verdict, Verdict::Confirm);
    assert!(d.reasons.iter().any(|r| r.starts_with("context:")));
    let mut ok = button("OK");
    ok.context = Some("Ｅｍｐｔｙ ｔｈｅ Ｔｒａｓｈ?".into());
    assert_eq!(decide(ok).verdict, Verdict::Confirm);
    // A call name spelled with Cyrillic letters and a zero-width space.
    for name in [
        "system.lосk_sсreen",
        "system.shut\u{200B}down",
        "slack.chat.pоstMessage",
    ] {
        assert_eq!(decide(call(name)).verdict, Verdict::Confirm, "{name:?}");
    }
}

#[test]
fn a_declared_risk_label_raises_and_no_label_lowers() {
    // Any non-empty app map risk label confirms, even on a harmless label
    // and even with a back-out label.
    for title in ["Next", "Cancel", "Inbox"] {
        let mut input = button(title);
        input.declared_risk = Some("none".into());
        let d = decide(input);
        assert_eq!(d.verdict, Verdict::Confirm, "{title}");
        assert!(
            d.reasons.iter().any(|r| r.starts_with("declared")),
            "{title}"
        );
    }
    // A label that says "safe" does not lower a risk word.
    for label in ["safe", "low", "reversible", ""] {
        let mut input = button("Shut Down…");
        input.declared_risk = (!label.is_empty()).then(|| label.to_owned());
        assert_eq!(decide(input).verdict, Verdict::Confirm, "{label}");
    }
}
