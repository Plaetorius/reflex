//! What the real-app trials broke: `Step.always`, the front lost after
//! bring-forward, a prepared app without a main window yet, and records
//! that must not quote the screen. On the in-memory fixture world, with a
//! small fake `AppControl`.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder,
    RunContext, RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Activation and main-window answers, scripted.
struct FakeApps {
    world: Arc<FixtureWorld>,
    can_activate: bool,
    activations: AtomicUsize,
    /// `has_main_window` says false this many times, then true.
    windowless_reads: AtomicUsize,
}

impl FakeApps {
    fn new(world: &Arc<FixtureWorld>, can_activate: bool, windowless_reads: usize) -> Arc<Self> {
        Arc::new(FakeApps {
            world: world.clone(),
            can_activate,
            activations: AtomicUsize::new(0),
            windowless_reads: AtomicUsize::new(windowless_reads),
        })
    }
}

impl AppControl for FakeApps {
    fn is_running(&self, _: &AppId) -> Result<bool, ActError> {
        Ok(true)
    }
    fn launch_hidden(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn quit(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn activate(&self, app: &AppId) -> Result<(), ActError> {
        self.activations.fetch_add(1, Ordering::SeqCst);
        if self.can_activate {
            self.world.set_frontmost(true);
            Ok(())
        } else {
            Err(ActError::Platform(format!("{app} stayed in the back")))
        }
    }
    fn has_main_window(&self, _: &AppId) -> Result<Option<bool>, ActError> {
        let left = self.windowless_reads.load(Ordering::SeqCst);
        if left == 0 {
            return Ok(Some(true));
        }
        self.windowless_reads.store(left - 1, Ordering::SeqCst);
        Ok(Some(false))
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    apps: Arc<FakeApps>,
    recorder: Arc<MemoryRecorder>,
    exec: Executor,
}

fn rig(mode: ExecMode, can_activate: bool, windowless_reads: usize) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let apps = FakeApps::new(&world, can_activate, windowless_reads);
    let recorder = Arc::new(MemoryRecorder::new());
    let source: Arc<dyn AxSource> = world.clone();
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder.clone())
    .apps(apps.clone())
    .config(ExecConfig {
        check_timeout: Duration::from_millis(300),
        ..ExecConfig::default()
    })
    .build();
    Rig {
        world,
        apps,
        recorder,
        exec,
    }
}

fn routine(steps: Vec<Step>, goal: Option<&str>) -> Routine {
    Routine {
        id: "fixture.trials".into(),
        triggers: vec!["do the trials test".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: goal.map(str::to_owned),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps }],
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

fn ctx() -> RunContext {
    RunContext::new("t1", "trials", Tier::Reflex).with_app("fixture")
}

fn run(rig: &Rig, r: &Routine) -> reflex_act::RunOutcome {
    rig.exec
        .run_routine(r, &SlotValues::new(), &ctx(), &CancelToken::new())
}

fn cmd_k() -> Step {
    Step::new(StepAction::Press("cmd+k".into())).expecting("focused(id=search)")
}

// ----- Step.always -----

#[test]
fn an_always_step_runs_even_when_its_check_already_holds() {
    let rig = rig(ExecMode::Background, true, 0);
    // The search field starts focused: without `always` this is skipped.
    let out = run(&rig, &routine(vec![cmd_k().always()], None));
    assert_eq!(out.steps[0].status, StepStatus::Done, "{:?}", out.status);
    assert_eq!(rig.world.action_log().len(), 1);
}

#[test]
fn a_goal_holding_before_does_not_skip_a_route_with_an_always_step() {
    let rig = rig(ExecMode::Background, true, 0);
    let out = run(
        &rig,
        &routine(vec![cmd_k().always()], Some("focused(id=search)")),
    );
    assert_eq!(out.status, RunStatus::Done);
    assert!(out.notes.iter().all(|n| !n.contains("goal already true")));
    assert_eq!(rig.world.action_log().len(), 1);
}

#[test]
fn a_written_empty_operand_renders() {
    let rig = rig(ExecMode::Background, true, 0);
    // The search field starts focused and empty.
    let step = cmd_k().always().expecting(r#"focused.value == """#);
    let out = run(&rig, &routine(vec![step], None));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
}

// ----- The front lost after bring-forward -----

#[test]
fn drive_mode_activates_a_target_that_lost_the_front_once_then_types() {
    let rig = rig(ExecMode::Drive, true, 0);
    rig.world.set_frontmost(false);
    let step = Step::new(StepAction::Press("tab".into())).expecting("!(focused(id=search))");
    let out = rig
        .exec
        .run_step(&step, &SlotValues::new(), &ctx(), 0, &CancelToken::new());
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rig.apps.activations.load(Ordering::SeqCst), 1);
    assert!(out
        .notes
        .iter()
        .any(|n| n.contains("activated it once more")));
}

#[test]
fn drive_mode_refuses_when_the_target_cannot_be_brought_back() {
    let rig = rig(ExecMode::Drive, false, 0);
    rig.world.set_frontmost(false);
    let step = Step::new(StepAction::Press("tab".into())).expecting("!(focused(id=search))");
    let out = rig
        .exec
        .run_step(&step, &SlotValues::new(), &ctx(), 0, &CancelToken::new());
    assert!(
        matches!(out.status, StepStatus::Failed(ExecError::NotFrontmost(_))),
        "{:?}",
        out.status
    );
    assert_eq!(rig.apps.activations.load(Ordering::SeqCst), 1, "once only");
    assert!(
        rig.world.action_log().is_empty(),
        "no key to whatever is in front"
    );
}

// ----- A prepared app without a main window -----

#[test]
fn a_run_waits_for_the_main_window_and_app_ready_says_so() {
    let rig = rig(ExecMode::Background, true, 3);
    assert_eq!(rig.exec.app_ready(&AppId::from("fixture")), Some(false));
    let step = Step::new(StepAction::Press("tab".into())).expecting("!(focused(id=search))");
    let out = run(&rig, &routine(vec![step], None));
    assert_eq!(out.status, RunStatus::Done);
    assert!(
        out.notes.iter().any(|n| n.starts_with("waited")),
        "{:?}",
        out.notes
    );
    assert_eq!(rig.exec.app_ready(&AppId::from("fixture")), Some(true));
}

// ----- Records keep kinds only -----

#[test]
fn records_and_summaries_hold_kinds_not_screen_text() {
    let rig = rig(ExecMode::Background, true, 0);
    // A check that never holds: its explanation quotes what is on screen.
    let step = Step::new(StepAction::Press("tab".into())).expecting(r#"window.title == "Nowhere""#);
    let out = run(&rig, &routine(vec![step], None));
    let RunStatus::CheckFailed { explanation } = &out.status else {
        panic!("{:?}", out.status);
    };
    assert!(explanation.contains("Fixture"), "the caller still sees it");
    let records = rig.recorder.records();
    assert_eq!(records[0].error.as_deref(), Some("check_failed"));
    let summary = out.summary();
    assert_eq!(summary.status, "check_failed");
    assert_eq!(summary.steps[0].status, "check_failed");
    assert!(!format!("{summary:?} {records:?}").contains("Fixture\""));
}
