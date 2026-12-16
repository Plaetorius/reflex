//! Ignored live acceptance tests for the native macOS fixture app.
//!
//! They need Accessibility and Input Monitoring for the process that runs
//! them, check both first, and never prompt. The only app they launch,
//! drive or quit is the fixture (`dev.reflex.fixture`).
//!
//! Several packages build a fixture with the same bundle id and URL
//! scheme (docs/PLAN.md rule 11). These tests build their own copy under
//! `target/reflex-act/fixture-bundle`, start it with `open -n`, pin both
//! the sink and the tree reader to its process id, send deep links only to
//! that copy, and quit only that process. Nothing is killed by name. The
//! tests share one lock, so they run one at a time even with the default
//! parallelism, and each one quits its copy when it ends.
#![cfg(target_os = "macos")]

use reflex_act::mac::{
    accessibility_trusted, input_monitoring_permitted, AppState, MacInput, MacKillSwitch,
};
use reflex_act::{
    AppControl, AutoConfirmer, Executor, MemoryRecorder, Preparation, PrepareFor, Prepared,
    RunContext, RunStatus, StepStatus,
};
use reflex_ax::{EventChecker, MacAx};
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const PERMISSION_MESSAGE: &str = "live test not run: this process lacks the Accessibility (or Input Monitoring) permission; grant it to the terminal in System Settings > Privacy & Security and rerun. This test never prompts and never changes permissions.";

const FIXTURE: &str = "fixture";

/// One live test at a time: they share the fixture, the keyboard focus and
/// the frontmost app.
fn serial() -> MutexGuard<'static, ()> {
    static LIVE: Mutex<()> = Mutex::new(());
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn check_permissions() {
    let accessibility = accessibility_trusted();
    let input_monitoring = input_monitoring_permitted();
    assert!(accessibility && input_monitoring, "{PERMISSION_MESSAGE}");
}

/// This package's own copy of the bundle, built once per test process
/// under a file lock so two test processes never write it at once.
fn fixture_bundle() -> PathBuf {
    static BUNDLE: OnceLock<PathBuf> = OnceLock::new();
    BUNDLE
        .get_or_init(|| {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let target = manifest.join("../../target/reflex-act");
            let out = target.join("fixture-bundle");
            std::fs::create_dir_all(&out).expect("cannot create the bundle directory");
            // `File::lock` is newer than the workspace MSRV: an exclusive
            // create is the lock. One older than ten minutes is left over
            // from a run that died and is taken over.
            let lock = out.join("bundle.lock");
            let start = Instant::now();
            loop {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&lock)
                {
                    Ok(_) => break,
                    Err(_) => {
                        let stale = std::fs::metadata(&lock)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|age| age > Duration::from_secs(600));
                        if stale {
                            let _ = std::fs::remove_file(&lock);
                        }
                        assert!(
                            start.elapsed() < Duration::from_secs(600),
                            "the bundle lock was never released"
                        );
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            }
            let status = Command::new(manifest.join("../fixture-app/scripts/bundle.sh"))
                .arg(&out)
                .env("CARGO_TARGET_DIR", &target)
                .status();
            let _ = std::fs::remove_file(&lock);
            let status = status.expect("could not run fixture bundle script");
            assert!(status.success(), "fixture bundle build failed");
            let app = out.join(format!("{}.app", "Fixture"));
            std::fs::canonicalize(&app).unwrap_or(app)
        })
        .clone()
}

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < timeout, "timed out waiting: {what}");
        thread::sleep(Duration::from_millis(20));
    }
    start.elapsed()
}

fn state(input: &MacInput) -> AppState {
    input.app_state(FIXTURE).expect("fixture state")
}

/// The sink pinned to this package's bundle (any process started from it
/// counts, so a copy left by an earlier run can be found and quit).
fn own_input() -> MacInput {
    let input = MacInput::new();
    input.pin_bundle(FIXTURE, &fixture_bundle());
    input
}

