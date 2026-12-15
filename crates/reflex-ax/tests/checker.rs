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
