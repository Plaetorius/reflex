//! Ignored live acceptance tests for the native macOS fixture app.
#![cfg(target_os = "macos")]

use reflex_act::mac::{accessibility_trusted, input_monitoring_permitted, MacInput, MacKillSwitch};
use reflex_act::{AutoConfirmer, Executor, MemoryRecorder, RunContext, RunStatus, StepStatus};
use reflex_ax::{EventChecker, MacAx};
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const PERMISSION_MESSAGE: &str = "live test not run: this process lacks the Accessibility (or Input Monitoring) permission; grant it to the terminal in System Settings > Privacy & Security and rerun. This test never prompts and never changes permissions.";

fn check_permissions() {
    let accessibility = accessibility_trusted();
    let input_monitoring = input_monitoring_permitted();
    assert!(accessibility && input_monitoring, "{PERMISSION_MESSAGE}");
}

fn fixture_bundle() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = manifest.join("../fixture-app/scripts/bundle.sh");
    let status = Command::new(script)
        .status()
        .expect("could not run fixture bundle script");
    assert!(status.success(), "fixture bundle build failed");
    manifest.join("../../target/fixture-app/Fixture.app")
}

struct FixtureGuard(MacInput);

impl Drop for FixtureGuard {
    fn drop(&mut self) {
        let _ = self.0.perform(
            Some(&AppId::from("fixture")),
            &StepAction::Quit("fixture".into()),
            true,
        );
    }
}

fn launch_fixture(front: bool) -> FixtureGuard {
    let bundle = fixture_bundle();
    let mut command = Command::new("/usr/bin/open");
    if !front {
        command.arg("-g");
    }
    let status = command
        .arg(bundle)
        .status()
        .expect("could not launch fixture");
    assert!(status.success(), "fixture launch failed");
    let guard = FixtureGuard(MacInput::new());
    let source = MacAx::new();
    let app = AppId::from("fixture");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if source.snapshot(&app).is_ok() {
            return guard;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("fixture did not become accessible within 15 seconds");
}

fn reset_fixture(input: &MacInput) {
    input
        .perform(
            Some(&AppId::from("fixture")),
            &StepAction::Open("reflexfixture://reset".into()),
            true,
        )
        .expect("could not reset fixture");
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
                    ty: SlotType::Contact,
                    app: Some("fixture".into()),
                    resolve: Resolve::Literal,
                    missing: Missing::Ask,
                },
            ),
            (
                "text".into(),
                SlotSpec {
                    ty: SlotType::String,
                    app: None,
                    resolve: Resolve::Literal,
                    missing: Missing::Ask,
                },
            ),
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
            app: "fixture".into(),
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
    let sink: Arc<dyn InputSink> = input;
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
    .build()
}

#[test]
#[ignore = "live macOS fixture test; run deliberately with Accessibility and Input Monitoring permissions"]
fn live_maria_ui_route_background() {
    check_permissions();
    let guard = launch_fixture(false);
    reset_fixture(&guard.0);
    let recorder = Arc::new(MemoryRecorder::new());
    let source = Arc::new(MacAx::new());
    let result = executor(
        Arc::new(MacInput::new()),
        source.clone(),
        recorder.clone(),
        ExecMode::Background,
    )
    .run_routine(
        &maria_routine(),
        &plain_slots(),
        &RunContext::new("live1", "message maria hello", Tier::Reflex).with_app("fixture"),
        &CancelToken::new(),
    );
    assert_eq!(result.status, RunStatus::Done);
    assert_eq!(result.route.map(|route| route.index), Some(2));
    let tree = MacAx::new()
        .snapshot(&AppId::from("fixture"))
        .expect("fixture snapshot failed");
    let mut found = false;
    tree.root
        .walk(&mut |node| found |= node.role == "Row" && node.title.as_deref() == Some("hello"));
    assert!(found, "fixture transcript has no hello row");
    for record in recorder.records() {
        println!(
            "step {}: {:?}; clocks: {:?}",
            record.step_index, record.action, record.clocks
        );
    }
    drop(guard);
}

#[test]
#[ignore = "LIVE DRIVE MODE: POSTS GLOBAL KEYBOARD EVENTS. Run only on purpose, with the fixture frontmost and hands off the keyboard and mouse"]
fn live_drive_mode_posts_global_events_to_frontmost_fixture() {
    check_permissions();
    let guard = launch_fixture(true);
    let source = MacAx::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(source.frontmost(), Ok(app) if app == AppId::from("fixture")) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture is not frontmost; nothing was sent"
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        matches!(source.frontmost(), Ok(app) if app == AppId::from("fixture")),
        "fixture is not frontmost; nothing was sent"
    );
    let recorder = Arc::new(MemoryRecorder::new());
    let result = executor(
        Arc::new(MacInput::new()),
        Arc::new(source),
        recorder,
        ExecMode::Drive,
    )
    .run_step(
        &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        &SlotValues::new(),
        &RunContext::new("live2", "focus fixture search", Tier::Reflex).with_app("fixture"),
        0,
        &CancelToken::new(),
    );
    assert_eq!(result.status, StepStatus::Done);
    drop(guard);
}
