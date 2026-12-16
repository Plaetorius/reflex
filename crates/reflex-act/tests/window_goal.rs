//! A routine whose goal is a window predicate is skipped only when the
//! source reads the window's flag and it holds; a flag it cannot read is
//! unknown, and the routine runs. On the fixture world with fake windows.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{AutoConfirmer, Executor, ManualKillSwitch, RunContext, RunStatus, StepStatus};
use reflex_ax::{EventChecker, FakeWindow, FakeWindows, WithWindows};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;

fn run(world: &Arc<FixtureWorld>, full_screen: Option<bool>) -> reflex_act::RunOutcome {
    let windows = Arc::new(FakeWindows::new().with_app(
        APP_ID,
        vec![FakeWindow {
            full_screen,
            ..FakeWindow::default()
        }],
    ));
    let source: Arc<dyn AxSource> = Arc::new(WithWindows::new(world.clone(), windows));
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build();
    let routine = Routine {
        id: "test.full_screen".into(),
        triggers: vec!["full screen".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some("window.full_screen".into()),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![Step::new(StepAction::Press("cmd+k".into()))],
        }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let ctx = RunContext::new("w1", "full screen", Tier::Reflex).with_app(APP_ID);
    exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
}

#[test]
fn a_window_goal_read_as_holding_skips_the_routine() {
    let world = Arc::new(FixtureWorld::new());
    let out = run(&world, Some(true));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert!(out.steps.iter().all(|s| s.status == StepStatus::Skipped));
    assert!(world.action_log().is_empty(), "nothing delivered");
}

#[test]
fn a_window_flag_that_cannot_be_read_never_skips() {
    let world = Arc::new(FixtureWorld::new());
    let out = run(&world, None);
    assert!(
        out.steps.iter().any(|s| s.status != StepStatus::Skipped),
        "{:?}",
        out.steps.iter().map(|s| &s.status).collect::<Vec<_>>()
    );
    assert!(!world.action_log().is_empty(), "the step ran");
}

#[test]
fn a_window_goal_read_as_false_runs_the_routine() {
    let world = Arc::new(FixtureWorld::new());
    run(&world, Some(false));
    assert!(!world.action_log().is_empty(), "the step ran");
}
