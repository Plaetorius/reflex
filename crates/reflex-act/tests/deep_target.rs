//! A target missing from a partial read is looked for once more through
//! the deeper reader (the comparison run's "was not found, but the tree
//! was read only in part": the planner, which reads deeper, saw the item;
//! the executor's own read did not reach it). On the fixture world.

use fixture_app::{ids, FixtureWorld};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, RunContext, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;
use std::time::Duration;

/// The world's reads cut short: partial, without the mute checkbox (the
/// part the walk did not reach).
struct Short(Arc<FixtureWorld>);

impl AxSource for Short {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.0.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.0.snapshot(app)?;
        fn drop_mute(n: &mut AxNode) {
            n.children
                .retain(|c| c.identifier.as_deref() != Some(ids::MUTE));
            n.children.iter_mut().for_each(drop_mute);
        }
        drop_mute(&mut tree.root);
        tree.partial = true;
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.0.subscribe(app)
    }
}

fn exec(world: &Arc<FixtureWorld>, deep: bool) -> Executor {
    let source: Arc<dyn AxSource> = Arc::new(Short(world.clone()));
    let mut b = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(WordGate::default()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(300),
        ..ExecConfig::default()
    });
    if deep {
        b = b.deep_source(world.clone());
    }
    b.build()
}

fn press_mute(exec: &Executor) -> reflex_act::StepOutcome {
    let plan = PlanStep {
        action: StepAction::AxPress(Selector::id(ids::MUTE)),
        slots: Default::default(),
        expect: Some("exists(id=mute)".into()),
        risk: None,
        via: None,
        check: None,
    };
    let ctx = RunContext::new("p1", "deep", Tier::Plan).with_app("fixture");
    exec.run_plan_step(&plan, &ctx, 0, &CancelToken::new()).0
}

#[test]
fn without_a_deeper_reader_the_target_is_unknown() {
    let world = Arc::new(FixtureWorld::new());
    let out = press_mute(&exec(&world, false));
    assert!(
        matches!(out.status, StepStatus::Failed(ExecError::TargetUnknown(_))),
        "{:?}",
        out.status
    );
    assert!(world.action_log().is_empty());
}

#[test]
fn a_deeper_read_finds_the_target_and_the_step_runs() {
    let world = Arc::new(FixtureWorld::new());
    let out = press_mute(&exec(&world, true));
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(world.action_log().len(), 1);
    assert!(
        out.notes.iter().any(|n| n.contains("raised limits")),
        "{:?}",
        out.notes
    );
}
