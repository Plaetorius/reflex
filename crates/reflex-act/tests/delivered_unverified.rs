//! A check the checker's partial read cannot tell is read once more,
//! scoped to the front window and with raised limits, before the step's
//! timeout; still unknown at the timeout, the step ends delivered but not
//! verified, which a planner is told apart from a failed check. On the
//! in-memory fixture world, through a source that marks its reads partial.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext, RunStatus,
    StepStatus, DELIVERED_UNVERIFIED,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TIMEOUT_MS: u64 = 400;

/// The world's reads, marked partial; `cuts` says where (empty: nowhere
/// said). Counts reads.
struct Partial {
    world: Arc<FixtureWorld>,
    cuts: Vec<Vec<usize>>,
    reads: AtomicUsize,
}

impl AxSource for Partial {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let mut tree = self.world.snapshot(app)?;
        tree.partial = true;
        tree.cuts = self.cuts.clone();
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    deep: Option<Arc<Partial>>,
    exec: Executor,
}

/// `cuts`: where the checker's reads are cut. `deep`: the deeper reader,
/// if any, with its own cuts (`None` inside: a full read).
fn rig(cuts: Vec<Vec<usize>>, deep: Option<Option<Vec<Vec<usize>>>>) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = Arc::new(Partial {
        world: world.clone(),
        cuts,
        reads: AtomicUsize::new(0),
    });
    let mut builder = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::default()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .recorder(Arc::new(MemoryRecorder::new()))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(TIMEOUT_MS),
        ..ExecConfig::default()
    });
    let mut deep_reader = None;
    match deep {
        Some(Some(cuts)) => {
            let d = Arc::new(Partial {
                world: world.clone(),
                cuts,
                reads: AtomicUsize::new(0),
            });
            builder = builder.deep_source(d.clone());
            deep_reader = Some(d);
        }
        // A full read: the world itself.
        Some(None) => builder = builder.deep_source(world.clone()),
        None => {}
    }
    Rig {
        world,
        deep: deep_reader,
        exec: builder.build(),
    }
}

fn context() -> RunContext {
    RunContext::new("p1", "unverified", Tier::Plan).with_app("fixture")
}

const ABSENT: &str = "!(exists(id=nothing-here))";

/// A press whose check (an absence) only a full read can prove.
fn press() -> Step {
    Step::new(StepAction::AxPress(Selector::id(ids::MUTE))).expecting(ABSENT)
}

/// The same press as a planner's step.
fn plan(expect: &str) -> PlanStep {
    PlanStep {
        action: StepAction::AxPress(Selector::id(ids::MUTE)),
        slots: Default::default(),
        expect: Some(expect.to_owned()),
        risk: None,
        via: None,
        check: None,
    }
}

fn plan_step(exec: &Executor, expect: &str) -> (reflex_act::StepOutcome, Feedback) {
    exec.run_plan_step(&plan(expect), &context(), 0, &CancelToken::new())
}

fn step(rig: &Rig) -> (reflex_act::StepOutcome, Feedback) {
    plan_step(&rig.exec, ABSENT)
}

#[test]
fn a_deeper_read_proves_the_check_before_the_timeout() {
    let rig = rig(vec![], Some(None));
    let start = Instant::now();
    let (out, feedback) = step(&rig);
    let took = start.elapsed();
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(feedback, Feedback::Ok);
    assert!(!out.unverified);
    assert!(
        out.notes.iter().any(|n| n.contains("front window")),
        "{:?}",
        out.notes
    );
    assert!(
        took < Duration::from_millis(TIMEOUT_MS),
        "passed before the timeout: {took:?}"
    );
    assert_eq!(rig.world.action_log().len(), 1, "delivered once");
}

#[test]
fn cuts_outside_the_front_window_leave_the_check_to_the_front_window() {
    // Cut only in a part that is not the front window: the front window,
    // read in full, answers. No deeper reader needed.
    let rig = rig(vec![vec![7]], None);
    let (out, feedback) = step(&rig);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(feedback, Feedback::Ok);
}

