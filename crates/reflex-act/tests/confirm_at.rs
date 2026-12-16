//! A confirmation for a routine step names that step: its route as
//! written, its index in the route, and its action before slots are
//! filled (`ConfirmAt`). A plan step is not from a routine and is asked
//! with plain `confirm`. On the in-memory fixture world.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{Executor, ManualKillSwitch, RunContext};
use reflex_ax::EventChecker;
use reflex_types::*;
use std::sync::{Arc, Mutex};

/// A gate that asks for every action.
struct AlwaysConfirm;

impl SafetyGate for AlwaysConfirm {
    fn assess(&self, _: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["test: always".into()],
            countdown_ms: 3000,
        }
    }
}

/// Records how it was asked; always says no, so a run stops at the first
/// question.
#[derive(Default)]
struct Recording {
    at: Mutex<Vec<ConfirmAt>>,
    plain: Mutex<Vec<String>>,
}

impl Confirmer for Recording {
    fn confirm(&self, description: &str, _: &GateDecision) -> bool {
        self.plain.lock().unwrap().push(description.to_owned());
        false
    }
    fn confirm_at(&self, _: &str, _: &GateDecision, at: &ConfirmAt) -> bool {
        self.at.lock().unwrap().push(at.clone());
        false
    }
}

fn exec(world: &Arc<FixtureWorld>, rec: &Arc<Recording>) -> Executor {
    let source: Arc<dyn AxSource> = world.clone();
    Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(AlwaysConfirm),
        rec.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build()
}

fn routine(routes: Vec<Vec<Step>>) -> Routine {
    Routine {
        id: "fixture.send".into(),
        triggers: vec!["send it".into()],
        negatives: vec![],
        opposites: vec![],
        slots: [("text".to_owned(), SlotSpec::new(SlotType::String))]
            .into_iter()
            .collect(),
        goal: None,
        verb: None,
        reversible: true,
        routes: routes
            .into_iter()
            .map(|steps| Route::Ui { steps })
            .collect(),
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

/// Runs route `route` only; returns where the first confirmation was asked.
fn asked_at(r: &Routine, route: usize, slots: &SlotValues) -> ConfirmAt {
    let world = Arc::new(FixtureWorld::new());
    let rec = Arc::new(Recording::default());
    let ctx = RunContext::new("a1", "send it", Tier::Reflex)
        .with_app("fixture")
        .with_route_order(vec![route]);
    exec(&world, &rec).run_routine(r, slots, &ctx, &CancelToken::new());
    assert!(
        rec.plain.lock().unwrap().is_empty(),
        "a routine step uses confirm_at"
    );
    let at = rec.at.lock().unwrap();
    assert_eq!(at.len(), 1, "{at:?}");
    at[0].clone()
}

fn press(key: &str) -> Step {
    Step::new(StepAction::Press(key.into()))
}

/// Runs route `route`, its step 0 (pressing mute) confirmed beforehand by
/// the caller, so the first question is about step 1.
fn asked_after_mute(r: &Routine, route: usize) -> ConfirmAt {
    let world = Arc::new(FixtureWorld::new());
    let rec = Arc::new(Recording::default());
    let ctx = RunContext::new("a2", "send it", Tier::Reflex)
        .with_app("fixture")
        .with_route_order(vec![route])
        .with_confirmed(reflex_act::PriorConfirmation {
            step: 0,
            target: Selector::id("mute"),
            description: "Press mute".into(),
        });
    exec(&world, &rec).run_routine(r, &SlotValues::new(), &ctx, &CancelToken::new());
    let at = rec.at.lock().unwrap();
    assert_eq!(at.len(), 1, "{at:?}");
    at[0].clone()
}

#[test]
fn a_return_at_another_route_or_step_is_another_confirmation() {
    // The same Return: step 0 of route 0, step 1 of route 1.
    let r = routine(vec![
        vec![press("return")],
        vec![
            Step::new(StepAction::AxPress(Selector::id("mute"))),
            press("return"),
        ],
    ]);
    let a = asked_at(&r, 0, &SlotValues::new());
    let b = asked_after_mute(&r, 1);
    let ret = format!("{:?}", StepAction::Press("return".into()));
    assert_eq!(
        a,
        ConfirmAt {
            route: 0,
            step: 0,
            action: ret.clone(),
        }
    );
    assert_eq!(
        b,
        ConfirmAt {
            route: 1,
            step: 1,
            action: ret,
        }
    );
    assert_ne!(a, b);
}

#[test]
fn the_route_is_its_index_as_written_not_its_place_in_the_try_order() {
    let r = routine(vec![vec![press("tab")], vec![press("return")]]);
    // Route 1 tried first: still route 1.
    let at = asked_at(&r, 1, &SlotValues::new());
    assert_eq!(at.route, 1);
    assert_eq!(at.action, r#"Press("return")"#);
}

#[test]
fn no_slot_value_appears_in_the_action() {
    let r = routine(vec![vec![Step::new(StepAction::Type("{text}".into()))]]);
    let mut slots = SlotValues::new();
    slots.insert("text".into(), SlotValue::Text("PRIVATE-VALUE-42".into()));
    let at = asked_at(&r, 0, &slots);
    assert_eq!(at.action, r#"Type("{text}")"#);
    assert!(!at.action.contains("PRIVATE-VALUE-42"));
}

#[test]
fn a_plan_step_is_asked_with_plain_confirm() {
    let world = Arc::new(FixtureWorld::new());
    let rec = Arc::new(Recording::default());
    let ctx = RunContext::new("a3", "send it", Tier::Reflex).with_app("fixture");
    exec(&world, &rec).run_step(
        &press("return"),
        &SlotValues::new(),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert!(rec.at.lock().unwrap().is_empty());
    assert_eq!(rec.plain.lock().unwrap().len(), 1);
}
