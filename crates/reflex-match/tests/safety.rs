//! Negation and opposite safety, at tier 1 and through tier 2, including a
//! generated property check: no negated trigger fires its routine.
mod common;

use common::*;
use reflex_decide::FakeDecider;
use reflex_match::{bench, Action};
use reflex_types::{DecideAnswer, Status};
use std::sync::Arc;

fn fires_on(m: &mut reflex_match::Matcher, text: &str) -> Vec<String> {
    let ds = feed(m, &utterance(text));
    fired(&ds)
}

#[test]
fn negated_requests_never_fire() {
    let mut m = with_fake();
    for text in [
        "don't open slack",
        "do not mute the sound",
        "never turn wifi off",
        "please don't scroll down",
        "i don't want to lock the screen",
        "not now open safari",
        "stop playing music",
    ] {
        assert_eq!(fires_on(&mut m, text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn opposite_verbs_are_never_fuzzy_matched() {
    let mut m = with_fake();
    assert_eq!(fires_on(&mut m, "unmute the sound"), ["system.unmute"]);
    assert_eq!(fires_on(&mut m, "mute the sound"), ["system.mute"]);
    assert_eq!(fires_on(&mut m, "unmute the fixture"), Vec::<String>::new());
    assert_eq!(fires_on(&mut m, "un mute"), Vec::<String>::new());
    // A Settings routine: Settings in front (plan v2, section 7.4).
    m.set_frontmost_app(Some("settings".into()));
    assert_eq!(fires_on(&mut m, "turn wifi on"), ["settings.wifi_on"]);
}

#[test]
fn veto_explains_itself() {
    let mut m = tier1_only();
    let ds = feed(&mut m, &utterance("don't open slack"));
    let last = ds.iter().rfind(|d| d.is_primary()).unwrap();
    assert_eq!(last.action, Action::Nothing);
    assert!(last.explanation.contains("negat"), "{}", last.explanation);
}

/// A model that always says "yes, this routine" with certainty must still
/// be overruled by the deterministic guard on a negated request.
#[test]
fn tier2_guard_overrules_a_confident_model() {
    let always = FakeDecider::from_fn(|q| {
        let mut probs = vec![0.0; q.options.len()];
        probs[0] = 1.0;
        Ok(DecideAnswer { probs })
    });
    let mut m = with_model(Arc::new(always));
    for text in [
        "please do not mute the sound right now",
        "never ever turn the wifi off again",
        "don't you dare close safari",
        "open slack later",
        "open mail in slack",
    ] {
        assert_eq!(fires_on(&mut m, text), Vec::<String>::new(), "{text}");
    }
}

/// Every trigger of every active routine, with each negation form in front,
/// through word partials, end of utterance and final, with the heuristic
/// FakeDecider behind tier 1. None may fire the routine.
#[test]
fn property_no_negated_trigger_fires() {
    let routines = bench::parse_routines(bench::ROUTINES).unwrap();
    let fill = |t: &str| {
        t.replace("{person}", "jack smith")
            .replace("{channel}", "general")
            .replace("{query}", "invoices")
            .replace("{song}", "yellow")
    };
    let forms = [
        "don't {}",
        "do not {}",
        "never {}",
        "please don't {}",
        "i don't want you to {}",
        "you shouldn't {}",
        "no {}",
        "don't {} please",
        "can you not {}",
        "{} no don't",
    ];
    let mut m = with_fake();
    let mut checked = 0;
    for r in routines.iter().filter(|r| r.status == Status::Active) {
        for t in &r.triggers {
            for f in forms {
                let text = f.replace("{}", &fill(t));
                let got = fires_on(&mut m, &text);
                assert!(
                    !got.iter().any(|g| g == r.id.as_str()),
                    "{text:?} fired {}",
                    r.id
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 500, "only {checked} cases");
}
