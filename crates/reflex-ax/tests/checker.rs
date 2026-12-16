//! Tests event-driven checking against the headless fixture.

use fixture_app::{app_id, FixtureWorld};

use reflex_ax::EventChecker;
use reflex_types::{
    AppId, AxError, AxEvent, AxNode, AxSource, AxTree, CancelToken, CheckOutcome, Checker,
    InputSink, Predicate, StepAction,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc::Receiver, Arc};
use std::thread;
use std::time::{Duration, Instant};

fn pred(s: &str) -> Predicate {
    s.parse().unwrap()
}
/// Waits until `cond` holds, checking every millisecond: a test's way to
/// order its threads by state instead of by sleeping a guessed time.
fn until(cond: impl Fn() -> bool) {
    let give_up = Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(Instant::now() < give_up, "the condition never held");
        thread::sleep(Duration::from_millis(1));
    }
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
        until(|| w.subscriber_count() > 0);
        open_maria(&w);
    });
    let (outcome, tree) = checker.wait_for_with_tree(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(30),
        &cancel,
    );
    assert!(matches!(outcome, CheckOutcome::Passed { .. }));
    assert!(tree.unwrap().window_title.unwrap().contains("Maria"));
}

/// The fixture, acting (opening Maria) as soon as a wait subscribes: the
/// action then always falls inside the wait, after its start.
struct ActsOnSubscribe(Arc<FixtureWorld>);
impl AxSource for ActsOnSubscribe {
    fn trusted(&self) -> bool {
        self.0.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.0.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.0.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        let rx = self.0.subscribe(app);
        open_maria(&self.0);
        rx
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.0.running(app)
    }
}

