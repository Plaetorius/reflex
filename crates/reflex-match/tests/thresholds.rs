//! Tier 2 thresholds and the parallel tier 3 race, with scripted models,
//! a fake escalator and a fixed clock.
mod common;

use common::*;
use reflex_match::{Action, Decision, FixedClock, Matcher};
use reflex_types::Tier;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Tier 1 does not match this; the shortlist holds system.mute.
const TEXT: &str = "silence all the sound";
const CLOCK: u64 = T0 + 777;

fn matcher(model: Arc<Scripted>, esc: Option<Arc<FakeEscalator>>) -> Matcher {
    let mut m = with_model(model).with_clock(Arc::new(FixedClock(CLOCK)));
    if let Some(e) = esc {
        m = m.with_escalator(e);
    }
    m
}

fn decide(m: &mut Matcher) -> Decision {
    let ds: Vec<_> = m
        .on_typed(TEXT, T0)
        .unwrap()
        .into_iter()
        .filter(|d| d.is_primary())
        .collect();
    assert_eq!(ds.len(), 1, "{ds:#?}");
    ds.into_iter().next().unwrap()
}

#[test]
fn at_or_above_accept_fires_through_tier2() {
    let mut m = matcher(Arc::new(Scripted::new("system.mute", 0.9)), None);
    let d = decide(&mut m);
    assert!(d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "system.mute");
    assert_eq!(
        d.decided_at_unix_ms, CLOCK,
        "time after a model call comes from the clock"
    );
    assert_eq!(d.request_end_unix_ms, Some(T0));
    assert!(d.race.is_none());
}

#[test]
fn below_escalate_goes_to_tier3() {
    let mut m = matcher(Arc::new(Scripted::new("system.mute", 0.3)), None);
    let d = decide(&mut m);
    assert_eq!(d.action, Action::Escalate, "{d:#?}");
    assert_eq!(d.tier, Tier::Plan);

    let esc = Arc::new(FakeEscalator::new(Some(Duration::ZERO)));
    let mut m = matcher(
        Arc::new(Scripted::new("system.mute", 0.3)),
        Some(esc.clone()),
    );
    let d = decide(&mut m);
    assert!(matches!(d.action, Action::Planned(_)), "{d:#?}");
    let calls = esc.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].text, TEXT);
}

#[test]
fn shaky_tier2_wins_the_race_and_tier3_is_cancelled() {
    let model = Arc::new(Scripted::new("system.mute", 0.7));
    let esc = Arc::new(FakeEscalator::new(None)); // never answers by itself
    let mut m = matcher(model.clone(), Some(esc.clone()));
    let d = decide(&mut m);
    assert!(d.fires(), "{d:#?}");
    let race = d.race.expect("a race ran");
    assert_eq!(race.winner, Some(Tier::Decide));
    assert!(race.tier3_cancelled);
    assert!(!race.tier2_cancelled);
    assert!(
        esc.cancelled.load(Ordering::SeqCst),
        "the escalator saw its cancel token and returned"
    );
}

#[test]
fn shaky_tier2_loses_to_a_faster_tier3_and_is_cancelled() {
    let mut s = Scripted::new("system.mute", 0.7);
    s.confirm_delay = Duration::from_secs(5);
    let model = Arc::new(s);
    let esc = Arc::new(FakeEscalator::new(Some(Duration::from_millis(5))));
    let mut m = matcher(model.clone(), Some(esc.clone()));
    let started = std::time::Instant::now();
    let d = decide(&mut m);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the loser was cancelled, not waited for"
    );
    assert!(matches!(d.action, Action::Planned(_)), "{d:#?}");
    let race = d.race.expect("a race ran");
    assert_eq!(race.winner, Some(Tier::Plan));
    assert!(race.tier2_cancelled);
    assert!(model.confirm_cancelled.load(Ordering::SeqCst));
}

#[test]
fn shaky_tier2_with_a_no_from_confirm_and_no_escalator_escalates() {
    let mut s = Scripted::new("system.mute", 0.7);
    s.yes = 0.2;
    let mut m = matcher(Arc::new(s), None);
    let d = decide(&mut m);
    assert!(!d.fires(), "{d:#?}");
    assert_eq!(d.action, Action::Escalate);
}
