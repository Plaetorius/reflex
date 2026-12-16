//! Checks, goals, skips and guards decide on what a tree proves
//! (`reflex_ax::judge`), never on plain evaluation: on a partial tree a
//! value that was not read is unknown, not empty, and unknown is never a
//! pass, a skip, a goal that holds, or leave to send input. On the
//! in-memory fixture world, through a source that reads partially.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;
use std::time::Duration;

/// The world's snapshots, partial, with every value left unread (`None`),
/// as a walk cut short by a limit leaves them. `fail` makes every read
/// fail instead.
struct Unread {
    world: Arc<FixtureWorld>,
    fail: bool,
}

impl AxSource for Unread {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        if self.fail {
            return Err(AxError::Platform("the app did not answer".into()));
        }
        let mut tree = self.world.snapshot(app)?;
        tree.partial = true;
        // Cut at the root, as a real walk records it.
        tree.cuts = vec![vec![]];
        fn unread(n: &mut AxNode) {
            n.value = None;
            n.children.iter_mut().for_each(unread);
        }
        unread(&mut tree.root);
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

fn rig(mode: ExecMode, fail: bool) -> (Arc<FixtureWorld>, Executor) {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = Arc::new(Unread {
        world: world.clone(),
        fail,
    });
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
    .recorder(Arc::new(MemoryRecorder::new()))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build();
    (world, exec)
}

fn routine(steps: Vec<Step>, goal: Option<&str>) -> Routine {
    Routine {
        id: "fixture.judge".into(),
        triggers: vec!["judge test".into()],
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
    RunContext::new("j1", "judge", Tier::Reflex).with_app("fixture")
}

fn cmd_k() -> Step {
    Step::new(StepAction::Press("cmd+k".into()))
}

const EMPTY_FOCUSED: &str = r#"focused.value == """#;

/// Moves focus off the search field (the world's start): a step that must
/// run, whose check is a fact that was read (which element has focus).
fn tab_off_search() -> Step {
    Step::new(StepAction::Press("tab".into())).expecting(&format!("!(focused(id={}))", ids::SEARCH))
}

#[test]
fn plain_evaluation_would_pass_an_unread_value_as_empty() {
    // The premise: `eval` takes the unread value for "", `judge` does not.
    let (world, _) = rig(ExecMode::Background, false);
    let source = Unread { world, fail: false };
    let tree = source.snapshot(&AppId::from("fixture")).unwrap();
    let p: Predicate = EMPTY_FOCUSED.parse().unwrap();
    assert!(reflex_ax::eval(&p, &tree));
    assert_eq!(reflex_ax::judge(&p, &tree), reflex_ax::Truth::Unknown);
}

#[test]
fn an_unread_focused_value_never_passes_a_check_and_the_run_is_not_done() {
    let (world, exec) = rig(ExecMode::Background, false);
    let r = routine(vec![cmd_k().expecting(EMPTY_FOCUSED)], None);
    let out = exec.run_routine(&r, &SlotValues::new(), &ctx(), &CancelToken::new());
    assert!(!world.action_log().is_empty(), "the step was delivered");
    let step = &out.steps[0];
    assert!(!step.passed_late, "{:?}", step.notes);
    let StepStatus::CheckFailed { explanation } = &step.status else {
        panic!("{:?} {:?}", step.status, step.notes);
    };
    assert!(explanation.contains("timed out"), "{explanation}");
    assert!(explanation.contains("unknown"), "{explanation}");
    assert_ne!(out.status, RunStatus::Done);
    // The record holds the kind only.
    assert_eq!(step.record.error.as_deref(), Some("check_failed"));
}

#[test]
fn an_unknown_goal_skips_nothing_and_is_never_reached() {
    let (world, exec) = rig(ExecMode::Background, false);
    let r = routine(vec![tab_off_search()], Some(EMPTY_FOCUSED));
    let out = exec.run_routine(&r, &SlotValues::new(), &ctx(), &CancelToken::new());
    assert_ne!(out.steps[0].status, StepStatus::Skipped, "{:?}", out.notes);
    assert!(!world.action_log().is_empty(), "the step ran");
    // A fact that was read is proven on a partial tree: the step passes.
    assert_eq!(
        out.steps[0].status,
        StepStatus::Done,
        "{:?}",
        out.steps[0].notes
    );
    let RunStatus::GoalNotReached { explanation } = &out.status else {
        panic!("{:?}", out.status);
    };
    assert!(explanation.contains("unknown"), "{explanation}");
}

#[test]
fn a_read_fact_is_proven_on_a_partial_tree_and_skips_its_step() {
    let (world, exec) = rig(ExecMode::Background, false);
    let r = routine(vec![tab_off_search(), tab_off_search()], None);
    let out = exec.run_routine(&r, &SlotValues::new(), &ctx(), &CancelToken::new());
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.steps[1].status, StepStatus::Skipped);
    assert_eq!(world.action_log().len(), 1, "the second step sent nothing");
}

#[test]
fn an_unknown_skip_check_runs_the_step() {
    let (world, exec) = rig(ExecMode::Background, false);
    // Holds by `eval` before anything is done (an unread value looks
    // empty), unknown by `judge`: the step must run.
    let r = routine(vec![cmd_k().expecting(EMPTY_FOCUSED)], None);
    let out = exec.run_routine(&r, &SlotValues::new(), &ctx(), &CancelToken::new());
    assert_ne!(out.steps[0].status, StepStatus::Skipped);
    assert!(!world.action_log().is_empty());
}

#[test]
fn an_unknown_front_sends_no_input() {
    // Drive mode with a target whose state cannot be read: whether it is
    // in front is unknown, so no key is sent.
    let (world, exec) = rig(ExecMode::Drive, true);
    let out = exec.run_step(
        &cmd_k().expecting("focused(id=search)"),
        &SlotValues::new(),
        &ctx(),
        0,
        &CancelToken::new(),
    );
    assert!(
        matches!(out.status, StepStatus::Failed(ExecError::NotFrontmost(_))),
        "{:?}",
        out.status
    );
    assert!(world.action_log().is_empty(), "nothing was delivered");
}