#[test]
fn still_unknown_at_the_timeout_is_delivered_not_verified() {
    // The deeper read is partial too, nowhere said: nothing can tell.
    let rig = rig(vec![], Some(Some(vec![])));
    let (out, feedback) = step(&rig);
    assert!(
        matches!(out.status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert!(out.unverified, "{:?}", out.notes);
    assert_eq!(rig.world.action_log().len(), 1, "sent once, never again");
    match feedback {
        Feedback::CheckFailed(text) => {
            assert!(text.starts_with(DELIVERED_UNVERIFIED), "{text}")
        }
        other => panic!("{other:?}"),
    }
    let deep_reads = rig.deep.as_ref().unwrap().reads.load(Ordering::SeqCst);
    assert_eq!(deep_reads, 1, "one deeper read that cannot tell, no more");

    // Without a deeper reader: the same outcome.
    let rig = self::rig(vec![], None);
    let (out, feedback) = step(&rig);
    assert!(out.unverified, "{:?}", out.notes);
    assert!(
        matches!(&feedback, Feedback::CheckFailed(t) if t.starts_with(DELIVERED_UNVERIFIED)),
        "{feedback:?}"
    );
}

#[test]
fn a_check_proven_false_is_still_a_failed_check() {
    // Full reads that prove the check false: a plain check failure.
    let world = Arc::new(FixtureWorld::new());
    let exec = Executor::builder(
        world.clone(),
        world.clone(),
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(WordGate::default()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(TIMEOUT_MS),
        ..ExecConfig::default()
    })
    .deep_source(world.clone())
    .build();
    let (out, feedback) = plan_step(&exec, "exists(id=nothing-here)");
    assert!(
        matches!(out.status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert!(!out.unverified);
    assert!(
        matches!(&feedback, Feedback::CheckFailed(t) if !t.starts_with(DELIVERED_UNVERIFIED)),
        "{feedback:?}"
    );
}

fn routine(steps: Vec<Step>) -> Routine {
    Routine {
        id: "fixture.unverified".into(),
        triggers: vec!["do the unverified test".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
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

#[test]
fn a_routine_step_that_cannot_be_verified_stops_the_routine_as_before() {
    // Tier 1 keeps its rule: an unproven step is not a pass, the run
    // reports a check failure as it did before, and nothing is sent twice.
    let rig = rig(vec![], None);
    let r = routine(vec![press()]);
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &RunContext::new("p1", "unverified", Tier::Reflex).with_app("fixture"),
        &CancelToken::new(),
    );
    assert!(
        matches!(out.status, RunStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert!(out.steps[0].unverified);
    assert_eq!(rig.world.action_log().len(), 1);

    // The same routine with a deeper reader that reads in full: passes.
    let rig = self::rig(vec![], Some(None));
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &RunContext::new("p1", "unverified", Tier::Reflex).with_app("fixture"),
        &CancelToken::new(),
    );
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
}

#[test]
fn a_goal_the_partial_read_cannot_tell_goes_to_the_deeper_read_at_once() {
    // The checker's reads are partial and cannot tell the goal: the wait
    // moves to the deeper reader instead of polling them to the timeout.
    let mut r = routine(vec![Step::new(StepAction::AxPress(Selector::id(
        ids::MUTE,
    )))]);
    r.goal = Some(ABSENT.to_owned());
    let rig = rig(vec![], Some(None));
    let start = Instant::now();
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &RunContext::new("p1", "unverified", Tier::Reflex).with_app("fixture"),
        &CancelToken::new(),
    );
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.notes);
    assert!(
        start.elapsed() < Duration::from_millis(TIMEOUT_MS),
        "{:?}",
        start.elapsed()
    );

    // The same goal on a plan: held, well before the timeout.
    let rig = self::rig(vec![], Some(None));
    let (step, _) = plan_step(&rig.exec, "exists(id=mute)");
    let start = Instant::now();
    let goal: Predicate = ABSENT.parse().unwrap();
    let record = rig
        .exec
        .finish_plan(&context(), &[step], Some(&goal), &CancelToken::new());
    assert!(record.ok, "{record:?}");
    assert!(start.elapsed() < Duration::from_millis(TIMEOUT_MS));

    // Without a deeper reader the goal is never proven: not reached.
    let rig = self::rig(vec![], None);
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &RunContext::new("p1", "unverified", Tier::Reflex).with_app("fixture"),
        &CancelToken::new(),
    );
    assert_ne!(out.status, RunStatus::Done);
}
