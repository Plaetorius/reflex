//! Tests `window.minimized`, `window.full_screen` and `hidden(app)`: answered
//! by the source, never by a tree, and unknown when a read fails.

use fixture_app::{app_id, FixtureWorld};
use reflex_ax::{
    eval, explain, judge, judge_knowing, perform, perform_hide, EventChecker, FakeWindow,
    FakeWindows, RunningFacts, Truth, WindowAction, WithWindows,
};
use reflex_types::{AppId, AxSource, CancelToken, CheckOutcome, Checker, Predicate, WindowFlags};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

fn pred(s: &str) -> Predicate {
    s.parse().unwrap()
}

fn world_with(windows: Vec<FakeWindow>) -> (Arc<FakeWindows>, Arc<WithWindows<FixtureWorld>>) {
    let fake = Arc::new(FakeWindows::new().with_app(app_id(), windows));
    let source = Arc::new(WithWindows::new(
        Arc::new(FixtureWorld::new()),
        fake.clone(),
    ));
    (fake, source)
}

#[test]
fn a_tree_alone_never_proves_them() {
    let (_, source) = world_with(vec![FakeWindow::default()]);
    let tree = source.snapshot(&app_id()).unwrap();
    for p in ["window.minimized", "window.full_screen", "hidden(fixture)"] {
        let p = pred(p);
        assert!(!eval(&p, &tree), "{p}");
        assert_eq!(judge(&p, &tree), Truth::Unknown, "{p}");
        assert_eq!(
            judge(&Predicate::Not(Box::new(p.clone())), &tree),
            Truth::Unknown
        );
        assert!(explain(&p, &tree).contains("cannot tell"), "{p}");
    }
}

#[test]
fn facts_decide_and_a_failed_read_stays_unknown() {
    let (_, source) = world_with(vec![FakeWindow::default()]);
    let tree = source.snapshot(&app_id()).unwrap();
    let app = app_id();
    let mut facts = RunningFacts::default();
    facts.set_window(
        app.clone(),
        Some(WindowFlags {
            minimized: Some(true),
            full_screen: None,
        }),
    );
    facts.insert_hidden(AppId::from("other"), false);
    let j = |p: &str| judge_knowing(&pred(p), &tree, &facts);
    assert_eq!(j("window.minimized"), Truth::True);
    assert_eq!(j("!window.minimized"), Truth::False);
    // The flag was not read: unknown, plain or negated.
    assert_eq!(j("window.full_screen"), Truth::Unknown);
    assert_eq!(j("!window.full_screen"), Truth::Unknown);
    assert_eq!(j("hidden(other)"), Truth::False);
    assert_eq!(j("!hidden(OTHER)"), Truth::True);
    assert_eq!(j("hidden(unasked)"), Truth::Unknown);
    // Window flags recorded for another app say nothing about this one.
    let mut elsewhere = RunningFacts::default();
    elsewhere.set_window(AppId::from("other"), None);
    assert_eq!(
        judge_knowing(&pred("window.minimized"), &tree, &elsewhere),
        Truth::Unknown
    );
    // An app read as having no window: nothing is minimized.
    let mut none = RunningFacts::default();
    none.set_window(app.clone(), None);
    assert_eq!(
        judge_knowing(
            &pred("!window.minimized && !window.full_screen"),
            &tree,
            &none
        ),
        Truth::True
    );
}

#[test]
fn ask_about_reads_only_what_the_predicate_names() {
    let (_, source) = world_with(vec![FakeWindow::default()]);
    let app = app_id();
    let facts = RunningFacts::ask_about(&app, &pred("exists(id=search)"), source.as_ref());
    assert_eq!(facts.window(&app), None);
    let facts = RunningFacts::ask_about(&app, &pred("!window.full_screen"), source.as_ref());
    assert_eq!(
        facts.window(&app),
        Some(Some(WindowFlags {
            minimized: Some(false),
            full_screen: Some(false),
        }))
    );
    // `ask` has no app to read a window for.
    assert_eq!(
        RunningFacts::ask(&pred("window.minimized"), source.as_ref()).window(&app),
        None
    );
    let facts = RunningFacts::ask(&pred("hidden(fixture) || hidden(nobody)"), source.as_ref());
    assert_eq!(facts.hidden(&app), Some(false));
    assert_eq!(facts.hidden(&AppId::from("nobody")), None);
}

#[test]
fn the_checker_follows_a_minimize_and_a_hide() {
    let (fake, source) = world_with(vec![FakeWindow::default()]);
    let checker = EventChecker::new(source.clone()).with_rereads(vec![Duration::from_millis(30)]);
    let wait = |p: &str, ms: u64| {
        checker.wait_for(
            &app_id(),
            &pred(p),
            Duration::from_millis(ms),
            &CancelToken::new(),
        )
    };
    assert!(wait("!window.minimized && !hidden(fixture)", 500).passed());
    assert_eq!(wait("window.minimized", 80), CheckOutcome::TimedOut);

    let (_tx, rx) = mpsc::channel();
    perform(
        &*fake,
        &app_id(),
        WindowAction::Minimize,
        &rx,
        Duration::ZERO,
    )
    .unwrap();
    // The only window is minimized: it is still the front window read.
    assert!(wait("window.minimized", 500).passed());

    perform_hide(&*fake, &app_id(), true, &rx, Duration::ZERO).unwrap();
    assert!(wait("hidden(fixture)", 500).passed());
    // The app stops reporting `AXHidden`: unknown, so neither form passes.
    fake.set_hidden_flag(&app_id(), None);
    assert_eq!(wait("hidden(fixture)", 80), CheckOutcome::TimedOut);
    assert_eq!(wait("!hidden(fixture)", 80), CheckOutcome::TimedOut);
}

#[test]
fn the_checker_never_passes_an_unreadable_flag() {
    let unreadable = FakeWindow {
        full_screen: None,
        ..FakeWindow::default()
    };
    let (_, source) = world_with(vec![unreadable]);
    let checker = EventChecker::new(source).with_rereads(vec![]);
    for p in ["window.full_screen", "!window.full_screen"] {
        let out = checker.wait_for(
            &app_id(),
            &pred(p),
            Duration::from_millis(60),
            &CancelToken::new(),
        );
        assert_eq!(out, CheckOutcome::TimedOut, "{p}");
    }
    // No window at all is a fact: nothing is in full screen.
    let (_, source) = world_with(vec![]);
    let checker = EventChecker::new(source).with_rereads(vec![]);
    assert!(checker
        .wait_for(
            &app_id(),
            &pred("!window.full_screen"),
            Duration::from_millis(200),
            &CancelToken::new(),
        )
        .passed());
}