#[test]
fn delayed_response_time_is_separate_from_feedback_time() {
    let world = Arc::new(FixtureWorld::new());
    let delay = Duration::from_millis(150);
    world.set_response_delay(delay);
    let checker = EventChecker::new(Arc::new(ActsOnSubscribe(world)));
    let start = Instant::now();
    let outcome = checker.wait_for(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(30),
        &CancelToken::new(),
    );
    let took = start.elapsed();
    let CheckOutcome::Passed {
        app_response,
        feedback,
    } = outcome
    else {
        panic!("expected a pass, got {outcome:?}");
    };
    // The change lands `delay` after the action, which the wait started
    // before: the app's response holds the whole delay.
    assert!(app_response >= delay, "{app_response:?}");
    // The feedback counts from the change, not from the start: the two add
    // up to no more than the whole wait. Counted from the start, the
    // feedback alone would be about `took`, and the sum `delay` more.
    assert!(
        app_response + feedback <= took,
        "{app_response:?} + {feedback:?} > {took:?}"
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
    // Cancelled while it waits: once it has subscribed. A wait that missed
    // the token would end at its deadline as `TimedOut`.
    let token = CancelToken::new();
    let cancel = token.clone();
    let w = world.clone();
    thread::spawn(move || {
        until(|| w.subscriber_count() > 0);
        cancel.cancel();
    });
    assert_eq!(
        checker.wait_for(
            &app_id(),
            &pred("window.title contains absent"),
            Duration::from_secs(60),
            &token
        ),
        CheckOutcome::Cancelled
    );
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
        until(|| w.subscriber_count() > 0);
        w.perform(
            Some(&app_id()),
            &StepAction::AxPress(reflex_types::Selector::id("mute")),
            false,
        )
        .unwrap();
        open_maria(&w);
    });
    assert!(matches!(
        checker.wait_for(
            &app_id(),
            &pred("window.title contains Maria"),
            Duration::from_secs(30),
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
        fn running(&self, app: &AppId) -> Result<bool, AxError> {
            self.0.running(app)
        }
    }
    let source = Arc::new(Counting(Arc::new(FixtureWorld::new()), AtomicUsize::new(0)));
    // Re-reads off: with no event the tree is read once.
    let c = EventChecker::new(source.clone()).with_rereads(Vec::new());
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
    /// Leave the focused node's value unread, as after a failed read.
    unread_focus: bool,
}
impl Wrapped {
    fn new(partial: bool) -> Arc<Self> {
        Arc::new(Wrapped {
            world: Arc::new(FixtureWorld::new()),
            snapshots: AtomicUsize::new(0),
            partial,
            unread_focus: false,
        })
    }
}

/// Clears the value of the focused node.
fn unread(node: &mut AxNode) {
    if node.focused {
        node.value = None;
    }
    node.children.iter_mut().for_each(unread);
}
impl AxSource for Wrapped {
    fn trusted(&self) -> bool {
        self.world.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        // Counted once read, so a change made after the count is seen
        // only by a later read.
        let tree = self.world.snapshot(app);
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        let mut tree = tree?;
        tree.partial = self.partial;
        if self.partial {
            // Cut at the root, as a walk records it.
            tree.cuts = vec![vec![]];
        }
        if self.unread_focus {
            unread(&mut tree.root);
        }
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.world.running(app)
    }
}

#[test]
fn a_partial_tree_passes_what_it_proves_and_nothing_else() {
    let source = Wrapped::new(true);
    let checker = EventChecker::new(source.clone()).with_rereads(Vec::new());
    let s = source.clone();
    let opener = thread::spawn(move || {
        // After the first wait's read, which passes, and the second's.
        until(|| s.snapshots.load(Ordering::SeqCst) >= 2);
        open_maria(&s.world);
    });
    // Shown by nodes present: passes, both at the start and after an event.
    for p in [
        "window.title contains Fixture",
        "window.title contains Maria",
    ] {
        let outcome = checker.wait_for(
            &app_id(),
            &pred(p),
            Duration::from_secs(30),
            &CancelToken::new(),
        );
        assert!(outcome.passed(), "{p}: {outcome:?}");
    }
    opener.join().unwrap();
    // Absence and counts are unknown on a partial tree: the wait runs out.
    for p in ["!exists(id=nothing-here)", "count(role=Button) > 99"] {
        let (outcome, tree) = checker.wait_for_with_tree(
            &app_id(),
            &pred(p),
            Duration::from_millis(150),
            &CancelToken::new(),
        );
        assert_eq!(outcome, CheckOutcome::TimedOut, "{p}");
        assert!(tree.unwrap().partial);
    }
}

#[test]
fn a_negation_decided_by_a_read_value_passes_at_the_event_on_a_partial_tree() {
    // The Notes shape: focus on a field whose value was read and does not
    // hold the text. On a partial tree that is decided, not unknown.
    let source = Wrapped::new(true);
    let checker = EventChecker::new(source.clone()).with_rereads(Vec::new());
    let s = source.clone();
    thread::spawn(move || {
        until(|| s.snapshots.load(Ordering::SeqCst) >= 1);
        open_maria(&s.world);
    });
    let p = pred("focused(id=message) && !(focused.value contains \"Reflex trial\")");
    // At the event's read: the deadline ends a wait as a timeout, never a
    // pass, and there are no re-reads.
    let outcome = checker.wait_for(&app_id(), &p, Duration::from_secs(60), &CancelToken::new());
    assert!(outcome.passed(), "{outcome:?}");
    assert_eq!(source.snapshots.load(Ordering::SeqCst), 2);
}

#[test]
fn unknown_at_the_timeout_is_a_timeout_not_a_pass() {
    // The same check with the focused value unread: unknown throughout,
    // though plain `eval` would call it true (an unread value looks empty).
    let source = Arc::new(Wrapped {
        world: Arc::new(FixtureWorld::new()),
        snapshots: AtomicUsize::new(0),
        partial: true,
        unread_focus: true,
    });
    open_maria(&source.world);
    let p = pred("focused(id=message) && !(focused.value contains \"Reflex trial\")");
    let (outcome, tree) = checker_for(&source).wait_for_with_tree(
        &app_id(),
        &p,
        Duration::from_millis(500),
        &CancelToken::new(),
    );
    let tree = tree.unwrap();
    assert!(reflex_ax::eval(&p, &tree), "plain eval says true here");
    assert_eq!(reflex_ax::judge(&p, &tree), reflex_ax::Truth::Unknown);
    assert_eq!(outcome, CheckOutcome::TimedOut);
}

fn checker_for(source: &Arc<Wrapped>) -> EventChecker<Wrapped> {
    EventChecker::new(source.clone())
}

/// The fixture with a subscription that never delivers: an app that posts
/// no notification for a change.
struct Silent {
    world: Arc<FixtureWorld>,
    snapshots: AtomicUsize,
    senders: std::sync::Mutex<Vec<std::sync::mpsc::Sender<AxEvent>>>,
    /// Open Maria right after the next snapshot is read.
    open_after_read: std::sync::atomic::AtomicBool,
}
impl AxSource for Silent {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        let tree = self.world.snapshot(app);
        if self.open_after_read.swap(false, Ordering::SeqCst) {
            open_maria(&self.world);
        }
        tree
    }
    fn subscribe(&self, _app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.senders.lock().unwrap().push(tx);
        Ok(rx)
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.world.running(app)
    }
}

