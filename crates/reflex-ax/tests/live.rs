//! Live tests of `MacAx` and `EventChecker` against the native fixture app.
//!
//! Ignored by default. Run them on purpose, one at a time:
//!
//! ```text
//! CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax --test live -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! They need the Accessibility permission for the app hosting the shell.
//!
//! Isolation from other packages' live tests matters here. Each package
//! builds its own copy of `Fixture.app`, and every copy has the bundle id
//! `dev.reflex.fixture` and the `reflexfixture` scheme. So these tests:
//! - launch their own copy as a new instance (`open -n`) and pin `MacAx` to
//!   that process (`MacAx::pin_process`), never "the first fixture
//!   running";
//! - send every deep link to that copy (`open -a <bundle> <url>`), since a
//!   bare `open reflexfixture://...` lets LaunchServices pick any copy and
//!   may launch a second instance;
//! - quit only the process they launched, never `pkill -x fixture-app`;
//! - check after each step that their process is still alive, and say so
//!   plainly when something else killed it.
//!
//! No other app is launched, read or sent anything.

#![cfg(target_os = "macos")]

use fixture_app::{app_id, ids, titles, REACTION_CELLS};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
use reflex_ax::{eval, CutReason, EventChecker, MacAx, MacAxConfig, Truth};
use reflex_types::{
    now_unix_ms, AxError as RxError, AxEventKind, AxNode, AxSource, AxTree, CancelToken,
    CheckOutcome, Checker, Predicate, Selector,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Serializes the tests: each launches and quits its own fixture.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// Builds this package's copy of the bundle once per run.
fn bundle() -> &'static Path {
    static BUNDLE: OnceLock<PathBuf> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let ws = workspace();
        let out = ws.join("target/reflex-ax/fixture-bundle");
        let status = Command::new(ws.join("crates/fixture-app/scripts/bundle.sh"))
            .arg(&out)
            .env(
                "CARGO_TARGET_DIR",
                ws.join("target/reflex-ax/fixture-build"),
            )
            .status()
            .expect("run bundle.sh");
        assert!(status.success(), "bundle.sh failed");
        out.join("Fixture.app")
    })
}

fn require_accessibility() {
    assert!(
        MacAx::new().trusted(),
        "Accessibility permission is not granted to the process running the tests; grant it in \
         System Settings > Privacy & Security > Accessibility to the app hosting this shell (the \
         terminal or IDE that launched cargo), then re-run with --ignored."
    );
}

