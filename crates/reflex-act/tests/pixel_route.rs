//! The pixel route (`ExecutorBuilder::pixel_route`): the last fallback for
//! a press or click whose element has no accessibility press. Off by
//! default; never in a dry run, in background mode, on a secure field, at
//! the menu bar, for a step the gate did not allow, without a frame, or
//! when another window is under the point; never sent twice (D51); stopped
//! by the kill switch; and the point never reaches a record or a note.
//!
//! Everything runs on the in-memory fixture world, `FakeFrames` and
//! `FakePointer`: no real pointer moves.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ExecutorBuilder, FakePointer, Frame,
    ManualKillSwitch, MemoryRecorder, RunContext, ScreenPoint, StepOutcome, StepStatus, WindowAt,
};
use reflex_ax::{EventChecker, FakeFrames, FrameError, FrameReader, FrameTarget};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The process the fixture's trees are read from in these tests.
const PID: i32 = 4242;

/// Coordinates no fixture text or clock would hold by chance; the centre
/// is (7311.5, 8435.75).
const FRAME: Frame = Frame {
    x: 7123.5,
    y: 8231.25,
    w: 376.0,
    h: 409.0,
};
const CENTRE: ScreenPoint = ScreenPoint {
    x: 7311.5,
    y: 8435.75,
};

const MUTED: &str = r#"value(id=mute) == "1""#;

fn context() -> RunContext {
    RunContext::new("r1", "pixel route", Tier::Reflex).with_app(APP_ID)
}

/// The world's trees with a process id, and optionally a menu bar.
struct Source {
    world: Arc<FixtureWorld>,
    menu: bool,
}

fn menu_bar() -> AxNode {
    let mut bar = AxNode::new("MenuBar");
    let mut item = AxNode::new("MenuBarItem");
    item.title = Some("View".into());
    item.identifier = Some("view-menu".into());
    bar.children.push(item);
    bar
}

impl AxSource for Source {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.world.snapshot(app)?;
        tree.pid = Some(PID);
        if self.menu {
            tree.root.children.push(menu_bar());
        }
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

/// The world as a sink in which no element has an accessibility press.
struct NoPress {
    world: Arc<FixtureWorld>,
    presses: AtomicUsize,
}

impl InputSink for NoPress {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        if matches!(action, StepAction::AxPress(_)) {
            self.presses.fetch_add(1, Ordering::SeqCst);
            return Err(ActError::Unsupported("no accessibility press".into()));
        }
        self.world.perform(app, action, background)
    }
}

/// Every action is allowed outright.
struct AllowAll;

impl SafetyGate for AllowAll {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Allow,
            reasons: vec![],
            countdown_ms: 0,
        }
    }
}

/// Every action needs a confirmation.
struct ConfirmAll;

impl SafetyGate for ConfirmAll {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["test".into()],
            countdown_ms: 0,
        }
    }
}

/// A frame reader that presses the stop key while it reads.
struct StopWhileReading {
    inner: Arc<FakeFrames>,
    kill: Arc<ManualKillSwitch>,
}

impl FrameReader for StopWhileReading {
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError> {
        self.kill.request_stop();
        self.inner.frame(target)
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    sink: Arc<NoPress>,
    frames: Arc<FakeFrames>,
    pointer: Arc<FakePointer>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
    menu: bool,
}

fn rig() -> Rig {
    rig_with(false)
}

fn rig_with(menu: bool) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let pointer = Arc::new(FakePointer::over(PID));
    // A click on the Mute checkbox toggles it, as the app would.
    let w = world.clone();
    pointer.on_click(Arc::new(move || {
        let _ = w.perform(
            Some(&AppId::from(APP_ID)),
            &StepAction::AxPress(Selector::id(ids::MUTE)),
            false,
        );
    }));
    Rig {
        sink: Arc::new(NoPress {
            world: world.clone(),
            presses: AtomicUsize::new(0),
        }),
        world,
        frames: Arc::new(FakeFrames::new()),
        pointer,
        kill: Arc::new(ManualKillSwitch::new()),
        recorder: Arc::new(MemoryRecorder::new()),
        menu,
    }
}

impl Rig {
    fn source(&self) -> Arc<dyn AxSource> {
        Arc::new(Source {
            world: self.world.clone(),
            menu: self.menu,
        })
    }

