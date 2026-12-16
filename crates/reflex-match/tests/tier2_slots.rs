//! Tier 2 on paraphrases: entity slots carry their name score, different
//! names in one request are ambiguous, an irreversible routine confirms an
//! approximate recipient, and the residue rule escalates requests the
//! routine does not cover.
mod common;

use common::*;
use reflex_match::{Action, Decision};
use reflex_types::{SlotValue, Tier};
use std::sync::Arc;

fn decide(routine: &'static str, p: f32, text: &str) -> Decision {
    let mut m = with_model(Arc::new(Scripted::new(routine, p)));
    // Every routine here is Slack's: Slack in front (plan v2, section
    // 7.4: another app's routine is no candidate for tier 2 either).
    m.set_frontmost_app(Some("slack".into()));
    let ds: Vec<_> = m
        .on_typed(text, T0)
        .unwrap()
        .into_iter()
        .filter(|d| d.is_primary())
        .collect();
    assert_eq!(ds.len(), 1, "{ds:#?}");
    ds.into_iter().next().unwrap()
}

fn asked(d: &Decision) -> Vec<String> {
    match &d.action {
        Action::Ask { candidates, .. } => candidates.iter().map(|e| e.name.clone()).collect(),
        other => panic!("expected Ask, got {other:?}: {}", d.explanation),
    }
}

#[test]
fn exact_recipient_fires_with_the_model_probability() {
    let d = decide("slack.dm", 0.95, "send john a message");
    assert!(d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
    assert!((d.confidence - 0.95).abs() < 1e-6);
}

#[test]
fn irreversible_routine_asks_about_a_phonetic_recipient_whatever_the_scores() {
    let d = decide("slack.dm", 0.99, "send jon a message");
    assert!(!d.fires());
    assert_eq!(d.tier, Tier::Decide);
    assert_eq!(asked(&d), ["John"]);
    assert!(d.explanation.contains("approximately"), "{}", d.explanation);
}

#[test]
fn entity_score_combines_with_the_model_probability_by_minimum() {
    // Reversible routine, close name: fires, confidence is the lower score.
    let d = decide("slack.read", 0.97, "show me messages from jon");
    assert!(d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
    match d.slots.get("person") {
        Some(SlotValue::Entity(e)) => assert_eq!(e.name, "John"),
        other => panic!("{other:?}"),
    }
    assert!(
        d.confidence < 0.97 && d.confidence >= 0.85,
        "{}",
        d.confidence
    );
}

#[test]
fn name_score_below_accept_asks_with_the_candidate() {
    let d = decide("slack.read", 0.97, "show me messages from marya garsya");
    assert!(!d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
    assert_eq!(asked(&d), ["Maria Garcia"]);
}

#[test]
fn two_names_for_one_slot_are_ambiguous_not_the_first() {
    let d = decide("slack.dm", 0.95, "send jack smith and wei a message");
    assert_eq!(d.tier, Tier::Decide);
    let mut names = asked(&d);
    names.sort();
    assert_eq!(names, ["Jack Smith", "Wei"]);
}

#[test]
fn residue_escalates_what_the_routine_does_not_cover() {
    for (text, left) in [
        ("mute all the sound for an hour", "hour"),
        ("lock the screen in five minutes", "5 minutes"),
        ("close slack forever", "forever"),
    ] {
        let routine = match text {
            t if t.starts_with("mute") => "system.mute",
            t if t.starts_with("lock") => "system.lock",
            _ => "slack.close",
        };
        let d = decide(routine, 0.97, text);
        assert!(!d.fires(), "{text}: {d:#?}");
        assert_eq!(d.tier, Tier::Plan, "{text}");
        assert!(
            d.explanation.contains(&format!("{left:?}")),
            "{text}: {}",
            d.explanation
        );
    }
}

#[test]
fn a_swapped_word_is_not_residue() {
    let d = decide("system.mute", 0.97, "silence the sound");
    assert!(d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
}

#[test]
fn residue_rule_can_be_switched_off() {
    let mut m = with_model(Arc::new(Scripted::new("system.mute", 0.97)));
    let mut config = m.config().clone();
    config.residue_rule = false;
    let mut m2 = reflex_match::Matcher::build(
        store_routines(),
        Some(store()),
        Some(&reflex_match::bench::installed_apps()),
        reflex_match::Frames::default(),
        config,
    )
    .unwrap()
    .with_decider(
        Arc::new(Scripted::new("system.mute", 0.97)),
        Arc::new(reflex_decide::HashEmbedder::default()),
    )
    .unwrap();
    let text = "mute all the sound for an hour";
    assert!(!fired(&m.on_typed(text, T0).unwrap()).contains(&"system.mute".to_string()));
    assert_eq!(fired(&m2.on_typed(text, T0).unwrap()), ["system.mute"]);
}

fn store_routines() -> Vec<reflex_types::Routine> {
    use reflex_types::Store;
    store().all_routines(None).unwrap()
}
