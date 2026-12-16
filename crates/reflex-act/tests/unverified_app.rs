//! A sink that finds a copy of the app other than the verified one reports
//! `ExecError::UnverifiedApp`: the step fails with that error, the record's
//! outcome is `unverified_app`, nothing more is sent and the run is not
//! escalated. With a fake sink: no app is launched.

use reflex_act::{
    outcome, report_delivery_failure, AutoConfirmer, ExecError, Executor, ManualKillSwitch,
    MemoryRecorder, RunContext, RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::{Arc, Mutex};

/// The fixture world, whose launch finds an unverified copy running.
struct Sink {
    world: Arc<fixture_app::FixtureWorld>,
    performed: Mutex<Vec<StepAction>>,
}

impl InputSink for Sink {
    fn perform(&self, app: Option<&AppId>, action: &StepAction, bg: bool) -> Result<(), ActError> {
        self.performed.lock().unwrap().push(action.clone());
        match action {
            StepAction::Launch(name) => {
                report_delivery_failure(ExecError::UnverifiedApp(AppId::from(name.as_str())));
                Err(ActError::Invalid(format!("{name} runs from another copy")))
            }
            other => self.world.perform(app, other, bg),
        }
    }
}

#[test]
fn an_unverified_copy_fails_the_launch_and_nothing_follows() {
    let world = Arc::new(fixture_app::FixtureWorld::new());
    let sink = Arc::new(Sink {
        world: world.clone(),
        performed: Mutex::new(Vec::new()),
    });
    let source: Arc<dyn AxSource> = world.clone();
    let exec = Executor::builder(
        sink.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .recorder(Arc::new(MemoryRecorder::new()))
    .build();
    let routine = Routine {
        id: "open.fixture".into(),
        triggers: vec!["open fixture".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![
                Step::new(StepAction::Launch("fixture".into())).expecting("frontmost(fixture)"),
                Step::new(StepAction::Press("cmd+k".into())),
            ],
        }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: fixture_app::APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    world.set_frontmost(false);
    let ctx = RunContext::new("u1", "open fixture", Tier::Reflex).with_app("fixture");
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    assert!(
        matches!(&out.steps[0].status, StepStatus::Failed(ExecError::UnverifiedApp(a)) if a.as_str() == "fixture"),
        "{:?}",
        out.steps[0].status
    );
    assert!(matches!(
        out.status,
        RunStatus::Failed(ExecError::UnverifiedApp(_))
    ));
    assert!(!out.escalate, "never handed to another route or tier");
    assert_eq!(out.steps.len(), 1, "nothing after the refused launch");
    assert_eq!(
        sink.performed.lock().unwrap().len(),
        1,
        "only the launch was attempted"
    );
    assert_eq!(
        out.request.as_ref().and_then(|r| r.outcome.as_deref()),
        Some(outcome::UNVERIFIED_APP)
    );
}

#[test]
fn a_report_outside_a_delivery_is_dropped() {
    // Not taken for a later delivery's reason.
    report_delivery_failure(ExecError::UnverifiedApp(AppId::from("fixture")));
    let world = Arc::new(fixture_app::FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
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
    let ctx = RunContext::new("u2", "k", Tier::Reflex).with_app("fixture");
    let out = exec.run_step(
        &Step::new(StepAction::AxPress(Selector::id("nothing-here"))),
        &SlotValues::new(),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert!(
        !matches!(out.status, StepStatus::Failed(ExecError::UnverifiedApp(_))),
        "{:?}",
        out.status
    );
}