    fn builder(&self, mode: ExecMode, gate: Arc<dyn SafetyGate>) -> ExecutorBuilder {
        let source = self.source();
        Executor::builder(
            self.sink.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            gate,
            Arc::new(AutoConfirmer::yes()),
            self.kill.clone(),
        )
        .mode(mode)
        .speed(SpeedMode::Fast)
        .recorder(self.recorder.clone())
        .frames(self.frames.clone())
        .pointer(self.pointer.clone())
        .config(ExecConfig {
            check_timeout: Duration::from_millis(200),
            allow_click: true,
            ..ExecConfig::default()
        })
    }

    /// The pixel route on, drive mode, the word gate.
    fn on(&self) -> Executor {
        self.builder(ExecMode::Drive, Arc::new(WordGate::new()))
            .pixel_route(true)
            .build()
    }

    fn path_of(&self, sel: &Selector) -> Vec<usize> {
        self.source()
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find_path(sel)
            .unwrap()
    }

    fn frame_for(&self, id: &str) {
        self.frames
            .set_path(&self.path_of(&Selector::id(id)), FRAME);
    }
}

fn press(id: &str) -> Step {
    Step::new(StepAction::AxPress(Selector::id(id)))
}

fn run(exec: &Executor, s: &Step) -> StepOutcome {
    exec.run_step(s, &SlotValues::new(), &context(), 0, &CancelToken::new())
}

fn notes(out: &StepOutcome) -> String {
    out.notes.join(" | ")
}

#[test]
fn with_the_route_on_a_press_without_accessibility_press_is_one_click_at_the_centre() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let exec = rig.on();
    assert!(exec.pixel_route());
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(rig.pointer.clicks(), 1);
    assert_eq!(rig.pointer.points(), vec![CENTRE]);
    assert_eq!(
        rig.sink.presses.load(Ordering::SeqCst),
        1,
        "the press first"
    );
    assert!(rig.world.model().muted());
    assert_eq!(out.deliveries, 1);
    assert!(notes(&out).contains("pixel click"), "{}", notes(&out));
}

#[test]
fn a_click_step_whose_sink_has_no_means_falls_back_to_the_pixel_route() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let exec = rig.on();
    // The fixture's own pixel clicks are off: its sink answers Unsupported.
    let out = run(
        &exec,
        &Step::new(StepAction::Click(Selector::id(ids::MUTE))).expecting(MUTED),
    );
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(rig.pointer.clicks(), 1);
}

#[test]
fn the_point_reaches_no_record_no_note_and_no_outcome() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let out = run(&rig.on(), &press(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let records = serde_json::to_string(&rig.recorder.records()).unwrap();
    let printed = format!("{out:?} {records}");
    for n in ["7311", "8435", "7123", "8231"] {
        assert!(!printed.contains(n), "{n} leaked");
    }
}

#[test]
fn off_by_default_nothing_changes_and_nothing_is_clicked() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    // Pointer and frames set, switch untouched.
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(WordGate::new()))
        .build();
    assert!(!exec.pixel_route());
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::Unsupported(_)))
        ),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(!notes(&out).contains("pixel"), "{}", notes(&out));
    // Switched off explicitly, the same.
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(WordGate::new()))
        .pixel_route(false)
        .build();
    run(&exec, &press(ids::MUTE));
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(!rig.world.model().muted());
}

#[test]
fn no_frame_or_an_empty_frame_fails_visibly_with_no_click() {
    let rig = rig();
    let exec = rig.on();
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::NotFound(_)))
        ),
        "{:?}",
        out.status
    );
    assert!(notes(&out).contains("frame"), "{}", notes(&out));
    let path = rig.path_of(&Selector::id(ids::MUTE));
    for empty in [
        Frame { w: 0.0, ..FRAME },
        Frame { h: 0.0, ..FRAME },
        Frame {
            x: f64::NAN,
            ..FRAME
        },
    ] {
        rig.frames.set_path(&path, empty);
        let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
        assert!(
            matches!(out.status, StepStatus::Failed(_)),
            "{:?}",
            out.status
        );
    }
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(!rig.world.model().muted());
}

