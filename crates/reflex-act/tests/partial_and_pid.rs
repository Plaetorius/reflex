//! Partial trees are unknown, and the process the gate judged is part of
//! the target's identity. On the in-memory fixture world, through a small
//! source that marks its snapshots partial or gives them a process id.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The world's snapshots, marked partial and stamped with a process id
/// that grows by `pid_step` at every read.
struct Marked {
    world: Arc<FixtureWorld>,
    partial: bool,
    next_pid: AtomicI32,
    pid_step: i32,
    dialog: bool,
}

impl AxSource for Marked {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.world.snapshot(app)?;
        tree.partial = self.partial;
        tree.pid = Some(self.next_pid.fetch_add(self.pid_step, Ordering::SeqCst));
        if self.dialog {
            let window = &mut tree.root.children[0];
            window.subrole = Some("AXSystemDialog".into());
            let mut text = AxNode::new("StaticText");
            text.value = Some("Delete all messages permanently?".into());
            window.children.push(text);
            // An affirmative label, judged by its dialog.
            fn ok(n: &mut AxNode) {
                if n.identifier.as_deref() == Some(ids::MUTE) {
                    n.title = Some("OK".into());
                }
                n.children.iter_mut().for_each(ok);
            }
            ok(&mut tree.root);
        }
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

#[derive(Default)]
struct RecordingGate {
    inner: WordGate,
    inputs: Mutex<Vec<GateInput>>,
}

impl SafetyGate for RecordingGate {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.inputs.lock().unwrap().push(input.clone());
        self.inner.assess(input)
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    gate: Arc<RecordingGate>,
    exec: Executor,
}

fn rig(partial: bool, pid_step: i32, dialog: bool) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = Arc::new(Marked {
        world: world.clone(),
        partial,
        next_pid: AtomicI32::new(100),
        pid_step,
        dialog,
    });
    let gate = Arc::new(RecordingGate::default());
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        gate.clone(),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .recorder(Arc::new(MemoryRecorder::new()))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build();
    Rig { world, gate, exec }
}

fn context() -> RunContext {
    RunContext::new("p1", "partial", Tier::Reflex).with_app("fixture")
}

fn routine(steps: Vec<Step>, goal: Option<&str>) -> Routine {
    Routine {
        id: "fixture.partial".into(),
        triggers: vec!["do the partial test".into()],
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

fn run(rig: &Rig, r: &Routine) -> reflex_act::RunOutcome {
    rig.exec
        .run_routine(r, &SlotValues::new(), &context(), &CancelToken::new())
}

fn cmd_k() -> Step {
    Step::new(StepAction::Press("cmd+k".into())).expecting("focused(id=search)")
}

#[test]
fn a_partial_tree_gives_no_dialog_context() {
    let rig = rig(true, 0, true);
    let out = rig.exec.run_step(
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    let input = rig.gate.inputs.lock().unwrap()[0].clone();
    assert_eq!(
        input.context, None,
        "a partial read is unknown, never cut text"
    );
    assert_eq!(
        out.record.gate.unwrap().verdict,
        Verdict::Confirm,
        "unknown context confirms"
    );
    assert!(
        out.notes.iter().any(|n| n.starts_with("partial")),
        "{:?}",
        out.notes
    );
}

#[test]
fn a_target_missing_from_a_partial_tree_is_unknown_not_absent() {
    let missing = || Step::new(StepAction::AxPress(Selector::id("not-there")));
    let partial = run(&rig(true, 0, false), &routine(vec![missing()], None));
    assert!(
        matches!(
            partial.status,
            RunStatus::Failed(ExecError::TargetUnknown(_))
        ),
        "{:?}",
        partial.status
    );
    assert!(!partial.demote, "not marked stale for what was not read");
    let full = run(&rig(false, 0, false), &routine(vec![missing()], None));
    assert!(
        matches!(
            full.status,
            RunStatus::Failed(ExecError::Act(ActError::NotFound(_)))
        ),
        "{:?}",
        full.status
    );
    assert!(full.demote);
}

#[test]
fn on_a_partial_tree_only_a_proven_check_skips() {
    // The search field starts focused. Which element has focus was read,
    // so it is proven even on a partial tree: the step is skipped.
    let partial = rig(true, 0, false);
    let out = run(&partial, &routine(vec![cmd_k()], None));
    assert_eq!(out.steps[0].status, StepStatus::Skipped, "{:?}", out.status);
    assert!(partial.world.action_log().is_empty());

    // An absence holds on a full tree, but a partial tree cannot prove it:
    // the element may sit in the part that was not read. The step runs.
    let absent = || cmd_k().expecting("!(exists(id=nothing-here))");
    let full = rig(false, 0, false);
    let out = run(&full, &routine(vec![absent()], None));
    assert_eq!(out.steps[0].status, StepStatus::Skipped);
    let partial = rig(true, 0, false);
    let out = run(&partial, &routine(vec![absent()], None));
    assert_ne!(out.steps[0].status, StepStatus::Skipped, "{:?}", out.status);
    // It ran; its check stays unknown after delivery, so it is retried
    // once and never passes.
    assert!(!partial.world.action_log().is_empty(), "the step ran");
    assert!(
        matches!(out.steps[0].status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.steps[0].status
    );
}

#[test]
fn a_goal_already_holds_on_a_partial_tree_only_when_proven() {
    // A read fact: the goal is proven, every step is skipped.
    let partial = rig(true, 0, false);
    let out = run(
        &partial,
        &routine(vec![cmd_k()], Some("focused(id=search)")),
    );
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert!(partial.world.action_log().is_empty());

    // An absence the partial read cannot prove: not "already true", the
    // step runs, and the goal is never reached.
    let partial = rig(true, 0, false);
    let out = run(
        &partial,
        &routine(vec![cmd_k()], Some("!(exists(id=nothing-here))")),
    );
    assert!(
        !out.steps
            .iter()
            .any(|s| s.notes.iter().any(|n| n.contains("goal already holds"))),
        "{:?}",
        out.steps
    );
    assert!(
        matches!(out.status, RunStatus::GoalNotReached { .. }),
        "{:?}",
        out.status
    );
}

#[test]
fn another_process_between_the_gate_and_delivery_is_another_target() {
    // Every read comes from a different process: the target never stays
    // the one the gate judged, so nothing is delivered.
    let rig = rig(false, 1, false);
    let out = rig.exec.run_step(
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))).expecting("exists(id=mute)"),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(out.status, StepStatus::Stopped, "{:?}", out.notes);
    assert!(out.regates > 0);
    assert!(rig.world.action_log().is_empty());

    // The same process at every read: delivered.
    let steady = self::rig(false, 0, false);
    let out = steady.exec.run_step(
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))).expecting("exists(id=mute)"),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(steady.world.action_log().len(), 1);
}
