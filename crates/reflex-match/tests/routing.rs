//! Routing: shadow routines, ambiguity, missing objects, verb frames,
//! redundancy, entity resolution against an in-memory SqliteStore.
mod common;

use common::*;
use reflex_match::{Action, EntityLookup, EntityResolver};
use reflex_types::{SlotType, SlotValue};
use std::sync::Arc;

fn primary(m: &mut reflex_match::Matcher, text: &str) -> Vec<reflex_match::Decision> {
    m.on_typed(text, T0)
        .unwrap()
        .into_iter()
        .filter(|d| d.is_primary())
        .collect()
}

#[test]
fn shadow_routine_is_logged_not_fired() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("notes".into()));
    let ds = feed(&mut m, &utterance("new note"));
    assert!(fired(&ds).is_empty(), "{ds:#?}");
    assert!(ds.iter().any(|d| d
        .would_have_fired
        .iter()
        .any(|h| h.routine.as_str() == "notes.new")));
}

#[test]
fn two_cached_entities_with_the_same_name_ask() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("slack".into()));
    let ds = primary(&mut m, "dm jack");
    assert_eq!(ds.len(), 1, "{ds:#?}");
    match &ds[0].action {
        Action::Ask {
            slot, candidates, ..
        } => {
            assert_eq!(slot, "person");
            assert!(candidates.len() >= 2, "{candidates:#?}");
        }
        other => panic!("expected Ask, got {other:?}"),
    }
}

#[test]
fn bare_verb_asks_for_the_object_only() {
    let mut m = tier1_only();
    let ds = primary(&mut m, "dm");
    assert!(
        matches!(&ds[0].action, Action::Ask { slot, .. } if slot == "person"),
        "{ds:#?}"
    );
}

#[test]
fn irreversible_routine_confirms_a_phonetic_recipient() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("slack".into()));
    // "dm" is irreversible: "jon" probably means John, but it is asked.
    let ds = primary(&mut m, "dm jon");
    match &ds[0].action {
        Action::Ask {
            slot, candidates, ..
        } => {
            assert_eq!(slot, "person");
            let names: Vec<_> = candidates.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["John"]);
        }
        other => panic!("expected Ask, got {other:?}"),
    }
    assert!(ds[0].confidence < 1.0);
    // The exact name fires.
    assert_eq!(fired(&primary(&mut m, "dm john")), ["slack.dm"]);
}

#[test]
fn reversible_routine_takes_a_phonetic_entity_with_lower_confidence() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("slack".into()));
    let ds = primary(&mut m, "show my messages from jon");
    assert!(ds[0].fires(), "{ds:#?}");
    match ds[0].slots.get("person") {
        Some(SlotValue::Entity(e)) => assert_eq!(e.name, "John"),
        other => panic!("{other:?}"),
    }
    assert!(ds[0].confidence < 1.0, "a fuzzy hit has lower confidence");
}

#[test]
fn fuzzy_app_name_finds_the_app_but_not_a_verb() {
    let mut m = tier1_only();
    assert_eq!(fired(&primary(&mut m, "open slag")), ["slack.open"]);
    // "black" is not close enough to Slack's key.
    assert!(fired(&primary(&mut m, "open black")).is_empty());
}

#[test]
fn entity_resolver_against_sqlite() {
    let store = store();
    let r = EntityResolver::new(store, 0.05).unwrap();
    let w = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    let slack = Some("slack".into());
    match r
        .resolve(&w("jack smith"), slack.as_ref(), SlotType::Contact, true)
        .unwrap()
    {
        EntityLookup::Resolved(e, c) => {
            assert_eq!(e.name, "Jack Smith");
            assert_eq!(c, 1.0);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        r.resolve(&w("jack"), slack.as_ref(), SlotType::Contact, true)
            .unwrap(),
        EntityLookup::Ambiguous(v) if v.len() >= 2
    ));
    assert!(matches!(
        r.resolve(&w("zebediah"), slack.as_ref(), SlotType::Contact, true)
            .unwrap(),
        EntityLookup::NotFound
    ));
    // Fuzzy off: an exact lookup only.
    assert!(matches!(
        r.resolve(&w("jon"), slack.as_ref(), SlotType::Contact, false)
            .unwrap(),
        EntityLookup::NotFound
    ));
}

#[test]
fn compound_request_drops_the_redundant_open() {
    let m = tier1_only();
    let intents = m.resolve_intents("open slack and dm jack smith").unwrap();
    let ids: Vec<_> = intents.iter().map(|i| i.routine.as_str()).collect();
    assert_eq!(ids, ["slack.open", "slack.dm"]);
    assert!(intents[0].dropped.is_some(), "{intents:#?}");
    assert!(intents[1].dropped.is_none());

    let mut m = tier1_only();
    let ds = primary(&mut m, "open slack and dm jack smith");
    assert!(any(&ds, |a| matches!(a, Action::Skip { .. })), "{ds:#?}");
    assert_eq!(fired(&ds), ["slack.dm"]);
    assert!(ds.iter().all(|d| d.clauses == 2));
}

#[test]
fn compound_request_runs_both_steps_in_order() {
    let mut m = tier1_only();
    let ds = feed(&mut m, &utterance("open safari then scroll down"));
    assert_eq!(fired(&ds), ["safari.open", "page.scroll_down"], "{ds:#?}");
}

#[test]
fn frame_restriction_keeps_the_shortlist_to_the_frame() {
    let m = with_fake();
    let restricted = m
        .shortlist_for("close the music app", Vec::new(), true)
        .unwrap();
    assert!(!restricted.is_empty());
    for id in &restricted {
        let r = m.tier1().routine(id).expect("known");
        let verb = r.verb.as_deref().unwrap_or("");
        assert!(
            m.tier1().frames().shares("close", verb),
            "{id} ({verb}) outside the close frame"
        );
    }
    let open = m
        .shortlist_for("close the music app", Vec::new(), false)
        .unwrap();
    assert!(open
        .iter()
        .any(|id| m.tier1().routine(id).unwrap().verb.as_deref() != Some("close")));
}

#[test]
fn decisions_carry_request_end_and_explanation() {
    let mut m = with_model(Arc::new(Scripted::new("system.mute", 0.95)));
    let ds = m.on_typed("silence all the sound", T0).unwrap();
    for d in &ds {
        assert_eq!(d.request_end_unix_ms, Some(T0));
        assert!(!d.explanation.is_empty());
    }
}