#[test]
fn without_notifications_a_true_state_passes_at_the_next_reread() {
    let source = Arc::new(Silent {
        world: Arc::new(FixtureWorld::new()),
        snapshots: AtomicUsize::new(0),
        senders: std::sync::Mutex::new(Vec::new()),
        open_after_read: true.into(),
    });
    let checker = EventChecker::new(source.clone());
    // The change lands right after the first read, with no event.
    let outcome = checker.wait_for(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(60),
        &CancelToken::new(),
    );
    let CheckOutcome::Passed { app_response, .. } = outcome else {
        panic!("expected a pass, got {outcome:?}");
    };
    // The first re-read made, at 150 ms or later, sees it: not the
    // deadline, which ends a wait as a timeout.
    assert!(
        app_response >= Duration::from_millis(150),
        "{app_response:?}"
    );
    assert_eq!(source.snapshots.load(Ordering::SeqCst), 2);

    // Never true: the start, then at most the three re-reads, however
    // long. (A thread stalled past a mark wakes once for the marks passed,
    // so fewer is possible.)
    source.snapshots.store(0, Ordering::SeqCst);
    let outcome = checker.wait_for(
        &app_id(),
        &pred("window.title contains absent"),
        Duration::from_millis(1300),
        &CancelToken::new(),
    );
    assert_eq!(outcome, CheckOutcome::TimedOut);
    let reads = source.snapshots.load(Ordering::SeqCst);
    assert!((1..=4).contains(&reads), "{reads}");
}

/// Answers from the fixture's own tree, counting its calls.
struct Quick(Arc<FixtureWorld>, AtomicUsize);
impl reflex_ax::QuickCheck for Quick {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        // Counted once read, as `Wrapped` counts.
        let answer = self.0.snapshot(app).map(|t| reflex_ax::eval(p, &t));
        self.1.fetch_add(1, Ordering::SeqCst);
        Some(answer)
    }
}

#[test]
fn the_quick_path_answers_events_and_a_snapshot_records_the_pass() {
    let source = Wrapped::new(false);
    let quick = Arc::new(Quick(source.world.clone(), AtomicUsize::new(0)));
    let checker = EventChecker::new(source.clone())
        .with_quick(quick.clone())
        .with_rereads(Vec::new());
    let (s, q) = (source.clone(), quick.clone());
    thread::spawn(move || {
        // After the first read, an unrelated change; once that was judged,
        // the passing one.
        until(|| s.snapshots.load(Ordering::SeqCst) >= 1);
        s.world
            .perform(
                Some(&app_id()),
                &StepAction::AxPress(reflex_types::Selector::id("mute")),
                false,
            )
            .unwrap();
        until(|| q.1.load(Ordering::SeqCst) >= 1);
        open_maria(&s.world);
    });
    let (outcome, tree) = checker.wait_for_with_tree(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(60),
        &CancelToken::new(),
    );
    assert!(outcome.passed());
    assert!(tree.unwrap().window_title.unwrap().contains("Maria"));
    // One snapshot at the start and one for the record; the unrelated event
    // and the passing one were judged by the quick path.
    assert_eq!(source.snapshots.load(Ordering::SeqCst), 2);
    assert!(quick.1.load(Ordering::SeqCst) >= 2);
}