fn pids_of(exe: &Path) -> Vec<i32> {
    let out = Command::new("pgrep")
        .arg("-f")
        .arg(exe)
        .output()
        .expect("run pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 sends nothing; it only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// This package's fixture instance. Dropping it quits that process only.
struct Fixture {
    app: PathBuf,
    pid: i32,
    ax: Arc<MacAx>,
}

impl Fixture {
    fn start() -> Fixture {
        require_accessibility();
        let app = bundle().to_owned();
        let exe = app.join("Contents/MacOS/fixture-app");
        // A leftover instance of this same copy, from an aborted run.
        for pid in pids_of(&exe) {
            // SAFETY: plain kill(2) on a process of our own bundle copy.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        let status = Command::new("open")
            .arg("-n")
            .arg(&app)
            .status()
            .expect("run open");
        assert!(status.success(), "could not launch {}", app.display());
        let deadline = Instant::now() + Duration::from_secs(15);
        let pid = loop {
            if let Some(pid) = pids_of(&exe).into_iter().max() {
                break pid;
            }
            assert!(Instant::now() < deadline, "the fixture did not start");
            thread::sleep(Duration::from_millis(50));
        };
        let ax = Arc::new(MacAx::new());
        ax.pin_process(app_id(), pid);
        let fixture = Fixture { app, pid, ax };
        // Setup may poll for the window: the app needs a moment to build it.
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            fixture.check_alive();
            if fixture
                .ax
                .snapshot(&app_id())
                .is_ok_and(|t| t.root.find(&Selector::id(ids::SEARCH)).is_some())
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the fixture window did not appear"
            );
            thread::sleep(Duration::from_millis(100));
        }
        fixture.open_url("reflexfixture://reset");
        fixture.wait_title_is("Fixture");
        fixture
    }

    fn check_alive(&self) {
        assert!(
            alive(self.pid),
            "fixture process {} was killed by something else (another package's live test \
             running `pkill -x fixture-app`?)",
            self.pid
        );
    }

    /// Sends a deep link to this copy of the fixture.
    fn open_url(&self, url: &str) {
        self.check_alive();
        assert!(open_in(&self.app, url), "could not open {url}");
    }

    fn snapshot(&self) -> AxTree {
        self.check_alive();
        self.ax.snapshot(&app_id()).expect("snapshot")
    }

    fn wait_title_is(&self, title: &str) {
        let p: Predicate = format!("window.title == {title:?}").parse().unwrap();
        let outcome = EventChecker::new(self.ax.clone()).wait_for(
            &app_id(),
            &p,
            Duration::from_secs(5),
            &CancelToken::new(),
        );
        self.check_alive();
        assert!(
            outcome.passed(),
            "window title never became {title:?}: {outcome:?}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // SAFETY: plain kill(2) on the process this test launched.
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
    }
}

/// `open -g -a <bundle> <url>`: the URL goes to that bundle copy, in the
/// background.
fn open_in(app: &Path, url: &str) -> bool {
    Command::new("open")
        .arg("-g")
        .arg("-a")
        .arg(app)
        .arg(url)
        .status()
        .expect("run open")
        .success()
}

fn node<'a>(tree: &'a AxTree, id: &str) -> &'a AxNode {
    tree.root
        .find(&Selector::id(id))
        .unwrap_or_else(|| panic!("no element with identifier {id}"))
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

/// One attribute of an element, owned.
fn copy(el: &AXUIElement, attr: &CFString) -> Option<CFRetained<CFType>> {
    let mut out: *const CFType = ptr::null();
    // SAFETY: `out` is a live local the call writes into; on success the
    // value follows the Copy rule and is owned once by `CFRetained`.
    let err = unsafe { el.copy_attribute_value(attr, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: as above, one +1 reference taken over exactly once.
    NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// Puts text into the password field through the accessibility API, so the
/// test needs no input permission. Only the fixture process is touched.
fn type_password_through_ax(pid: i32, secret: &str) {
    set_value_through_ax(pid, ids::PASSWORD, secret);
}

/// Sets the value of the fixture element with identifier `id` through the
/// accessibility API. Only the fixture process is touched.
fn set_value_through_ax(pid: i32, target: &str, value: &str) {
    // SAFETY: AXUIElementCreateApplication follows the Create rule; the
    // element is released by `CFRetained` at the end of this function.
    let root = unsafe { AXUIElement::new_application(pid) };
    let id_attr = CFString::from_static_str("AXIdentifier");
    let children_attr = CFString::from_static_str("AXChildren");
    let mut pending = vec![root];
    while let Some(el) = pending.pop() {
        let id =
            copy(&el, &id_attr).and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()));
        if id.as_deref() == Some(target) {
            let text = CFString::from_str(value);
            // SAFETY: `el` and `text` are valid; AXValue of a text field
            // takes a CFString.
            let err = unsafe {
                el.set_attribute_value(&CFString::from_static_str("AXValue"), text.as_ref())
            };
            assert_eq!(err, AXError::Success, "could not set the value of {target}");
            return;
        }
        if let Some(children) = copy(&el, &children_attr).and_then(|v| v.downcast::<CFArray>().ok())
        {
            // SAFETY: AXChildren is an array of AXUIElements, which are CF
            // objects; each item is still checked by `downcast`.
            let children: CFRetained<CFArray<CFType>> =
                unsafe { CFRetained::cast_unchecked(children) };
            pending.extend(
                children
                    .iter()
                    .filter_map(|c| c.downcast::<AXUIElement>().ok()),
            );
        }
    }
    panic!("{target} not found through accessibility");
}

#[test]
#[ignore]
fn snapshot_follows_the_fixture_contract() {
    let _serial = serial();
    let fx = Fixture::start();
    let before = now_unix_ms();
    let tree = fx.snapshot();
    let after = now_unix_ms();

    assert_eq!(tree.app, app_id());
    assert_eq!(
        tree.pid,
        Some(fx.pid),
        "the tree names the process it was read from"
    );
    assert!(!tree.partial, "nothing was cut from the fixture's tree");
    assert!(tree.cuts.is_empty(), "a complete tree has no cut paths");
    assert_eq!(fx.ax.resolve_pid(&app_id()).unwrap(), fx.pid);
    let (_, cuts) = fx.ax.snapshot_with_cuts(&app_id()).unwrap();
    assert!(cuts.is_empty(), "unexpected cuts: {cuts:?}");
    assert_eq!(tree.root.role, "Application");
    assert_eq!(tree.window_title.as_deref(), Some("Fixture"));
    assert!(
        (before..=after).contains(&tree.captured_unix_ms),
        "captured_unix_ms {} not within the call ({before}..={after})",
        tree.captured_unix_ms
    );

    // (identifier, role, title, enabled)
    let contract: [(&str, &str, Option<&str>, bool); 13] = [
        (ids::WINDOW, "Window", Some("Fixture"), true),
        (ids::SEARCH, "TextField", Some("Search"), true),
        (ids::RESULTS, "List", None, true),
        (ids::MESSAGE, "TextField", Some("Message"), false),
        (ids::SEND, "Button", Some(titles::SEND), false),
        (ids::TRANSCRIPT, "List", None, true),
        (ids::DELETE, "Button", Some(titles::DELETE), true),
        (ids::CANCEL, "Button", Some(titles::CANCEL), true),
        (ids::PASSWORD, "TextField", Some("Password"), true),
        (ids::MUTE, "CheckBox", Some(titles::MUTE), true),
        (ids::STATUS, "StaticText", None, true),
        (ids::REACTION, "Group", None, true),
        (ids::REACTION_COUNT, "StaticText", None, true),
    ];
    for (id, role, title, enabled) in contract {
        let n = node(&tree, id);
        assert_eq!(n.role, role, "role of {id}");
        if let Some(title) = title {
            assert_eq!(n.title.as_deref(), Some(title), "title of {id}");
        }
        assert_eq!(n.enabled, enabled, "enabled of {id}");
    }
    // The twelve contract elements other than the window sit directly in it.
    let window = node(&tree, ids::WINDOW);
    for (id, ..) in &contract[1..] {
        assert!(
            window
                .children
                .iter()
                .any(|c| c.identifier.as_deref() == Some(*id)),
            "{id} is not a direct child of the window"
        );
    }
    assert!(node(&tree, ids::SEARCH).focused, "search starts focused");
    assert_eq!(node(&tree, ids::MUTE).value.as_deref(), Some("0"));
    assert_eq!(node(&tree, ids::STATUS).value.as_deref(), Some("Ready"));
    assert_eq!(node(&tree, ids::REACTION_COUNT).value.as_deref(), Some("0"));

    // The reaction grid: nine Buttons cell-0..8 directly in the group,
    // exactly one enabled and titled Target, the rest disabled and untitled.
    let grid = node(&tree, ids::REACTION);
    assert_eq!(grid.children.len(), REACTION_CELLS);
    let mut targets = 0;
    for (i, cell) in grid.children.iter().enumerate() {
        assert_eq!(cell.role, "Button");
        assert_eq!(cell.identifier.as_deref(), Some(ids::cell(i).as_str()));
        if cell.enabled {
            targets += 1;
            assert_eq!(cell.title.as_deref(), Some(titles::TARGET));
        } else {
            assert!(
                cell.title.as_deref().unwrap_or("").is_empty(),
                "cell-{i} has a title"
            );
        }
    }
    assert_eq!(targets, 1, "exactly one reaction cell is the target");

    // A menu item's state is its check mark, as 0 or 1.
    let mut items = 0;
    tree.root.walk(&mut |n| {
        if n.role == "MenuItem" {
            items += 1;
            assert!(
                matches!(n.value.as_deref(), Some("0" | "1")),
                "menu item value {:?}",
                n.value
            );
        }
    });
    assert!(items > 0, "no menu item read");

    // The Apple menu is the system's: only its title is kept.
    let menu_bar = tree
        .root
        .find(&Selector::role("MenuBar"))
        .expect("menu bar");
    assert!(menu_bar.children[0].children.is_empty());

    // The secure field: never a value, even with text in it.
    let password = node(&tree, ids::PASSWORD);
    assert!(password.secure);
    assert_eq!(password.value, None);
    type_password_through_ax(fx.pid, "hunter2");
    let tree = fx.snapshot();
    let password = node(&tree, ids::PASSWORD);
    assert!(password.secure);
    assert_eq!(password.value, None);
    let mut leaked = false;
    tree.root.walk(&mut |n| {
        for text in [&n.value, &n.title, &n.description].into_iter().flatten() {
            leaked |= text.contains("hunter2");
        }
    });
    assert!(!leaked, "the password text appears in the tree");
    assert!(!tree.to_text(100_000).contains("hunter2"));

    // Snapshot time, median of 30.
    let times: Vec<Duration> = (0..30)
        .map(|_| {
            let t = Instant::now();
            fx.snapshot();
            t.elapsed()
        })
        .collect();
    println!(
        "measured on the native fixture on this machine: snapshot of {} nodes, median of 30 = {:?}",
        tree.root.size(),
        median(times)
    );
}

#[test]
#[ignore]
fn events_arrive_with_timestamps() {
    let _serial = serial();
    let fx = Fixture::start();
    let events = fx.ax.subscribe(&app_id()).expect("subscribe");
    let sent = now_unix_ms();
    fx.open_url("reflexfixture://user?id=U3");
    let first = events
        .recv_timeout(Duration::from_secs(5))
        .expect("no notification within 5 s of the deep link");
    let mut all = vec![first];
    while let Ok(e) = events.recv_timeout(Duration::from_millis(300)) {
        all.push(e);
    }
    let now = now_unix_ms();
    for e in &all {
        assert_eq!(e.app, app_id());
        assert!(
            (sent..=now).contains(&e.at_unix_ms),
            "event stamped {} outside {sent}..={now}",
            e.at_unix_ms
        );
    }
    let kinds: Vec<&AxEventKind> = all.iter().map(|e| &e.kind).collect();
    assert!(
        kinds.contains(&&AxEventKind::TitleChanged),
        "no TitleChanged for the new window title: {kinds:?}"
    );
    assert!(
        kinds.contains(&&AxEventKind::FocusChanged),
        "no FocusChanged for the focused message field: {kinds:?}"
    );
    println!(
        "measured on the native fixture on this machine: {} events, first {} ms after `open` started: {kinds:?}",
        all.len(),
        all[0].at_unix_ms - sent
    );
}

#[test]
#[ignore]
fn checker_passes_after_a_deep_link() {
    let _serial = serial();
    let fx = Fixture::start();
    // Re-reads off: this measures the event path.
    let checker = EventChecker::new(fx.ax.clone()).with_rereads(Vec::new());
    let maria: Predicate = "window.title contains Maria".parse().unwrap();
    let (mut response, mut feedback) = (Vec::new(), Vec::new());
    for _ in 0..10 {
        fx.open_url("reflexfixture://reset");
        fx.wait_title_is("Fixture");
        let app = fx.app.clone();
        let link = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            open_in(&app, "reflexfixture://user?id=U3")
        });
        let outcome = checker.wait_for(
            &app_id(),
            &maria,
            Duration::from_secs(5),
            &CancelToken::new(),
        );
        assert!(link.join().unwrap(), "could not open the deep link");
        fx.check_alive();
        match outcome {
            CheckOutcome::Passed {
                app_response: r,
                feedback: f,
            } => {
                assert!(
                    r >= Duration::from_millis(100),
                    "passed before the link was sent"
                );
                response.push(r);
                feedback.push(f);
            }
            other => panic!("expected the checker to pass, got {other:?}"),
        }
    }
    let worst = feedback.iter().max().copied().unwrap();
    println!(
        "measured on the native fixture on this machine, 10 rounds: app_response median {:?} \
         (includes the 100 ms pause and the `open` command), feedback median {:?}, max {worst:?}",
        median(response),
        median(feedback)
    );
}

