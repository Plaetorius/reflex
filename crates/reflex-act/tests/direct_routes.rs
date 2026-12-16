//! Direct window routes and risky system calls through the executor, on
//! fakes only (plan v2, 8.5 and 9.4): a call that can lose work or cannot
//! be undone always passes the gate, also on the light path that reads no
//! tree, even when its routine forgot to declare the risk; a window route
//! whose direct action does not exist falls through to the keyboard route,
//! and one whose action was made never does. Nothing here touches a real
//! window, the trash, sleep or the appearance.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::system::{WindowCalls, EMPTY_TRASH, SLEEP, WINDOW_CLOSE, WINDOW_FULL_SCREEN};
use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunStatus,
    StepStatus,
};
use reflex_ax::{EventChecker, FakeWindow, FakeWindows};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The fixture world, counting full reads.
struct Counting {
    world: Arc<FixtureWorld>,
    reads: AtomicUsize,
}

impl AxSource for Counting {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

/// Tells the process without a tree, so call steps take the light path.
struct Apps;

impl AppControl for Apps {
    fn is_running(&self, _: &AppId) -> Result<bool, ActError> {
        Ok(true)
    }
    fn launch_hidden(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn quit(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn pid(&self, _: &AppId) -> Option<Result<Option<i32>, ActError>> {
        Some(Ok(Some(42)))
    }
}

/// Window calls through `WindowCalls` over fake windows; everything else
/// recorded and accepted.
struct Sink {
    windows: WindowCalls<FakeWindows>,
    seen: Mutex<Vec<StepAction>>,
}

impl InputSink for Sink {
    fn perform(&self, app: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        self.seen.lock().unwrap().push(action.clone());
        match action {
            StepAction::Call { name, args } if WindowCalls::<FakeWindows>::handles(name) => {
                self.windows.call(name, app, args)
            }
            _ => Ok(()),
        }
    }
}

struct Rig {
    sink: Arc<Sink>,
    source: Arc<Counting>,
    confirmer: Arc<AutoConfirmer>,
    exec: Executor,
}

fn rig(mode: ExecMode, yes: bool, window: FakeWindow) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let source = Arc::new(Counting {
        world,
        reads: AtomicUsize::new(0),
    });
    let sink = Arc::new(Sink {
        windows: WindowCalls::new(FakeWindows::new().with_app(APP_ID, vec![window]))
            .with_timeout(Duration::from_millis(30)),
        seen: Mutex::new(Vec::new()),
    });
    let confirmer = Arc::new(AutoConfirmer::answering(yes));
    let exec = Executor::builder(
        sink.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source.clone())),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .apps(Arc::new(Apps))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build();
    Rig {
        sink,
        source,
        confirmer,
        exec,
    }
}

fn call(name: &str) -> Step {
    Step::new(StepAction::Call {
        name: name.into(),
        args: Default::default(),
    })
}

/// A routine as a careless author would write it: reversible, no risk
/// declared anywhere.
fn routine(routes: Vec<Vec<Step>>) -> Routine {
    Routine {
        id: "test.direct".into(),
        triggers: vec!["do it".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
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
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

fn run(rig: &Rig, r: &Routine) -> reflex_act::RunOutcome {
    let ctx = RunContext::new("r1", "do it", Tier::Reflex).with_app(APP_ID);
    rig.exec
        .run_routine(r, &SlotValues::new(), &ctx, &CancelToken::new())
}

#[test]
fn irreversible_calls_always_ask_even_undeclared_and_without_a_tree() {
    for name in [EMPTY_TRASH, SLEEP, WINDOW_CLOSE, "system.shut_down"] {
        let rig = rig(ExecMode::Background, false, FakeWindow::default());
        let out = run(&rig, &routine(vec![vec![call(name)]]));
        assert_eq!(rig.confirmer.calls(), 1, "{name}");
        assert!(matches!(out.status, RunStatus::NotConfirmed), "{name}");
        assert!(rig.sink.seen.lock().unwrap().is_empty(), "{name}");
        // The light path: the call step read no tree.
        assert_eq!(rig.source.reads.load(Ordering::SeqCst), 0, "{name}");
        let gate = out.steps[0].record.gate.as_ref().map(|g| g.verdict);
        assert_eq!(gate, Some(Verdict::Confirm), "{name}");
    }
    // Said yes: delivered once.
    let rig = rig(ExecMode::Background, true, FakeWindow::default());
    let out = run(&rig, &routine(vec![vec![call(EMPTY_TRASH)]]));
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(rig.sink.seen.lock().unwrap().len(), 1);
}

#[test]
fn a_dry_run_gates_them_and_asks_nothing() {
    let rig = rig(ExecMode::DryRun, true, FakeWindow::default());
    let out = run(&rig, &routine(vec![vec![call(EMPTY_TRASH)]]));
    assert!(matches!(out.status, RunStatus::DryRun));
    let gate = out.steps[0].record.gate.as_ref().map(|g| g.verdict);
    assert_eq!(gate, Some(Verdict::Confirm));
    assert_eq!(rig.confirmer.calls(), 0);
    assert!(rig.sink.seen.lock().unwrap().is_empty());
}

#[test]
fn a_step_before_an_irreversible_call_is_not_skipped_and_both_are_gated() {
    // "fixture is frontmost" already holds: alone, this step would be
    // skipped. Before the trash it runs, gated.
    let front = Step::new(StepAction::Launch(APP_ID.into())).expecting("frontmost(fixture)");
    let rig = rig(ExecMode::Background, true, FakeWindow::default());
    let out = run(&rig, &routine(vec![vec![front, call(EMPTY_TRASH)]]));
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(out
        .steps
        .iter()
        .all(|s| !matches!(s.status, StepStatus::Skipped)));
    assert_eq!(rig.sink.seen.lock().unwrap().len(), 2);
    assert_eq!(rig.confirmer.calls(), 1);
}

#[test]
fn a_missing_direct_window_route_falls_through_to_the_keys() {
    // No full-screen attribute: the direct route does not exist here.
    let window = FakeWindow {
        full_screen: None,
        ..FakeWindow::default()
    };
    let keys = Step::new(StepAction::Press("ctrl+cmd+f".into()));
    let rig = rig(ExecMode::Background, true, window);
    let out = run(
        &rig,
        &routine(vec![vec![call(WINDOW_FULL_SCREEN)], vec![keys]]),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(out.route.map(|r| r.index), Some(1));
    assert_eq!(out.skipped.len(), 1);
    let seen = rig.sink.seen.lock().unwrap();
    assert!(matches!(seen.last(), Some(StepAction::Press(_))));
}

#[test]
fn a_window_action_that_was_made_never_falls_through() {
    // The close was pressed and a "save changes?" sheet keeps the window:
    // the keyboard route must not close again.
    let window = FakeWindow {
        asks_to_save: true,
        ..FakeWindow::default()
    };
    let keys = Step::new(StepAction::Press("cmd+w".into()));
    let rig = rig(ExecMode::Background, true, window);
    let out = run(&rig, &routine(vec![vec![call(WINDOW_CLOSE)], vec![keys]]));
    assert!(
        matches!(out.status, RunStatus::Failed(_)),
        "{:?}",
        out.status
    );
    let seen = rig.sink.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(rig.confirmer.calls(), 1);
}

#[test]
fn a_plan_step_calling_the_trash_is_confirmed_too() {
    let rig = rig(ExecMode::Background, false, FakeWindow::default());
    let ctx = RunContext::new("p1", "empty the trash", Tier::Plan).with_app(APP_ID);
    let out = rig.exec.run_step(
        &call(EMPTY_TRASH),
        &SlotValues::new(),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert_eq!(out.status, StepStatus::NotConfirmed);
    assert_eq!(rig.confirmer.calls(), 1);
    assert!(rig.sink.seen.lock().unwrap().is_empty());
}