#[test]
fn wait_for_reads_no_snapshot_when_the_quick_path_answers() {
    let source = Wrapped::new(false);
    let quick = Arc::new(Quick(source.world.clone(), AtomicUsize::new(0)));
    let checker = EventChecker::new(source.clone())
        .with_quick(quick.clone())
        .with_rereads(Vec::new());
    let (w, q) = (source.world.clone(), quick.clone());
    thread::spawn(move || {
        until(|| q.1.load(Ordering::SeqCst) >= 1);
        open_maria(&w);
    });
    let outcome = checker.wait_for(
        &app_id(),
        &pred("window.title contains Maria"),
        Duration::from_secs(60),
        &CancelToken::new(),
    );
    assert!(outcome.passed());
    // The first read and the passing one were both quick: no tree is kept,
    // so none is read for the start or for the record.
    assert_eq!(source.snapshots.load(Ordering::SeqCst), 0);
    assert!(quick.1.load(Ordering::SeqCst) >= 2);
}

/// The fixture plus a process list: `running` answers for the apps in
/// `procs` (true or false), and is unknown for any other app. With
/// `start_on_ask`, every listed app is running once the list has been
/// read once: it starts right after the first read, whatever the timing.
struct Procs {
    world: Arc<FixtureWorld>,
    procs: std::sync::Mutex<Vec<(String, bool)>>,
    start_on_ask: std::sync::atomic::AtomicBool,
}
impl AxSource for Procs {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        let mut procs = self.procs.lock().unwrap();
        let answer = procs
            .iter()
            .find(|(a, _)| a == app.as_str())
            .map(|(_, b)| *b)
            .ok_or_else(|| AxError::Platform("process list not read".into()));
        if self.start_on_ask.swap(false, Ordering::SeqCst) {
            procs.iter_mut().for_each(|(_, b)| *b = true);
        }
        answer
    }
}

#[test]
fn running_is_answered_by_the_source_and_unknown_never_passes() {
    let source = Arc::new(Procs {
        world: Arc::new(FixtureWorld::new()),
        procs: std::sync::Mutex::new(vec![("other".into(), false)]),
        start_on_ask: false.into(),
    });
    let checker = EventChecker::new(source.clone()).with_rereads(vec![Duration::from_millis(60)]);
    let wait = |p: &str, ms: u64| {
        checker.wait_for(
            &app_id(),
            &pred(p),
            Duration::from_millis(ms),
            &CancelToken::new(),
        )
    };
    // Answered false: the negation passes, the plain form does not.
    assert!(wait(r#"!running("other")"#, 500).passed());
    assert_eq!(wait(r#"running("other")"#, 120), CheckOutcome::TimedOut);
    // The source cannot tell about this one: unknown, plain or negated.
    for p in [r#"running("unlisted")"#, r#"!running("unlisted")"#] {
        assert_eq!(wait(p, 120), CheckOutcome::TimedOut, "{p}");
    }
    // The checked app itself: its tree was just read, so it runs.
    assert!(wait(r#"running("fixture")"#, 500).passed());
    // The app starts while the check waits, right after the first read:
    // seen at a re-read. A re-read is skipped when a read started less than
    // 50 ms before it was due, so on a slow machine the first read may
    // stand in for the one at 60 ms (it once did, on CI, when that was the
    // only one and the start came from a sleeping thread); the one at
    // 300 ms is then due with no read in the 50 ms before it.
    source.start_on_ask.store(true, Ordering::SeqCst);
    let checker = EventChecker::new(source.clone())
        .with_rereads(vec![Duration::from_millis(60), Duration::from_millis(300)]);
    let outcome = checker.wait_for(
        &app_id(),
        &pred(r#"running("other")"#),
        Duration::from_secs(2),
        &CancelToken::new(),
    );
    match outcome {
        CheckOutcome::Passed { app_response, .. } => {
            // Not at the first read: the app was not running then.
            assert!(
                app_response >= Duration::from_millis(60),
                "{app_response:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}
