//! Tier 2 in the app: the local decision model (a scripted fake here)
//! picks a routine tier 1 did not match. A pick that is risky or not
//! active asks "I think you mean: <sentence>. Run it?" first, whatever the
//! gate thinks of each step; a reversible active pick runs; a No runs
//! nothing. The decision's time is the run's inference clock. Against the
//! headless fixture world: no model file, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::setup::fixture_parts;
use reflex_app::tier2::{LoadDecider, Tier2Parts};
use reflex_app::{Input, Session, UiEvent};
use reflex_decide::FakeDecider;
use reflex_types::{
    Confirmer, DecideAnswer, DecideKind, DecisionModel, ExecMode, GateDecision, Tier,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Says yes or no, and keeps every question.
struct Answer {
    yes: AtomicBool,
    asked: Mutex<Vec<String>>,
}

impl Confirmer for Answer {
    fn confirm(&self, question: &str, _: &GateDecision) -> bool {
        self.asked.lock().unwrap().push(question.to_owned());
        self.yes.load(Ordering::SeqCst)
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    answer: Arc<Answer>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    loads: Arc<AtomicUsize>,
}

/// A fake model that picks `pick` (a routine id) among the options of an
/// intent question; slot and confirm questions get even odds.
fn picking(pick: &'static str) -> Arc<dyn DecisionModel> {
    Arc::new(FakeDecider::from_fn(move |q| {
        let n = q.options.len();
        let probs = match q.kind {
            DecideKind::Intent => {
                let mut p = vec![0.0; n];
                match q.options.iter().position(|o| o.contains(pick)) {
                    Some(i) => {
                        p[i] = 0.99;
                        p[n - 1] = 0.01;
                    }
                    None => p[n - 1] = 1.0,
                }
                p
            }
            _ => vec![1.0 / n as f32; n],
        };
        Ok(DecideAnswer { probs })
    }))
}

fn harness(pick: &'static str, enabled: bool, yes: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let answer = Arc::new(Answer {
        yes: AtomicBool::new(yes),
        asked: Mutex::new(Vec::new()),
    });
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        answer.clone(),
        recorder.clone(),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    let loads = Arc::new(AtomicUsize::new(0));
    let model = picking(pick);
    let l = loads.clone();
    let load: LoadDecider = Arc::new(move || {
        l.fetch_add(1, Ordering::SeqCst);
        Ok(model.clone())
    });
    parts.tier2 = Tier2Parts {
        enabled,
        load: Some(load),
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let session =
        Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        answer,
        events,
        loads,
    }
}

impl H {
    fn typed(&mut self, text: &str) -> reflex_types::RequestRecord {
        self.session.handle(Input::Typed(text.into()));
        self.recorder.requests().last().cloned().expect("a record")
    }
    fn asked(&self) -> Vec<String> {
        self.answer.asked.lock().unwrap().clone()
    }
}

/// Tier 1 matches neither of these.
const HUSH: &str = "hush fixture";
const WIPE: &str = "reset fixture";

#[test]
fn a_reversible_active_pick_runs_without_a_question() {
    let mut h = harness("fixture.mute", true, true);
    let r = h.typed(HUSH);
    assert_eq!(r.tier, Tier::Decide, "{:?}", h.events.lock().unwrap());
    assert_eq!(r.routine.as_ref().map(|x| x.as_str()), Some("fixture.mute"));
    assert!(r.ok, "{r:?}");
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert!(!h.world.action_log().is_empty(), "it ran");
}

#[test]
fn a_risky_pick_asks_first() {
    let mut h = harness("fixture.reset", true, true);
    let r = h.typed(WIPE);
    assert_eq!(r.tier, Tier::Decide, "{:?}", h.events.lock().unwrap());
    let asked = h.asked();
    assert!(
        asked
            .first()
            .is_some_and(|q| q.starts_with("I think you mean: ") && q.ends_with(". Run it?")),
        "{asked:?}"
    );
}

#[test]
fn a_no_to_a_risky_pick_runs_nothing() {
    let mut h = harness("fixture.reset", true, false);
    let r = h.typed(WIPE);
    assert!(!r.ok);
    assert_eq!(
        r.outcome.as_deref(),
        Some(reflex_app::outcome::NOT_CONFIRMED)
    );
    assert_eq!(h.asked().len(), 1, "{:?}", h.asked());
    assert!(h.world.action_log().is_empty(), "nothing sent");
}

#[test]
fn a_decided_run_carries_the_inference_clock() {
    let mut h = harness("fixture.mute", true, true);
    h.typed(HUSH);
    let runs = h.recorder.records();
    assert!(
        runs.iter().any(|a| a.clocks.inference_us.is_some()),
        "{runs:?}"
    );
}

#[test]
fn off_by_default_nothing_loads_and_switching_on_loads_once() {
    let mut h = harness("fixture.mute", false, true);
    assert_eq!(h.loads.load(Ordering::SeqCst), 0);
    let r = h.typed(HUSH);
    assert_ne!(r.tier, Tier::Decide);
    assert!(h.world.action_log().is_empty());
    h.session
        .handle(Input::Setting(reflex_app::settings::SessionSetting::Tier2(
            true,
        )));
    assert_eq!(h.loads.load(Ordering::SeqCst), 1);
    assert_eq!(h.typed(HUSH).tier, Tier::Decide);
    // Off and on again: the model is kept, not loaded again.
    for on in [false, true] {
        h.session
            .handle(Input::Setting(reflex_app::settings::SessionSetting::Tier2(
                on,
            )));
    }
    assert_eq!(h.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn a_model_that_fails_to_load_is_said_and_the_session_runs_without() {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::DryRun,
        Arc::new(Answer {
            yes: AtomicBool::new(true),
            asked: Mutex::new(Vec::new()),
        }),
        recorder.clone(),
    )
    .unwrap();
    parts.tier2 = Tier2Parts {
        enabled: true,
        load: Some(Arc::new(|| Err("tier 2 not loaded: no model".into()))),
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let mut s = Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    assert!(events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Notice(n) if n == "tier 2 not loaded: no model")));
    s.handle(Input::Typed("mute fixture".into()));
    let r = recorder.requests().last().cloned().unwrap();
    assert_eq!(r.routine.as_ref().map(|x| x.as_str()), Some("fixture.mute"));
    assert_eq!(r.tier, Tier::Reflex);
}