#[test]
#[ignore]
fn subscriptions_share_one_observer_and_end_after_the_receivers_drop() {
    let _serial = serial();
    let fx = Fixture::start();
    let first = fx.ax.subscribe(&app_id()).expect("subscribe");
    assert!(fx.ax.active_subscriptions() >= 1);
    assert_eq!(fx.ax.observer_threads(), 1, "one observer thread per app");
    // A second subscription joins the running observer: no new thread.
    let t = Instant::now();
    let second = fx.ax.subscribe(&app_id()).expect("subscribe again");
    let join = t.elapsed();
    assert_eq!(fx.ax.observer_threads(), 1);
    drop(first);
    drop(second);
    // Dropped receivers are pruned at the next notification, and the
    // observer thread ends when none is left.
    fx.open_url("reflexfixture://user?id=U1");
    let deadline = Instant::now() + Duration::from_secs(3);
    while (fx.ax.active_subscriptions() != 0 || fx.ax.observer_threads() != 0)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fx.ax.active_subscriptions(), 0);
    assert_eq!(fx.ax.observer_threads(), 0);
    println!(
        "measured on the native fixture on this machine: joining a running observer took {join:?}"
    );
}

#[test]
#[ignore]
fn a_pinned_process_that_quits_is_not_found() {
    let _serial = serial();
    let fx = Fixture::start();
    let ax = fx.ax.clone();
    let pid = fx.pid;
    drop(fx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(matches!(
        ax.snapshot(&app_id()),
        Err(RxError::AppNotFound(_))
    ));
}

/// A limit to try, the config that sets it, and the cut reason it gives.
type Case = (&'static str, MacAxConfig, fn(&CutReason) -> bool);

#[test]
#[ignore]
fn every_limit_marks_the_tree_partial_and_says_where() {
    let _serial = serial();
    let fx = Fixture::start();
    // Two search results, so the results list has rows to cap.
    set_value_through_ax(fx.pid, ids::SEARCH, "Jack");
    let deadline = Instant::now() + Duration::from_secs(3);
    while node(&fx.snapshot(), ids::RESULTS).children.len() < 2 {
        assert!(Instant::now() < deadline, "the search gave no results");
        thread::sleep(Duration::from_millis(50));
    }
    let base = MacAxConfig::default();
    let cases: [Case; 4] = [
        (
            "node cap of 5",
            MacAxConfig {
                max_nodes: 5,
                ..base
            },
            |r| matches!(r, CutReason::NodeLimit),
        ),
        (
            "depth cap of 1",
            MacAxConfig {
                max_depth: 1,
                ..base
            },
            |r| matches!(r, CutReason::DepthLimit),
        ),
        (
            "zero budget",
            MacAxConfig {
                snapshot_budget: Duration::ZERO,
                ..base
            },
            |r| matches!(r, CutReason::TimeLimit),
        ),
        (
            "row cap of 1",
            MacAxConfig {
                max_rows: 1,
                ..base
            },
            |r| matches!(r, CutReason::RowLimit),
        ),
    ];
    for (name, config, expected) in cases {
        let ax = MacAx::with_config(config);
        ax.pin_process(app_id(), fx.pid);
        let (tree, cuts) = ax.snapshot_with_cuts(&app_id()).expect(name);
        fx.check_alive();
        assert!(tree.partial, "{name}: the tree is not marked partial");
        assert_eq!(tree.pid, Some(fx.pid), "{name}");
        assert!(!cuts.is_empty(), "{name}: no cut reported");
        assert!(
            cuts.iter().any(|c| expected(&c.reason)),
            "{name}: cuts {cuts:?}"
        );
        for cut in &cuts {
            assert!(
                tree.root.at_path(&cut.path).is_some(),
                "{name}: cut path {:?} does not address a node",
                cut.path
            );
        }
        // The tree carries the same paths, each once, and they resolve.
        let mut paths: Vec<Vec<usize>> = cuts.iter().map(|c| c.path.clone()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(tree.cuts, paths, "{name}");
        assert!(tree.cut_inside(&tree.cuts[0]), "{name}");
        for p in &tree.cuts {
            assert!(tree.root.at_path(p).is_some(), "{name}: {p:?}");
        }
        // The plain snapshot carries the same flag.
        assert!(ax.snapshot(&app_id()).unwrap().partial, "{name}");
        // The focused field is read first: present under every limit but
        // the spent budget and the depth cap above it.
        if name != "zero budget" && name != "depth cap of 1" {
            assert_eq!(
                tree.root
                    .focused_node()
                    .and_then(|n| n.identifier.as_deref()),
                Some(ids::SEARCH),
                "{name}"
            );
        }
        // A partial tree passes what present nodes prove, and leaves
        // absence unknown.
        let checker = EventChecker::new(Arc::new(ax)).with_rereads(Vec::new());
        let title = checker.wait_for(
            &app_id(),
            &"window.title contains Fixture".parse().unwrap(),
            Duration::from_millis(200),
            &CancelToken::new(),
        );
        assert!(title.passed(), "{name}: {title:?}");
        let absent = checker.wait_for(
            &app_id(),
            &"!exists(id=nothing-here)".parse().unwrap(),
            Duration::from_millis(200),
            &CancelToken::new(),
        );
        assert_eq!(absent, CheckOutcome::TimedOut, "{name}");
        println!(
            "{name}: {} nodes kept, cuts {:?}",
            tree.root.size(),
            cuts.iter()
                .map(|c| (&c.path, &c.reason))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
#[ignore]
fn a_scoped_subscription_ends_its_observer_without_a_notification() {
    let _serial = serial();
    let fx = Fixture::start();
    // A reader of its own, so the fixture helpers' plain subscriptions (which
    // linger until the next notification) do not share its observer.
    let ax = MacAx::new();
    ax.pin_process(app_id(), fx.pid);
    let sub = ax.subscribe_scoped(&app_id()).expect("subscribe");
    assert_eq!(ax.observer_threads(), 1);
    // It is a receiver like any other.
    fx.open_url("reflexfixture://user?id=U3");
    sub.recv_timeout(Duration::from_secs(5))
        .expect("no event through the scoped subscription");
    // Let the burst settle, so no notification lands after the drop.
    while sub.recv_timeout(Duration::from_millis(300)).is_ok() {}
    let t = Instant::now();
    drop(sub);
    while ax.observer_threads() != 0 && t.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }
    let ended = t.elapsed();
    fx.check_alive();
    assert_eq!(
        ax.observer_threads(),
        0,
        "the observer thread is still running"
    );
    assert_eq!(ax.active_subscriptions(), 0);
    assert!(ended < Duration::from_millis(400), "ended after {ended:?}");
    println!(
        "measured on the native fixture on this machine: the observer ended {ended:?} after the \
         scoped subscription was dropped, with no notification"
    );
}

#[test]
#[ignore]
fn quick_answers_match_a_snapshot_and_feedback_is_measured() {
    let _serial = serial();
    let fx = Fixture::start();
    let predicates: Vec<Predicate> = [
        "window.title contains Maria",
        "window.title == \"Fixture\"",
        "frontmost(fixture)",
        "focused(id=message)",
        "focused(role=TextField)",
        "focused.value == \"\"",
        "!focused(id=search) && window.title contains Garcia",
        "exists(id=send)",
        "frontmost(fixture) && exists(role=Button, id=send)",
    ]
    .iter()
    .map(|s| s.parse().unwrap_or_else(|e| panic!("{s}: {e:?}")))
    .collect();
    for (state, title) in [
        ("reset", "Fixture"),
        ("user?id=U3", "Fixture - Maria Garcia"),
    ] {
        fx.open_url(&format!("reflexfixture://{state}"));
        fx.wait_title_is(title);
        thread::sleep(Duration::from_millis(200));
        let tree = fx.snapshot();
        for p in &predicates {
            let quick = fx
                .ax
                .quick_eval(&app_id(), p)
                .unwrap_or_else(|| panic!("{p} not answered quickly"))
                .unwrap_or_else(|e| panic!("{p}: {e:?}"));
            assert_eq!(quick, eval(p, &tree), "{state}: {p}");
        }
    }
    // A predicate that needs the tree is not answered quickly.
    let count: Predicate = "count(role=Button) > 0".parse().unwrap();
    assert!(fx.ax.quick_eval(&app_id(), &count).is_none());

    // Cost at rest, median of 30, per predicate.
    for p in &predicates {
        let at_rest: Vec<Duration> = (0..30)
            .map(|_| {
                let t = Instant::now();
                fx.ax.quick_eval(&app_id(), p).unwrap().unwrap();
                t.elapsed()
            })
            .collect();
        println!(
            "measured on the native fixture on this machine: quick_eval of `{p}` at rest, \
             median of 30 = {:?}",
            median(at_rest)
        );
    }
    let maria = &predicates[0];

    // Feedback after a deep link, quick path against snapshot path,
    // alternating so both see the same conditions.
    // Re-reads off: this measures the event path.
    let plain = EventChecker::new(fx.ax.clone()).with_rereads(Vec::new());
    let quick = EventChecker::new(fx.ax.clone())
        .with_quick(fx.ax.clone())
        .with_rereads(Vec::new());
    let (mut fq, mut fs) = (Vec::new(), Vec::new());
    for round in 0..20 {
        fx.open_url("reflexfixture://reset");
        fx.wait_title_is("Fixture");
        let app = fx.app.clone();
        let link = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            open_in(&app, "reflexfixture://user?id=U3")
        });
        let checker = if round % 2 == 0 { &quick } else { &plain };
        let outcome = checker.wait_for(
            &app_id(),
            maria,
            Duration::from_secs(5),
            &CancelToken::new(),
        );
        assert!(link.join().unwrap());
        fx.check_alive();
        let CheckOutcome::Passed { feedback, .. } = outcome else {
            panic!("expected a pass, got {outcome:?}");
        };
        if round % 2 == 0 {
            fq.push(feedback)
        } else {
            fs.push(feedback)
        }
    }
    println!(
        "measured on the native fixture on this machine: feedback after a deep link, 10 rounds \
         each: quick path median {:?} (max {:?}), snapshot path median {:?} (max {:?})",
        median(fq.clone()),
        fq.iter().max().unwrap(),
        median(fs.clone()),
        fs.iter().max().unwrap()
    );
}

/// `MacAx` with a subscription that never delivers: an app that posts no
/// notification for the change.
struct Muted {
    ax: Arc<MacAx>,
    keep: Mutex<Vec<std::sync::mpsc::Sender<reflex_types::AxEvent>>>,
}

impl AxSource for Muted {
    fn trusted(&self) -> bool {
        self.ax.trusted()
    }
    fn frontmost(&self) -> Result<reflex_types::AppId, RxError> {
        self.ax.frontmost()
    }
    fn snapshot(&self, app: &reflex_types::AppId) -> Result<AxTree, RxError> {
        self.ax.snapshot(app)
    }
    fn running(&self, app: &reflex_types::AppId) -> Result<bool, RxError> {
        self.ax.running(app)
    }
    fn subscribe(
        &self,
        _app: &reflex_types::AppId,
    ) -> Result<std::sync::mpsc::Receiver<reflex_types::AxEvent>, RxError> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.keep.lock().unwrap().push(tx);
        Ok(rx)
    }
}

#[test]
#[ignore]
fn without_notifications_a_check_passes_at_a_reread_not_the_timeout() {
    let _serial = serial();
    let fx = Fixture::start();
    let muted = Arc::new(Muted {
        ax: fx.ax.clone(),
        keep: Mutex::new(Vec::new()),
    });
    let checker = EventChecker::new(muted);
    let maria: Predicate = "window.title contains Maria".parse().unwrap();
    let mut passed_at = Vec::new();
    for _ in 0..5 {
        fx.open_url("reflexfixture://reset");
        fx.wait_title_is("Fixture");
        // The "action": a deep link, sent as the wait starts.
        let app = fx.app.clone();
        let link = thread::spawn(move || open_in(&app, "reflexfixture://user?id=U3"));
        let outcome = checker.wait_for(
            &app_id(),
            &maria,
            Duration::from_secs(20),
            &CancelToken::new(),
        );
        assert!(link.join().unwrap());
        fx.check_alive();
        let CheckOutcome::Passed { app_response, .. } = outcome else {
            panic!("expected a pass, got {outcome:?}");
        };
        assert!(app_response < Duration::from_secs(2), "{app_response:?}");
        passed_at.push(app_response);
    }
    println!(
        "measured on the native fixture on this machine: with no notification delivered, a deep \
         link's check passed at {:?} (median of 5; re-reads at 150 ms, 400 ms, 1 s; timeout 20 s)",
        median(passed_at.clone())
    );
}

#[test]
#[ignore]
fn element_at_acts_on_the_element_a_path_names() {
    let _serial = serial();
    let fx = Fixture::start();
    let tree = fx.snapshot();
    let path_of = |id: &str| tree.root.find_path(&Selector::id(id)).expect(id);

    // Press the mute box through its path.
    let mute = fx.ax.element_at(&tree, &path_of(ids::MUTE)).expect("mute");
    let identity = mute.identity().unwrap();
    assert_eq!(identity, reflex_ax::Identity::of(node(&tree, ids::MUTE)));
    assert!(!mute.is_secure().unwrap());
    mute.press().unwrap();
    let on: Predicate = format!("value(id={}) == 1", ids::MUTE).parse().unwrap();
    let outcome = EventChecker::new(fx.ax.clone()).wait_for(
        &app_id(),
        &on,
        Duration::from_secs(5),
        &CancelToken::new(),
    );
    assert!(outcome.passed(), "mute did not turn on: {outcome:?}");

    // Set the search field's value, focus it; the password field is secure.
    let search = fx.ax.element_at(&tree, &path_of(ids::SEARCH)).unwrap();
    search.set_value("Wei").unwrap();
    search.focus().unwrap();
    let password = fx.ax.element_at(&tree, &path_of(ids::PASSWORD)).unwrap();
    assert!(password.is_secure().unwrap());
    let found: Predicate = format!("exists(id={})", ids::result_row("U4"))
        .parse()
        .unwrap();
    let outcome = EventChecker::new(fx.ax.clone()).wait_for(
        &app_id(),
        &found,
        Duration::from_secs(5),
        &CancelToken::new(),
    );
    assert!(outcome.passed(), "search gave no result: {outcome:?}");

    // A snapshot of another process is refused; so is a path the snapshot
    // does not have.
    let mut other = tree.clone();
    other.pid = Some(fx.pid + 100_000);
    assert!(matches!(
        fx.ax.element_at(&other, &path_of(ids::MUTE)),
        Err(reflex_ax::LocateError::ProcessChanged { .. })
    ));
    assert!(matches!(
        fx.ax.element_at(&tree, &[0, 999]),
        Err(reflex_ax::LocateError::Refused(reflex_ax::Refusal::BadPath))
    ));
    fx.check_alive();
}

/// Brings `pid` (a fixture process of this test) to the front through
/// accessibility (`AXFrontmost = true`).
fn bring_forward(pid: i32) {
    // SAFETY: Create rule; released by `CFRetained` here.
    let app = unsafe { AXUIElement::new_application(pid) };
    // SAFETY: `app` is valid; `AXFrontmost` takes a CFBoolean.
    let err = unsafe {
        app.set_attribute_value(
            &CFString::from_static_str("AXFrontmost"),
            objc2_core_foundation::CFBoolean::new(true),
        )
    };
    assert_eq!(err, AXError::Success, "could not bring {pid} forward");
}

#[test]
#[ignore]
fn front_pid_follows_a_second_fixture_copy_at_once() {
    let _serial = serial();
    let fx = Fixture::start();
    // A second instance of this package's own copy.
    let exe = fx.app.join("Contents/MacOS/fixture-app");
    assert!(Command::new("open")
        .arg("-n")
        .arg(&fx.app)
        .status()
        .unwrap()
        .success());
    let deadline = Instant::now() + Duration::from_secs(15);
    let second = loop {
        if let Some(pid) = pids_of(&exe).into_iter().find(|p| *p != fx.pid) {
            break pid;
        }
        assert!(Instant::now() < deadline, "the second copy did not start");
        thread::sleep(Duration::from_millis(50));
    };
    /// Quits the second copy, ours, at the end.
    struct Quit(i32);
    impl Drop for Quit {
        fn drop(&mut self) {
            // SAFETY: plain kill(2) on the process this test launched.
            unsafe { libc::kill(self.0, libc::SIGTERM) };
        }
    }
    let _second = Quit(second);
    thread::sleep(Duration::from_millis(1500));

    let mut delays = Vec::new();
    let mut polls = Vec::new();
    for round in 0..6 {
        let target = if round % 2 == 0 { fx.pid } else { second };
        bring_forward(target);
        let t = Instant::now();
        let mut n = 0;
        loop {
            n += 1;
            if reflex_ax::front_pid() == Some(target) {
                break;
            }
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "front_pid never named {target}"
            );
            thread::sleep(Duration::from_millis(1));
        }
        delays.push(t.elapsed());
        polls.push(n);
        fx.check_alive();
        thread::sleep(Duration::from_millis(300));
    }
    println!(
        "measured on the native fixture on this machine: after AXFrontmost=true on one of two \
         fixture copies, front_pid named it after {:?} median (max {:?}); polls per switch {polls:?}",
        median(delays.clone()),
        delays.iter().max().unwrap()
    );
}

#[test]
#[ignore]
fn a_verified_location_admits_only_that_copy() {
    let _serial = serial();
    let fx = Fixture::start();
    let app = app_id();
    // Registered at this package's own copy (through a non-canonical
    // spelling): reads go on, and it runs.
    let spelled = fx.app.join("Contents").join("..");
    fx.ax
        .register_at(app.clone(), "dev.reflex.fixture", &spelled);
    assert_eq!(
        fx.ax.verified_path(&app),
        Some(fx.app.canonicalize().unwrap())
    );
    assert_eq!(fx.ax.resolve_pid(&app).unwrap(), fx.pid);
    assert!(fx.ax.snapshot(&app).is_ok());
    assert_eq!(fx.ax.is_running(&app), Truth::True);
    // Registered elsewhere: the pinned process is another copy, so it is
    // not the app. No tree, no subscription, and the app is not running.
    let elsewhere = fx.app.with_file_name("Elsewhere.app");
    fx.ax
        .register_at(app.clone(), "dev.reflex.fixture", &elsewhere);
    for result in [
        fx.ax.resolve_pid(&app).map(|_| ()),
        fx.ax.snapshot(&app).map(|_| ()),
    ] {
        assert!(matches!(result, Err(RxError::AppNotFound(_))), "{result:?}");
    }
    assert!(matches!(
        fx.ax.subscribe(&app),
        Err(RxError::AppNotFound(_))
    ));
    assert_eq!(fx.ax.is_running(&app), Truth::False);
    // Held by bundle id too: the bundle id as app id is not a way around.
    let by_bundle = reflex_types::AppId::from("dev.reflex.fixture");
    fx.ax.pin_process(by_bundle.clone(), fx.pid);
    assert!(matches!(
        fx.ax.snapshot(&by_bundle),
        Err(RxError::AppNotFound(_))
    ));
    fx.ax.unpin_process(by_bundle);
    // Nothing of a bundle runs: false. An id that names no bundle: unknown.
    let ax = MacAx::new();
    assert_eq!(
        ax.is_running(&reflex_types::AppId::from("dev.reflex.no-such-app")),
        Truth::False
    );
    assert_eq!(
        ax.is_running(&reflex_types::AppId::from("nosuchname")),
        Truth::Unknown
    );
    // The same through `AxSource::running` and the quick path, which reads
    // no tree (and needs no process of the app checked for `running` alone).
    let no_such = reflex_types::AppId::from("dev.reflex.no-such-app");
    assert_eq!(ax.running(&no_such).ok(), Some(false));
    assert!(ax
        .running(&reflex_types::AppId::from("nosuchname"))
        .is_err());
    let quick = |p: &str| ax.quick_eval(&no_such, &p.parse::<Predicate>().unwrap());
    assert_eq!(
        quick(r#"!running("dev.reflex.no-such-app")"#).map(|r| r.ok()),
        Some(Some(true))
    );
    assert!(matches!(quick(r#"!running("nosuchname")"#), Some(Err(_))));
    // The pinned fixture, through the source: running.
    let fresh = MacAx::new();
    fresh.pin_process(app.clone(), fx.pid);
    assert_eq!(fresh.running(&app).ok(), Some(true));
    fx.check_alive();
}

#[test]
#[ignore]
fn menus_are_read_from_the_menu_bar_quickly() {
    let _serial = serial();
    let fx = Fixture::start();
    // Finder: read only, no input sent. Our own fixture copy, pinned.
    let finder = MacAx::new();
    let targets: [(&str, &MacAx, reflex_types::AppId); 2] = [
        (
            "finder",
            &finder,
            reflex_types::AppId::from("com.apple.finder"),
        ),
        ("fixture", &fx.ax, app_id()),
    ];
    for (name, ax, app) in targets {
        // First read (cold), then a second one (warm).
        for round in ["cold", "warm"] {
            let t = Instant::now();
            let items = ax.menus(&app).expect(name);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let shortcuts = items.iter().filter(|m| m.shortcut.is_some()).count();
            let disabled = items.iter().filter(|m| !m.enabled).count();
            let deepest = items.iter().map(|m| m.path.len()).max().unwrap_or(0);
            println!(
                "measured on this machine: {name} menus ({round}): {} items, {shortcuts} with \
                 shortcuts, {disabled} disabled, deepest path {deepest}, {ms:.1} ms",
                items.len()
            );
            assert!(!items.is_empty(), "{name}");
            assert!(items
                .iter()
                .all(|m| !m.path.is_empty() && m.path.len() <= 4));
            for m in &items {
                if let Some(s) = &m.shortcut {
                    assert!(s.parse::<reflex_types::KeyChord>().is_ok(), "{name}");
                }
            }
        }
    }
    fx.check_alive();
}

/// Local check, run by hand: the running Discord (a Squirrel install whose
/// process runs from a versioned folder, not `/Applications`) counts as the
/// app registered at `/Applications/Discord.app`. Reads the process list
/// and signatures only: nothing is sent to Discord, no tree is read (a
/// snapshot would set an attribute on it). Prints no path.
#[test]
#[ignore]
fn a_running_discord_copy_signed_by_the_same_team_is_accepted() {
    let launcher = Path::new("/Applications/Discord.app");
    let app = reflex_types::AppId::from("discord");
    let ax = MacAx::new();
    ax.register_at(app.clone(), "com.hnc.Discord", launcher);
    let t = Instant::now();
    let pid = ax
        .resolve_pid(&app)
        .expect("Discord is running and accepted");
    let first = t.elapsed();
    let t = Instant::now();
    assert_eq!(ax.resolve_pid(&app).unwrap(), pid);
    assert_eq!(ax.is_running(&app), Truth::True);
    let cached = t.elapsed();
    println!(
        "measured on this machine: Discord accepted by team signature; first resolution \
         {first:?} (signature checks), cached resolution and running {cached:?}"
    );
}