/// Quits every process started from this package's bundle, and only those,
/// each by its pid (`kill -TERM <pid>`); never by name.
fn quit_own(input: &MacInput) {
    for pid in input.pids(FIXTURE).unwrap_or_default() {
        let _ = Command::new("/bin/kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while input.app_state(FIXTURE).is_ok_and(|s| s.pid.is_some()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
}

/// This package's running fixture: the sink and the tree reader pinned to
/// its process. Quits that process when the test ends, pass or fail.
struct Live {
    input: Arc<MacInput>,
    source: Arc<MacAx>,
    pid: i32,
}

impl Live {
    fn app(&self) -> AppId {
        AppId::from(FIXTURE)
    }

    /// Pins the sink and a new tree reader to `pid`.
    fn pinned(input: Arc<MacInput>, pid: i32) -> Live {
        let source = MacAx::new();
        // One call pins the reader and the sink to the same process.
        input.pin_run(&source, FIXTURE, pid);
        Live {
            input,
            source: Arc::new(source),
            pid,
        }
    }
}

impl Drop for Live {
    /// Quits every process started from this package's bundle (a second
    /// copy a test started included), and no other.
    fn drop(&mut self) {
        quit_own(&own_input());
    }
}

/// Starts this package's own copy in the background (`open -n -g`, a new
/// instance that does not come forward), pins to its pid and waits (at
/// most 15 s) until it shows its main window.
fn launch_fixture_in_background() -> Live {
    let bundle = fixture_bundle();
    let input = own_input();
    quit_own(&input);
    let status = Command::new("/usr/bin/open")
        .arg("-n")
        .arg("-g")
        .arg(&bundle)
        .status()
        .expect("could not launch fixture");
    assert!(status.success(), "fixture launch failed");
    let mut pid = None;
    wait_until(
        "the fixture process starts",
        Duration::from_secs(15),
        || {
            pid = state(&input).pid;
            pid.is_some()
        },
    );
    let live = Live::pinned(Arc::new(input), pid.unwrap());
    // Ready means a main window, not just a readable tree: right after the
    // pid appears the tree may hold only the menu bar.
    wait_until(
        "the fixture shows its main window",
        Duration::from_secs(15),
        || live.input.has_main_window(&live.app()) == Ok(Some(true)),
    );
    live
}

/// Brings the running fixture forward with a `launch` action in drive
/// mode (running app: unhide, `AXFrontmost`, activate) and waits until the
/// snapshot says it is frontmost. Returns how long that took.
fn bring_fixture_forward(live: &Live) -> Duration {
    let started = Instant::now();
    live.input
        .perform(
            Some(&live.app()),
            &StepAction::Launch(FIXTURE.into()),
            false,
        )
        .expect("launch (bring forward) failed");
    wait_until("the fixture is frontmost", Duration::from_secs(5), || {
        live.source.snapshot(&live.app()).is_ok_and(|t| t.frontmost)
    });
    started.elapsed()
}

fn step(action: StepAction, expect: &str) -> Step {
    Step::new(action).expecting(expect)
}

fn maria_routine() -> Routine {
    let ui = vec![
        step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        step(
            StepAction::Type("{person}".into()),
            r#"value(id=search) == "{person}""#,
        ),
        step(
            StepAction::Choose("{person}".into()),
            "window.title contains {person}",
        ),
        step(
            StepAction::Type("{text}".into()),
            r#"value(id=message) == "{text}""#,
        ),
        Step::new(StepAction::Press("return".into()))
            .with_risk("send")
            .expecting(r#"exists(role=Row, title="{text}")"#),
    ];
    Routine {
        id: "fixture.send_message".into(),
        triggers: vec!["message {person} {text}".into()],
        negatives: vec!["read messages from {person}".into()],
        opposites: vec!["unsend {text} to {person}".into()],
        slots: BTreeMap::from([
            (
                "person".into(),
                SlotSpec {
                    app: Some(FIXTURE.into()),
                    ..SlotSpec::new(SlotType::Contact)
                },
            ),
            ("text".into(), SlotSpec::new(SlotType::String)),
        ]),
        reversible: false,
        goal: None,
        verb: None,
        routes: vec![
            Route::Api {
                call: "fixture.send_message".into(),
                args: BTreeMap::new(),
                expect: Some(r#"exists(role=Row, title="{text}")"#.into()),
                risk: Some("send".into()),
            },
            Route::Link {
                open: "reflexfixture://user?id={person.user_id}".into(),
                expect: Some("window.title contains {person}".into()),
                then: vec![
                    step(
                        StepAction::Type("{text}".into()),
                        r#"value(id=message) == "{text}""#,
                    ),
                    Step::new(StepAction::Press("return".into()))
                        .with_risk("send")
                        .expecting(r#"exists(role=Row, title="{text}")"#),
                ],
            },
            Route::Ui { steps: ui },
        ],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: FIXTURE.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

fn plain_slots() -> SlotValues {
    SlotValues::from(BTreeMap::from([
        ("person".into(), SlotValue::Text("Maria Garcia".into())),
        ("text".into(), SlotValue::Text("hello".into())),
    ]))
}

fn executor(
    input: Arc<MacInput>,
    source: Arc<MacAx>,
    recorder: Arc<MemoryRecorder>,
    mode: ExecMode,
) -> Executor {
    let sink: Arc<dyn InputSink> = input.clone();
    let apps: Arc<dyn AppControl> = input;
    let ax: Arc<dyn AxSource> = source;
    Executor::builder(
        sink,
        ax.clone(),
        Arc::new(EventChecker::new(ax)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(MacKillSwitch::start()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder)
    .apps(apps)
    .build()
}

fn print_clocks(label: &str, recorder: &MemoryRecorder) {
    for r in recorder.records() {
        println!(
            "MEASURED {label} step {} {:?}: skipped={} dispatch_us={:?} app_response_us={:?} feedback_us={:?}",
            r.step_index,
            r.action.redacted(),
            r.skipped,
            r.clocks.dispatch_us,
            r.clocks.app_response_us,
            r.clocks.feedback_us
        );
    }
}

fn has_row(live: &Live, title: &str) -> bool {
    let tree = live
        .source
        .snapshot(&live.app())
        .expect("fixture snapshot failed");
    let mut found = false;
    tree.root
        .walk(&mut |node| found |= node.role == "Row" && node.title.as_deref() == Some(title));
    found
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_maria_ui_route_background() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let recorder = Arc::new(MemoryRecorder::new());
    let result = executor(
        live.input.clone(),
        live.source.clone(),
        recorder.clone(),
        ExecMode::Background,
    )
    .run_routine(
        &maria_routine(),
        &plain_slots(),
        &RunContext::new("live1", "message maria hello", Tier::Reflex).with_app(FIXTURE),
        &CancelToken::new(),
    );
    print_clocks("background maria", &recorder);
    assert_eq!(result.status, RunStatus::Done);
    assert_eq!(result.route.map(|route| route.index), Some(2));
    assert!(
        has_row(&live, "hello"),
        "fixture transcript has no hello row"
    );
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_deep_link_goes_only_to_the_pinned_copy() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let started = Instant::now();
    // `open -g -a <this package's bundle> -u <url>`: never a bare open.
    live.input
        .perform(
            Some(&live.app()),
            &StepAction::Open("reflexfixture://user?id=U3".into()),
            true,
        )
        .expect("deep link");
    let seen = wait_until(
        "the pinned copy shows Maria",
        Duration::from_secs(5),
        || {
            live.source.snapshot(&live.app()).is_ok_and(|t| {
                t.window_title
                    .as_deref()
                    .is_some_and(|w| w.contains("Maria"))
            })
        },
    );
    println!(
        "MEASURED deep link to the pinned copy: open returned after {:?}; title changed after {seen:?}",
        started.elapsed() - seen
    );
    assert_eq!(state(&live.input).pid, Some(live.pid), "the same process");
}

#[test]
#[ignore = "LIVE DRIVE MODE: POSTS GLOBAL KEYBOARD EVENTS. Run only on purpose, with the fixture frontmost and hands off the keyboard and mouse"]
fn live_drive_mode_posts_global_events_to_frontmost_fixture() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    // An explicit step brings the fixture forward; the drive-mode steps
    // only run once the snapshot says it is frontmost.
    let forward = bring_fixture_forward(&live);
    println!("MEASURED bring forward to frontmost in snapshot: {forward:?}");
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = executor(
        live.input.clone(),
        live.source.clone(),
        recorder.clone(),
        ExecMode::Drive,
    );
    let ctx = RunContext::new("live2", "focus fixture search", Tier::Reflex).with_app(FIXTURE);
    // Kept out of the secure password field: while it has focus macOS
    // turns on Secure Event Input.
    let steps = [
        step(
            StepAction::Type("Wei".into()),
            r#"value(id=search) == "Wei""#,
        ),
        step(
            StepAction::Press("return".into()),
            "window.title contains Wei",
        ),
        step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
    ];
    for (i, s) in steps.iter().enumerate() {
        let result = exec.run_step(s, &SlotValues::new(), &ctx, i, &CancelToken::new());
        assert_eq!(
            result.status,
            StepStatus::Done,
            "step {i}: {:?}",
            result.notes
        );
    }
    print_clocks("drive", &recorder);
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_launch_brings_a_running_fixture_forward() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let before = state(&live.input);
    let elapsed = bring_fixture_forward(&live);
    let after = state(&live.input);
    println!("MEASURED launch of a running app to frontmost: {elapsed:?}");
    assert_eq!(before.pid, after.pid, "the running app was not relaunched");
    assert_eq!(after.frontmost, Some(true));
    assert_eq!(after.hidden, Some(false));
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_drive_keyboard_is_refused_when_the_fixture_is_not_frontmost() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let s = state(&live.input);
    assert_eq!(
        s.frontmost,
        Some(false),
        "precondition: the fixture is in the back"
    );
    let app = live.app();
    let before = live.source.snapshot(&app).expect("snapshot").root;
    // Straight to the sink, without the engine's own frontmost refusal.
    let result = live
        .input
        .perform(Some(&app), &StepAction::Press("tab".into()), false);
    assert!(
        matches!(&result, Err(ActError::Invalid(m)) if m.contains("not frontmost")),
        "{result:?}"
    );
    thread::sleep(Duration::from_millis(200));
    let after = live.source.snapshot(&app).expect("snapshot").root;
    assert_eq!(
        before.focused_node(),
        after.focused_node(),
        "nothing was posted"
    );
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_ax_press_acts_on_the_resolved_element_after_the_identity_reread() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let app = live.app();
    let mute = || {
        live.source.snapshot(&app).ok().and_then(|t| {
            t.root
                .find(&Selector::id("mute"))
                .and_then(|n| n.value.clone())
        })
    };
    let start = mute();
    let started = Instant::now();
    live.input
        .perform(Some(&app), &StepAction::AxPress(Selector::id("mute")), true)
        .expect("AXPress on the mute checkbox");
    let dispatch = started.elapsed();
    let response = wait_until("mute toggles", Duration::from_secs(5), || mute() != start);
    println!("MEASURED AXPress dispatch (walk + re-read + press): {dispatch:?}; change seen after {response:?}");
    // A selector that resolves to no element is refused, nothing pressed.
    let wrong = Selector {
        identifier: Some("mute".into()),
        title: Some("Delete".into()),
        ..Selector::default()
    };
    let refused = live
        .input
        .perform(Some(&app), &StepAction::AxPress(wrong), true);
    assert!(matches!(refused, Err(ActError::NotFound(_))), "{refused:?}");
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_a_dead_pin_is_not_found_and_never_switches_instance() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let app = live.app();
    let pid = live.pid;
    quit_own(&live.input);
    let launched = live
        .input
        .perform(Some(&app), &StepAction::Launch(FIXTURE.into()), true);
    assert!(
        matches!(launched, Err(ActError::NotFound(_))),
        "{launched:?}"
    );
    let pressed = live
        .input
        .perform(Some(&app), &StepAction::AxPress(Selector::id("mute")), true);
    assert!(matches!(pressed, Err(ActError::NotFound(_))), "{pressed:?}");
    assert_eq!(
        state(&live.input).pid,
        None,
        "pid {pid} quit and nothing replaced it"
    );
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_prepare_launches_the_fixture_hidden_and_release_quits_it() {
    let _serial = serial();
    check_permissions();
    let input = Arc::new(own_input());
    quit_own(&input);
    let front_before = MacAx::new().frontmost().ok();
    let recorder = Arc::new(MemoryRecorder::new());
    // The executor's tree reader is not pinned yet: the pid is known only
    // after the launch. PREPARE itself reads no tree.
    let exec = executor(
        input.clone(),
        Arc::new(MacAx::new()),
        recorder.clone(),
        ExecMode::Background,
    );
    let app = AppId::from(FIXTURE);
    let mut prep = Preparation::new(RunContext::new("live3", "prepare", Tier::Reflex));
    let started = Instant::now();
    let what = PrepareFor {
        app: &app,
        routine: None,
        frame: None,
    };
    assert_eq!(exec.prepare(&mut prep, what), Ok(Prepared::Launched));
    let returned = started.elapsed();
    let mut pid = None;
    let running = wait_until("the prepared fixture runs", Duration::from_secs(15), || {
        pid = state(&input).pid;
        pid.is_some()
    });
    let live = Live::pinned(input.clone(), pid.unwrap());
    let readable = wait_until(
        "the prepared fixture answers",
        Duration::from_secs(15),
        || live.source.snapshot(&app).is_ok(),
    );
    println!(
        "MEASURED prepare returned after {returned:?}; process seen after {running:?}; tree readable {readable:?} later"
    );
    // The launch asks LaunchServices for a hidden, non-activating start.
    // The native fixture then calls `activateIgnoringOtherApps` itself when
    // it finishes launching, so whether it stays hidden is the fixture's
    // doing, not the launch's: observed and printed, not asserted.
    let s = state(&input);
    println!(
        "OBSERVED after hidden launch: {s:?}; frontmost before {front_before:?}, after {:?}",
        MacAx::new().frontmost().ok()
    );
    assert_eq!(recorder.records().len(), 1, "the launch is logged");

    let quit = exec.release(prep);
    assert_eq!(quit, vec![app.clone()]);
    wait_until("the unused fixture quits", Duration::from_secs(10), || {
        state(&input).pid.is_none()
    });
    drop(live);
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_release_never_quits_a_fixture_that_was_already_running() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let exec = executor(
        live.input.clone(),
        live.source.clone(),
        Arc::new(MemoryRecorder::new()),
        ExecMode::Background,
    );
    let app = live.app();
    let mut prep = Preparation::new(RunContext::new("live4", "prepare", Tier::Reflex));
    let what = PrepareFor {
        app: &app,
        routine: None,
        frame: None,
    };
    assert_eq!(exec.prepare(&mut prep, what), Ok(Prepared::AlreadyRunning));
    assert!(exec.release(prep).is_empty());
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        state(&live.input).pid,
        Some(live.pid),
        "the running fixture was left alone"
    );
}

/// A `MacAx` whose trees claim to come from `pid`, whatever process they
/// were read from: a stand-in for a tree from a process that is gone.
struct Stamped {
    inner: MacAx,
    pid: i32,
}

impl AxSource for Stamped {
    fn trusted(&self) -> bool {
        self.inner.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.inner.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.inner.snapshot(app)?;
        tree.pid = Some(self.pid);
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.inner.subscribe(app)
    }
}

fn mute_of(source: &dyn AxSource) -> Option<String> {
    source.snapshot(&AppId::from(FIXTURE)).ok().and_then(|t| {
        t.root
            .find(&Selector::id("mute"))
            .and_then(|n| n.value.clone())
    })
}

fn reader(pid: i32) -> MacAx {
    let ax = MacAx::new();
    ax.pin_process(FIXTURE, pid);
    ax
}

fn background_executor(sink: Arc<MacInput>, source: Arc<dyn AxSource>) -> Executor {
    let sink: Arc<dyn InputSink> = sink;
    Executor::builder(
        sink,
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(MacKillSwitch::start()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build()
}

#[test]
#[ignore = "live macOS fixture test with TWO copies of this package's fixture; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_the_sink_acts_only_on_the_process_the_gate_judged() {
    let _serial = serial();
    check_permissions();
    let first = launch_fixture_in_background();
    let both = own_input();
    let status = Command::new("/usr/bin/open")
        .arg("-n")
        .arg("-g")
        .arg(fixture_bundle())
        .status()
        .expect("could not launch the second copy");
    assert!(status.success());
    let mut pids = Vec::new();
    wait_until("two copies run", Duration::from_secs(15), || {
        pids = both.pids(FIXTURE).unwrap_or_default();
        pids.len() == 2
    });
    let a = first.pid;
    let b = *pids.iter().find(|p| **p != a).unwrap();
    let (ax_a, ax_b) = (reader(a), reader(b));
    wait_until(
        "the second copy shows its window",
        Duration::from_secs(15),
        || {
            ax_b.snapshot(&AppId::from(FIXTURE))
                .is_ok_and(|t| t.root.children.iter().any(|c| c.role == "Window"))
        },
    );
    let app = AppId::from(FIXTURE);
    assert_eq!(
        ax_a.snapshot(&app).unwrap().pid,
        Some(a),
        "MacAx says which process"
    );

    // Two instances of the pinned bundle and no process pin: ambiguous.
    let ambiguous = both.perform(Some(&app), &StepAction::AxPress(Selector::id("mute")), true);
    assert!(
        matches!(&ambiguous, Err(ActError::Invalid(m)) if m.contains("ambiguous")),
        "{ambiguous:?}"
    );

    // The sink names A. Gated on A's tree: A changes, B does not.
    let sink = Arc::new(own_input());
    sink.pin_process(FIXTURE, a);
    let ctx = RunContext::new("live5", "toggle mute", Tier::Reflex).with_app(FIXTURE);
    let press = Step::new(StepAction::AxPress(Selector::id("mute")));
    let (a0, b0) = (mute_of(&ax_a), mute_of(&ax_b));
    let out = background_executor(sink.clone(), Arc::new(reader(a))).run_step(
        &press,
        &SlotValues::new(),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    wait_until("A's mute toggles", Duration::from_secs(5), || {
        mute_of(&ax_a) != a0
    });
    thread::sleep(Duration::from_millis(300));
    assert_eq!(mute_of(&ax_b), b0, "the other instance was not touched");

    // Gated on B's tree while the sink names A: refused, nothing changes.
    let refused = |source: Arc<dyn AxSource>| {
        let (a1, b1) = (mute_of(&ax_a), mute_of(&ax_b));
        let out = background_executor(sink.clone(), source).run_step(
            &press,
            &SlotValues::new(),
            &ctx,
            0,
            &CancelToken::new(),
        );
        assert!(
            matches!(&out.status, StepStatus::Failed(e) if e.to_string().contains("gate judged")),
            "{:?}",
            out.status
        );
        thread::sleep(Duration::from_millis(300));
        assert_eq!((mute_of(&ax_a), mute_of(&ax_b)), (a1, b1));
    };
    refused(Arc::new(reader(b)));
    // A tree from a process that is not running: refused.
    refused(Arc::new(Stamped {
        inner: reader(a),
        pid: 999_999,
    }));
    // `first` quits every copy started from this package's bundle.
    drop(first);
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_a_menu_command_runs_through_accessibility_in_background() {
    let _serial = serial();
    check_permissions();
    let live = launch_fixture_in_background();
    let app = live.app();
    let tree = live.source.snapshot(&app).expect("snapshot");
    let bar = tree.root.children.iter().find(|c| c.role == "MenuBar");
    let titles: Vec<String> = bar
        .map(|b| b.children.iter().filter_map(|c| c.title.clone()).collect())
        .unwrap_or_default();
    println!("OBSERVED menu bar items: {titles:?}");
    assert!(
        titles.iter().any(|t| t == "Edit"),
        "menu bar not in the snapshot"
    );

    let recorder = Arc::new(MemoryRecorder::new());
    let exec = executor(
        live.input.clone(),
        live.source.clone(),
        recorder.clone(),
        ExecMode::Background,
    );
    let ctx = RunContext::new("live6", "search", Tier::Reflex).with_app(FIXTURE);
    let steps = [
        step(StepAction::Press("tab".into()), "!(focused(id=search))"),
        step(
            StepAction::Choose("Edit > Search".into()),
            "focused(id=search)",
        ),
    ];
    for (i, s) in steps.iter().enumerate() {
        let out = exec.run_step(s, &SlotValues::new(), &ctx, i, &CancelToken::new());
        assert_eq!(out.status, StepStatus::Done, "step {i}: {:?}", out.notes);
    }
    print_clocks("menu command", &recorder);
    let front = live.source.snapshot(&app).expect("snapshot").frontmost;
    println!("OBSERVED fixture frontmost after the menu command: {front}");
}
