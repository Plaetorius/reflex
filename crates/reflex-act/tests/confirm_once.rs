//! A confirmation the caller already obtained (a correction prompt) stands
//! in for the gate's confirmation of that one step's corrected target, and
//! for nothing else. On the in-memory fixture world.

use fixture_app::FixtureWorld;
use reflex_act::{
    AutoConfirmer, Executor, ManualKillSwitch, PriorConfirmation, RunContext, StepOutcome,
    StepStatus,
};
use reflex_ax::EventChecker;
use reflex_types::*;
use std::sync::Arc;

/// A gate that asks for every action, so the tests are about what a prior
/// confirmation covers, not about the gate's rules.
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

fn mute() -> Selector {
    Selector::id("mute")
}

fn prior(step: usize, target: Selector) -> PriorConfirmation {
    PriorConfirmation {
        step,
        target,
        description: "Delete the note \"Groceries\"".into(),
    }
}

/// Presses the mute check box (the gate asks for a confirmation) as step
/// `index`, with a confirmer that always says no. Returns the outcome and
/// how many times the user was asked.
fn run(step: Step, index: usize, confirmed: Option<PriorConfirmation>) -> (StepOutcome, usize) {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let no = Arc::new(AutoConfirmer::no());
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(AlwaysConfirm),
        no.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build();
    let mut ctx =
        RunContext::new("c1", "delete the groceries note", Tier::Reflex).with_app("fixture");
    if let Some(c) = confirmed {
        ctx = ctx.with_confirmed(c);
    }
    let out = exec.run_step(&step, &SlotValues::new(), &ctx, index, &CancelToken::new());
    (out, no.calls())
}

fn press_mute() -> Step {
    Step::new(StepAction::AxPress(mute()))
}

#[test]
fn the_gate_alone_asks_and_a_no_stops_the_step() {
    let (out, asked) = run(press_mute(), 0, None);
    assert_eq!(out.record.gate.as_ref().unwrap().verdict, Verdict::Confirm);
    assert_eq!(asked, 1);
    assert_eq!(out.status, StepStatus::NotConfirmed);
}

#[test]
fn a_prior_confirmation_of_this_target_asks_no_second_time() {
    let (out, asked) = run(press_mute(), 0, Some(prior(0, mute())));
    assert_eq!(out.record.gate.as_ref().unwrap().verdict, Verdict::Confirm);
    assert_eq!(asked, 0, "the user was asked twice");
    assert_ne!(out.status, StepStatus::NotConfirmed, "{:?}", out.notes);
    let c = out
        .record
        .confirmation
        .as_ref()
        .expect("confirmation recorded");
    assert!(c.approved);
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("confirmed beforehand by the caller")),
        "{:?}",
        out.notes
    );
    // The description the user saw stays out of the record.
    let record = format!("{:?}", out.record);
    assert!(!record.contains("Groceries"), "{record}");
}

#[test]
fn it_never_covers_another_step() {
    let (out, asked) = run(press_mute(), 0, Some(prior(1, mute())));
    assert_eq!(asked, 1);
    assert_eq!(out.status, StepStatus::NotConfirmed);
}

#[test]
fn it_never_covers_another_element() {
    let other = Selector {
        identifier: Some("search".into()),
        ..Default::default()
    };
    let (out, asked) = run(press_mute(), 0, Some(prior(0, other)));
    assert_eq!(asked, 1);
    assert_eq!(out.status, StepStatus::NotConfirmed);
    // An empty selector names nothing, so it covers nothing.
    let (out, asked) = run(press_mute(), 0, Some(prior(0, Selector::default())));
    assert_eq!(asked, 1);
    assert_eq!(out.status, StepStatus::NotConfirmed);
}

#[test]
fn it_never_covers_a_step_with_a_risk_label() {
    let (out, asked) = run(press_mute().with_risk("delete"), 0, Some(prior(0, mute())));
    assert_eq!(asked, 1);
    assert_eq!(out.status, StepStatus::NotConfirmed);
}