#[test]
fn never_for_a_secure_field() {
    let rig = rig();
    rig.frame_for(ids::PASSWORD);
    // A gate that allows it outright: the secure state alone refuses.
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(AllowAll))
        .pixel_route(true)
        .build();
    let out = run(&exec, &press(ids::PASSWORD));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(notes(&out).contains("secure"), "{}", notes(&out));
}

#[test]
fn never_in_a_dry_run() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let exec = rig
        .builder(ExecMode::DryRun, Arc::new(WordGate::new()))
        .pixel_route(true)
        .build();
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::DryRun);
    assert_eq!(rig.pointer.clicks(), 0);
    assert_eq!(rig.frames.reads(), 0, "no frame read either");
}

#[test]
fn never_in_background_mode() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let exec = rig
        .builder(ExecMode::Background, Arc::new(WordGate::new()))
        .pixel_route(true)
        .build();
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
}

#[test]
fn never_when_the_gate_did_not_allow_the_step() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    // Confirmed by the user, but not allowed by the gate outright.
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(ConfirmAll))
        .pixel_route(true)
        .build();
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(notes(&out).contains("gate"), "{}", notes(&out));
}

#[test]
fn never_at_the_menu_bar() {
    let menu_rig = rig_with(true);
    let item = Selector::id("view-menu");
    menu_rig.frames.set_path(&menu_rig.path_of(&item), FRAME);
    let out = run(&menu_rig.on(), &Step::new(StepAction::AxPress(item)));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(menu_rig.pointer.clicks(), 0);
    assert!(notes(&out).contains("menu"), "{}", notes(&out));

    // A point the window server places at the menu bar's level.
    let rig = rig();
    rig.frame_for(ids::MUTE);
    rig.pointer.set_window(Some(WindowAt {
        pid: PID,
        menu_bar: true,
    }));
    let out = run(&rig.on(), &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
}

#[test]
fn another_window_under_the_point_or_another_app_in_front_means_no_click() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let exec = rig.on();
    rig.pointer.set_window(Some(WindowAt {
        pid: PID + 1,
        menu_bar: false,
    }));
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert_eq!(
        out.status,
        StepStatus::Failed(ExecError::NotFrontmost(AppId::from(APP_ID)))
    );
    assert!(notes(&out).contains("covers"), "{}", notes(&out));
    // Unreadable is not proof.
    rig.pointer.set_window(None);
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    // Its window under the point, but another app in front.
    rig.pointer.set_window(Some(WindowAt {
        pid: PID,
        menu_bar: false,
    }));
    rig.pointer.set_front(Some(PID + 1));
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(!rig.world.model().muted());
}

#[test]
fn a_pixel_click_is_never_sent_again_after_a_timeout() {
    let rig = rig();
    rig.frame_for(ids::MUTE);
    // The click lands nowhere: the check times out on an unchanged state.
    rig.pointer.on_click(Arc::new(|| {}));
    let out = run(&rig.on(), &press(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.clicks(), 1, "one click, never two");
    assert_eq!(out.deliveries, 1);
    assert_eq!(out.record.retries, 0);
    assert_eq!(rig.sink.presses.load(Ordering::SeqCst), 1);
}

#[test]
fn the_kill_switch_stops_it() {
    // A stop already pressed: nothing at all.
    let first = rig();
    first.frame_for(ids::MUTE);
    first.kill.request_stop();
    let out = run(&first.on(), &press(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::Stopped);
    assert_eq!(first.pointer.clicks(), 0);

    // A stop pressed between the failed press and the click.
    let rig = rig();
    rig.frame_for(ids::MUTE);
    let source = rig.source();
    let exec = Executor::builder(
        rig.sink.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        rig.kill.clone(),
    )
    .mode(ExecMode::Drive)
    .frames(Arc::new(StopWhileReading {
        inner: rig.frames.clone(),
        kill: rig.kill.clone(),
    }))
    .pointer(rig.pointer.clone())
    .pixel_route(true)
    .build();
    let out = run(&exec, &press(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::Stopped, "{}", notes(&out));
    assert_eq!(rig.sink.presses.load(Ordering::SeqCst), 1);
    assert_eq!(rig.pointer.clicks(), 0);
    assert!(!rig.world.model().muted());
}
