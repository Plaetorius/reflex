//! Tests event-driven checking against the headless fixture.

use fixture_app::{app_id, FixtureWorld};

use reflex_ax::EventChecker;
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, CancelToken, CheckOutcome, Checker, InputSink,
    Predicate, StepAction,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc::Receiver, Arc};
use std::thread;
use std::time::{Duration, Instant};

fn pred(s: &str) -> Predicate {
    s.parse().unwrap()
}
fn open_maria(world: &FixtureWorld) {
    world
        .perform(
            Some(&app_id()),
            &StepAction::Open("reflexfixture://user?id=U3".into()),
            false,
        )
        .unwrap();
}

#[test]
fn waits_for_events_and_returns_final_tree() {
    let world = Arc::new(FixtureWorld::new());
    let checker = EventChecker::new(world.clone());
    let cancel = CancelToken::new();
    assert!(
        matches!(checker.wait_for(&app_id(), &pred("window.title contains Fixture"), Duration::from_secs(1), &cancel), CheckOutcome::Passed { app_response, .. } if app_response.is_zero())
    );
    let w = world.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        open_maria(&w);
    });
    let (outcome, tree) = checker.wait_for_with_tree(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(2),
        &cancel,
    );
    assert!(matches!(outcome, CheckOutcome::Passed { .. }));
    assert!(tree.unwrap().window_title.unwrap().contains("Maria"));
}

#[test]
fn delayed_response_time_is_separate_from_feedback_time() {
    let world = Arc::new(FixtureWorld::new());
    world.set_response_delay(Duration::from_millis(150));
    let checker = EventChecker::new(world.clone());
    let w = world.clone();
    let action = thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        open_maria(&w);
    });
    let outcome = checker.wait_for(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(2),
        &CancelToken::new(),
    );
    action.join().unwrap();
    assert!(
        matches!(outcome, CheckOutcome::Passed { app_response, feedback } if app_response >= Duration::from_millis(140) && feedback < Duration::from_millis(50))
    );
}

#[test]
fn timeout_cancel_and_source_errors() {
    let world = Arc::new(FixtureWorld::new());
    let checker = EventChecker::new(world.clone());
    let start = Instant::now();
    let out = checker.wait_for(
        &app_id(),
        &pred("window.title contains absent"),
        Duration::from_millis(200),
        &CancelToken::new(),
    );
    assert_eq!(out, CheckOutcome::TimedOut);
    assert!(start.elapsed() >= Duration::from_millis(200));
    assert!(start.elapsed() < Duration::from_secs(1));
    let token = CancelToken::new();
    let cancel = token.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let start = Instant::now();
    assert_eq!(
        checker.wait_for(
            &app_id(),
            &pred("window.title contains absent"),
            Duration::from_secs(5),
            &token
        ),
        CheckOutcome::Cancelled
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    world.set_trusted(false);
    assert_eq!(
        checker.wait_for(
            &app_id(),
            &pred("exists(role=Application)"),
            Duration::from_secs(1),
            &CancelToken::new()
        ),
        CheckOutcome::Error(AxError::NotTrusted)
    );
    world.set_trusted(true);
    let missing = AppId::from("unknown");
    assert!(matches!(
        checker.wait_for(
            &missing,
            &pred("exists(role=Application)"),
            Duration::from_secs(1),
            &CancelToken::new()
        ),
        CheckOutcome::Error(AxError::AppNotFound(_))
    ));
}

#[test]
fn unrelated_change_does_not_finish_wait_and_idle_wait_does_not_poll() {
    let world = Arc::new(FixtureWorld::new());
    let checker = EventChecker::new(world.clone());
    let w = world.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        w.perform(
            Some(&app_id()),
            &StepAction::AxPress(reflex_types::Selector::id("mute")),
            false,
        )
        .unwrap();
        thread::sleep(Duration::from_millis(50));
        open_maria(&w);
    });
    assert!(matches!(
        checker.wait_for(
            &app_id(),
            &pred("window.title contains Maria"),
            Duration::from_secs(1),
            &CancelToken::new()
        ),
        CheckOutcome::Passed { .. }
    ));
    struct Counting(Arc<FixtureWorld>, AtomicUsize);
    impl AxSource for Counting {
        fn trusted(&self) -> bool {
            self.0.trusted()
        }
        fn frontmost(&self) -> Result<AppId, AxError> {
            self.0.frontmost()
        }
        fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.snapshot(app)
        }
        fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
            self.0.subscribe(app)
        }
    }
    let source = Arc::new(Counting(Arc::new(FixtureWorld::new()), AtomicUsize::new(0)));
    let c = EventChecker::new(source.clone());
    assert_eq!(
        c.wait_for(
            &app_id(),
            &pred("window.title contains absent"),
            Duration::from_millis(300),
            &CancelToken::new()
        ),
        CheckOutcome::TimedOut
    );
    assert_eq!(source.1.load(Ordering::SeqCst), 1);
}

/// The fixture, with every snapshot counted and optionally marked partial.
struct Wrapped {
    world: Arc<FixtureWorld>,
    snapshots: AtomicUsize,
    partial: bool,
}
impl Wrapped {
    fn new(partial: bool) -> Arc<Self> {
        Arc::new(Wrapped {
            world: Arc::new(FixtureWorld::new()),
            snapshots: AtomicUsize::new(0),
            partial,
        })
    }
}
impl AxSource for Wrapped {
    fn trusted(&self) -> bool {
        self.world.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        let mut tree = self.world.snapshot(app)?;
        tree.partial = self.partial;
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

#[test]
fn a_partial_tree_never_passes() {
    let source = Wrapped::new(true);
    let checker = EventChecker::new(source.clone());
    let w = source.world.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        open_maria(&w);
    });
    // True on what was read, both at the start and after the event, but the
    // tree is partial, so it is unknown and the wait runs out.
    for p in [
        "window.title contains Fixture",
        "window.title contains Maria",
    ] {
        let (outcome, tree) = checker.wait_for_with_tree(
            &app_id(),
            &pred(p),
            Duration::from_millis(250),
            &CancelToken::new(),
        );
        assert_eq!(outcome, CheckOutcome::TimedOut, "{p}");
        assert!(tree.unwrap().partial);
    }
}

/// Answers from the fixture's own tree, counting its calls.
struct Quick(Arc<FixtureWorld>, AtomicUsize);
impl reflex_ax::QuickCheck for Quick {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Some(self.0.snapshot(app).map(|t| reflex_ax::eval(p, &t)))
    }
}

#[test]
fn the_quick_path_answers_events_and_a_snapshot_records_the_pass() {
    let source = Wrapped::new(false);
    let quick = Arc::new(Quick(source.world.clone(), AtomicUsize::new(0)));
    let checker = EventChecker::new(source.clone()).with_quick(quick.clone());
    let w = source.world.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        w.perform(
            Some(&app_id()),
            &StepAction::AxPress(reflex_types::Selector::id("mute")),
            false,
        )
        .unwrap();
        thread::sleep(Duration::from_millis(50));
        open_maria(&w);
    });
    let (outcome, tree) = checker.wait_for_with_tree(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(2),
        &CancelToken::new(),
    );
    assert!(outcome.passed());
    assert!(tree.unwrap().window_title.unwrap().contains("Maria"));
    // One snapshot at the start and one for the record; the unrelated event
    // and the passing one were judged by the quick path.
    assert_eq!(source.snapshots.load(Ordering::SeqCst), 2);
    assert!(quick.1.load(Ordering::SeqCst) >= 2);
}
