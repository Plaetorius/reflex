//! A planner's step whose own check passed is not followed by the
//! speed-mode pause: the check already waited for the app. A step with no
//! check still is. On the in-memory fixture world.

use fixture_app::{ids, FixtureWorld};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;
use std::time::Duration;

fn exec() -> Executor {
    let world = Arc::new(FixtureWorld::new());
    let mut config = ExecConfig::default();
    config.pauses.balanced = Duration::from_millis(150);
    Executor::builder(
        world.clone(),
        world.clone(),
        Arc::new(EventChecker::new(world)),
        Arc::new(WordGate::default()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Balanced)
    .recorder(Arc::new(MemoryRecorder::new()))
    .config(config)
    .build()
}

fn press(expect: Option<&str>) -> PlanStep {
    PlanStep {
        action: StepAction::AxPress(Selector::id(ids::MUTE)),
        slots: Default::default(),
        expect: expect.map(str::to_owned),
        risk: None,
        via: None,
        check: None,
    }
}

#[test]
fn a_checked_planner_step_is_not_paced_and_an_unchecked_one_is() {
    let exec = exec();
    let ctx = RunContext::new("p1", "pace", Tier::Plan).with_app("fixture");
    let (out, fb) = exec.run_plan_step(
        &press(Some("exists(id=mute)")),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert_eq!(fb, Feedback::Ok, "{:?}", out.notes);
    assert_eq!(out.pace, Duration::ZERO);
    let (out, _) = exec.run_plan_step(&press(None), &ctx, 1, &CancelToken::new());
    assert!(out.pace >= Duration::from_millis(100), "{:?}", out.pace);
}
