//! Pointer gestures through the pixel route: right, middle, double, triple
//! and held clicks, drags and free-hand strokes. Off by default, and with
//! every refusal of the pixel route: dry run, background mode, a secure
//! field, the menu bar, a covered window, another app in front, a step the
//! gate did not allow outright. A stop or a failed post releases any button
//! held. The points never reach a record or a note.
//!
//! Everything runs on the in-memory fixture world, `FakeFrames` and
//! `FakePointer`: no real pointer moves.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ExecutorBuilder, FakePointer, Frame,
    ManualKillSwitch, MemoryRecorder, MouseButton, Pointer, PointerEvent, RunContext, ScreenPoint,
    StepOutcome, StepStatus, WindowAt, DRAG_SETTLE, MAX_HOLD_MS,
};
use reflex_ax::{EventChecker, FakeFrames};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PID: i32 = 4242;

/// Coordinates no fixture text or clock would hold by chance. The centre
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

/// A second element's frame, to the right; its centre is (9150, 8300).
const OTHER: Frame = Frame {
    x: 9050.0,
    y: 8200.0,
    w: 200.0,
    h: 200.0,
};
const OTHER_CENTRE: ScreenPoint = ScreenPoint {
    x: 9150.0,
    y: 8300.0,
};

const MUTED: &str = r#"value(id=mute) == "1""#;

fn context() -> RunContext {
    RunContext::new("r1", "pointer gestures", Tier::Reflex).with_app(APP_ID)
}

/// A drawing surface the fixture app does not have, added to every read of
/// its window: the only role a stroke is allowed on.
const CANVAS: &str = "canvas";

/// A drop target titled "Trash" whose identifier says nothing, also added
/// to every read of the window.
const DOCK_ITEM: &str = "dock-item";

/// The bundle id the fixture's trees are read under when the rig is native:
/// a reverse-DNS id not on the gate's web list, so with the fully read path
/// the gate judges the surface as native (D52).
const NATIVE_BUNDLE: &str = "com.example.fixture";

struct Source {
    world: Arc<FixtureWorld>,
    menu: bool,
    native: bool,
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
        if self.native {
            tree.app = AppId::from(NATIVE_BUNDLE);
        }
        let mut canvas = AxNode::new("Canvas");
        canvas.identifier = Some(CANVAS.into());
        let mut dock = AxNode::new("Button");
        dock.identifier = Some(DOCK_ITEM.into());
        dock.title = Some("Trash".into());
        if let Some(window) = tree.root.children.first_mut() {
            window.children.push(canvas);
            window.children.push(dock);
        }
        if self.menu {
            tree.root.children.push(menu_bar());
        }
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

/// The world as a sink that counts every action handed to it.
struct Counting {
    world: Arc<FixtureWorld>,
    calls: AtomicUsize,
}

impl InputSink for Counting {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.world.perform(app, action, background)
    }
}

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

struct Rig {
    world: Arc<FixtureWorld>,
    sink: Arc<Counting>,
    frames: Arc<FakeFrames>,
    pointer: Arc<FakePointer>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
    confirmer: Arc<AutoConfirmer>,
    menu: bool,
    native: bool,
}

/// A rig whose app the gate knows is native.
fn rig() -> Rig {
    rig_with(false)
}

/// A rig whose app the gate cannot place: the fixture's short app name is
/// not a bundle id, so the surface is unknown.
fn rig_unknown_surface() -> Rig {
    let mut rig = rig_with(false);
    rig.native = false;
    rig
}

fn rig_with(menu: bool) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig {
        sink: Arc::new(Counting {
            world: world.clone(),
            calls: AtomicUsize::new(0),
        }),
        world,
        frames: Arc::new(FakeFrames::new()),
        pointer: Arc::new(FakePointer::over(PID)),
        kill: Arc::new(ManualKillSwitch::new()),
        recorder: Arc::new(MemoryRecorder::new()),
        confirmer: Arc::new(AutoConfirmer::yes()),
        menu,
        native: true,
    };
    rig.frame_for(ids::MUTE, FRAME);
    rig.frame_for(CANVAS, FRAME);
    rig.frame_for(ids::SEARCH, OTHER);
    rig
}

impl Rig {
    fn source(&self) -> Arc<dyn AxSource> {
        Arc::new(Source {
            world: self.world.clone(),
            menu: self.menu,
            native: self.native,
        })
    }

    fn builder(&self, mode: ExecMode, gate: Arc<dyn SafetyGate>) -> ExecutorBuilder {
        let source = self.source();
        Executor::builder(
            self.sink.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            gate,
            self.confirmer.clone(),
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
        self.with(ExecMode::Drive, Arc::new(WordGate::new()))
    }

    fn with(&self, mode: ExecMode, gate: Arc<dyn SafetyGate>) -> Executor {
        self.builder(mode, gate).pixel_route(true).build()
    }

    fn path_of(&self, sel: &Selector) -> Vec<usize> {
        self.source()
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find_path(sel)
            .unwrap()
    }

    fn frame_for(&self, id: &str, frame: Frame) {
        self.frames
            .set_path(&self.path_of(&Selector::id(id)), frame);
    }
}

fn click(id: &str, button: MouseButton, count: u8, hold_ms: u32) -> Step {
    Step::new(StepAction::PointerClick {
        target: Selector::id(id),
        button,
        count,
        hold_ms,
    })
}

fn right(id: &str) -> Step {
    click(id, MouseButton::Right, 1, 0)
}

fn drag(from: &str, to: &str) -> StepAction {
    StepAction::Drag {
        from: Selector::id(from),
        to: Selector::id(to),
        from_at: None,
        to_at: None,
        hold_ms: 0,
    }
}

fn fp(x: f64, y: f64) -> FramePoint {
    FramePoint::new(x, y).unwrap()
}

fn stroke(id: &str, points: &[(f64, f64)]) -> Step {
    Step::new(StepAction::Stroke {
        target: Selector::id(id),
        points: points.iter().map(|&(x, y)| fp(x, y)).collect(),
    })
}

fn run(exec: &Executor, s: &Step) -> StepOutcome {
    exec.run_step(s, &SlotValues::new(), &context(), 0, &CancelToken::new())
}

fn notes(out: &StepOutcome) -> String {
    out.notes.join(" | ")
}

fn down(button: MouseButton, at: ScreenPoint, clicks: u8) -> PointerEvent {
    PointerEvent::Down { button, at, clicks }
}

fn up(button: MouseButton, at: ScreenPoint, clicks: u8) -> PointerEvent {
    PointerEvent::Up { button, at, clicks }
}

fn failed(out: &StepOutcome) -> bool {
    matches!(out.status, StepStatus::Failed(_))
}

fn inside(f: &Frame, p: ScreenPoint) -> bool {
    p.x >= f.x && p.x < f.x + f.w && p.y >= f.y && p.y < f.y + f.h
}

fn at(e: &PointerEvent) -> Option<ScreenPoint> {
    match *e {
        PointerEvent::Move(p)
        | PointerEvent::Down { at: p, .. }
        | PointerEvent::Up { at: p, .. }
        | PointerEvent::Drag { at: p, .. } => Some(p),
        PointerEvent::Wait(_) => None,
    }
}

// Clicks.

#[test]
fn a_right_click_is_one_move_then_right_down_and_up_at_the_centre() {
    let rig = rig();
    let out = run(&rig.on(), &right(ids::MUTE));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(
        rig.pointer.events(),
        vec![
            PointerEvent::Move(CENTRE),
            down(MouseButton::Right, CENTRE, 1),
            up(MouseButton::Right, CENTRE, 1),
        ]
    );
    assert_eq!(rig.sink.calls.load(Ordering::SeqCst), 0, "never the sink");
    assert_eq!(rig.pointer.clicks(), 0, "no plain click");
    assert_eq!(out.deliveries, 1);
    assert!(notes(&out).contains("pixel route"), "{}", notes(&out));
}

#[test]
fn a_double_and_a_triple_click_count_their_clicks() {
    let first = rig();
    let out = run(&first.on(), &click(ids::MUTE, MouseButton::Left, 2, 0));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let l = MouseButton::Left;
    assert_eq!(
        first.pointer.events(),
        vec![
            PointerEvent::Move(CENTRE),
            down(l, CENTRE, 1),
            up(l, CENTRE, 1),
            down(l, CENTRE, 2),
            up(l, CENTRE, 2),
        ]
    );
    let rig = rig();
    let out = run(&rig.on(), &click(ids::MUTE, MouseButton::Left, 3, 0));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(rig.pointer.posted().len(), 7);
    assert_eq!(rig.pointer.posted()[6], up(l, CENTRE, 3));
}

#[test]
fn a_middle_click_uses_the_middle_button() {
    let rig = rig();
    let out = run(&rig.on(), &click(ids::MUTE, MouseButton::Middle, 1, 0));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(
        rig.pointer.posted(),
        vec![
            PointerEvent::Move(CENTRE),
            down(MouseButton::Middle, CENTRE, 1),
            up(MouseButton::Middle, CENTRE, 1),
        ]
    );
}

#[test]
fn a_hold_keeps_the_button_down_for_its_duration() {
    let rig = rig();
    let out = run(&rig.on(), &click(ids::MUTE, MouseButton::Left, 1, 800));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(
        rig.pointer.events(),
        vec![
            PointerEvent::Move(CENTRE),
            down(MouseButton::Left, CENTRE, 1),
            PointerEvent::Wait(Duration::from_millis(800)),
            up(MouseButton::Left, CENTRE, 1),
        ]
    );
}

#[test]
fn a_gesture_that_changes_the_app_passes_its_check() {
    let rig = rig();
    // The app mutes on a right button release, as a stand-in for an effect.
    let w = rig.world.clone();
    rig.pointer.on_event(Arc::new(move |e| {
        if matches!(e, PointerEvent::Up { .. }) {
            let _ = w.perform(
                Some(&AppId::from(APP_ID)),
                &StepAction::AxPress(Selector::id(ids::MUTE)),
                false,
            );
        }
    }));
    let out = run(&rig.on(), &right(ids::MUTE).expecting(MUTED));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert!(rig.world.model().muted());
}

#[test]
fn click_counts_and_holds_out_of_bounds_are_refused_before_the_gate() {
    let rig = rig();
    let exec = rig.on();
    for step in [
        click(ids::MUTE, MouseButton::Left, 0, 0),
        click(ids::MUTE, MouseButton::Left, 4, 0),
        click(ids::MUTE, MouseButton::Left, 2, 500),
        click(ids::MUTE, MouseButton::Left, 1, MAX_HOLD_MS + 1),
        stroke(ids::MUTE, &[]),
    ] {
        let out = run(&exec, &step);
        assert!(
            matches!(
                out.status,
                StepStatus::Failed(ExecError::Act(ActError::Invalid(_)))
            ),
            "{step:?}: {:?}",
            out.status
        );
    }
    let mut long = Step::new(drag(ids::MUTE, ids::SEARCH));
    if let StepAction::Drag { hold_ms, .. } = &mut long.action {
        *hold_ms = MAX_HOLD_MS + 1;
    }
    assert!(failed(&run(&exec, &long)));
    assert!(rig.pointer.events().is_empty());
}

// Drags.

#[test]
fn a_drag_presses_holds_moves_along_a_short_path_and_releases_on_the_target() {
    let rig = rig();
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let events = rig.pointer.events();
    let l = MouseButton::Left;
    assert_eq!(events[0], PointerEvent::Move(CENTRE));
    assert_eq!(events[1], down(l, CENTRE, 1));
    assert_eq!(events[2], PointerEvent::Wait(DRAG_SETTLE));
    assert_eq!(*events.last().unwrap(), up(l, OTHER_CENTRE, 1));
    let moves: Vec<ScreenPoint> = events
        .iter()
        .filter_map(|e| match *e {
            PointerEvent::Drag { button, at } => {
                assert_eq!(button, l);
                Some(at)
            }
            _ => None,
        })
        .collect();
    assert!((6..=40).contains(&moves.len()), "{}", moves.len());
    assert_eq!(*moves.last().unwrap(), OTHER_CENTRE);
    // A straight path, always moving towards the drop target.
    for w in moves.windows(2) {
        assert!(w[1].x > w[0].x && w[1].y < w[0].y, "{w:?}");
    }
    // Only one button goes down, and it is released once.
    let downs = events
        .iter()
        .filter(|e| matches!(e, PointerEvent::Down { .. }))
        .count();
    let ups = events
        .iter()
        .filter(|e| matches!(e, PointerEvent::Up { .. }))
        .count();
    assert_eq!((downs, ups), (1, 1));
}

#[test]
fn a_drag_starts_and_ends_at_points_given_as_fractions_of_the_frames() {
    let rig = rig();
    let step = Step::new(StepAction::Drag {
        from: Selector::id(ids::MUTE),
        to: Selector::id(ids::SEARCH),
        from_at: Some(fp(0.0, 0.0)),
        to_at: Some(fp(1.0, 0.5)),
        hold_ms: 300,
    });
    let out = run(&rig.on(), &step);
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let posted = rig.pointer.posted();
    // One point inside each edge, so the corner is on the element.
    let start = ScreenPoint {
        x: FRAME.x + 1.0,
        y: FRAME.y + 1.0,
    };
    let end = ScreenPoint {
        x: OTHER.x + OTHER.w - 1.0,
        y: OTHER.y + OTHER.h / 2.0,
    };
    assert_eq!(posted[0], PointerEvent::Move(start));
    assert_eq!(*posted.last().unwrap(), up(MouseButton::Left, end, 1));
    assert!(inside(&FRAME, start) && inside(&OTHER, end));
    // The hold replaces the settle when longer.
    assert_eq!(
        rig.pointer.events()[2],
        PointerEvent::Wait(Duration::from_millis(300))
    );
}

#[test]
fn a_drag_onto_a_risky_element_needs_the_allowance_of_a_press_there() {
    let rig = rig();
    rig.frame_for(ids::DELETE, OTHER);
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::DELETE)));
    assert!(failed(&out), "{:?}", out.status);
    assert!(notes(&out).contains("gate"), "{}", notes(&out));
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.confirmer.calls(), 0, "refused before anyone is asked");
}

#[test]
fn a_drag_whose_drop_target_is_missing_fails_as_not_found() {
    let rig = rig();
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, "no-such-element")));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::NotFound(_)))
        ),
        "{:?}",
        out.status
    );
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn a_drag_with_no_frame_for_its_drop_target_posts_nothing() {
    let rig = rig();
    rig.frames.set_path(
        &rig.path_of(&Selector::id(ids::SEARCH)),
        Frame { w: 0.0, ..OTHER },
    );
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::NotFound(_)))
        ),
        "{:?}",
        out.status
    );
    assert!(rig.pointer.events().is_empty());
}

// Strokes.

#[test]
fn a_stroke_draws_through_its_points_inside_the_frame_with_the_button_held() {
    let rig = rig();
    let pts = [(0.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.5, 0.25)];
    let out = run(&rig.on(), &stroke(CANVAS, &pts));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let posted = rig.pointer.posted();
    let l = MouseButton::Left;
    let screen = |x: f64, y: f64| ScreenPoint {
        x: FRAME.x + 1.0 + x * (FRAME.w - 2.0),
        y: FRAME.y + 1.0 + y * (FRAME.h - 2.0),
    };
    assert_eq!(posted[0], PointerEvent::Move(screen(0.0, 0.0)));
    assert_eq!(posted[1], down(l, screen(0.0, 0.0), 1));
    assert_eq!(*posted.last().unwrap(), up(l, screen(0.5, 0.25), 1));
    // Every point of the stroke is inside the element's frame.
    for e in &posted {
        let p = at(e).unwrap();
        assert!(inside(&FRAME, p), "{p:?} outside");
    }
    // Every given point is passed through, in order, with the button held.
    let drags: Vec<ScreenPoint> = posted
        .iter()
        .filter_map(|e| match *e {
            PointerEvent::Drag { button, at } => {
                assert_eq!(button, l);
                Some(at)
            }
            _ => None,
        })
        .collect();
    let mut found = 0;
    for &(x, y) in &pts[1..] {
        let want = screen(x, y);
        let i = drags[found..]
            .iter()
            .position(|p| (p.x - want.x).abs() < 1e-6 && (p.y - want.y).abs() < 1e-6)
            .unwrap_or_else(|| panic!("{want:?} not passed through"));
        found += i + 1;
    }
    // Consecutive moves stay close: a line the app draws follows the stroke.
    for w in drags.windows(2) {
        let d = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        assert!(d <= 6.0 + 1e-9, "{d}");
    }
}

#[test]
fn a_one_point_stroke_is_a_dot() {
    let rig = rig();
    let out = run(&rig.on(), &stroke(CANVAS, &[(0.5, 0.5)]));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let l = MouseButton::Left;
    assert_eq!(
        rig.pointer.posted(),
        vec![
            PointerEvent::Move(CENTRE),
            down(l, CENTRE, 1),
            up(l, CENTRE, 1),
        ]
    );
}

#[test]
fn a_stroke_part_of_which_is_covered_by_another_window_posts_nothing() {
    let rig = rig();
    // Another app's window covers the bottom half of the canvas.
    let mid = FRAME.y + FRAME.h / 2.0;
    rig.pointer
        .set_window_at(Some(Arc::new(move |p: ScreenPoint| {
            Some(WindowAt {
                pid: if p.y > mid { PID + 1 } else { PID },
                menu_bar: false,
            })
        })));
    let out = run(&rig.on(), &stroke(CANVAS, &[(0.1, 0.1), (0.9, 0.9)]));
    assert_eq!(
        out.status,
        StepStatus::Failed(ExecError::NotFrontmost(AppId::from(APP_ID)))
    );
    assert!(notes(&out).contains("covers"), "{}", notes(&out));
    assert!(rig.pointer.events().is_empty());
    assert!(rig.pointer.window_reads() > 2, "every point is looked at");
}

#[test]
fn a_drag_path_over_another_window_posts_nothing() {
    let rig = rig();
    // A window of another app sits between the two elements.
    let gap = (FRAME.x + FRAME.w, OTHER.x);
    rig.pointer
        .set_window_at(Some(Arc::new(move |p: ScreenPoint| {
            Some(WindowAt {
                pid: if p.x > gap.0 + 50.0 && p.x < gap.1 - 50.0 {
                    PID + 1
                } else {
                    PID
                },
                menu_bar: false,
            })
        })));
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert!(failed(&out), "{:?}", out.status);
    assert!(rig.pointer.events().is_empty());
}

// The gate.

#[test]
fn a_right_click_is_judged_as_opening_a_menu_and_a_left_click_as_a_press() {
    // An element with no label: a press of it is unknown, so the gate asks;
    // on a native surface a right click only opens its context menu.
    let first = rig();
    first.frame_for(ids::TRANSCRIPT, OTHER);
    let out = run(&first.on(), &right(ids::TRANSCRIPT));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(first.pointer.posted().len(), 3);

    let rig = rig();
    rig.frame_for(ids::TRANSCRIPT, OTHER);
    for step in [
        click(ids::TRANSCRIPT, MouseButton::Left, 2, 0),
        click(ids::TRANSCRIPT, MouseButton::Middle, 1, 0),
        click(ids::TRANSCRIPT, MouseButton::Left, 1, 500),
        stroke(ids::TRANSCRIPT, &[(0.1, 0.1), (0.2, 0.2)]),
        Step::new(drag(ids::TRANSCRIPT, ids::MUTE)),
        Step::new(drag(ids::MUTE, ids::TRANSCRIPT)),
    ] {
        let out = run(&rig.on(), &step);
        assert!(failed(&out), "{step:?}: {:?}", out.status);
        assert!(notes(&out).contains("gate"), "{}", notes(&out));
    }
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn a_native_right_click_on_a_risky_label_opens_its_menu() {
    // A right click on a native surface opens a context menu and activates
    // nothing, so "Delete" does not ask; the item chosen next would be its
    // own step, judged as a press.
    let rig = rig();
    rig.frame_for(ids::DELETE, OTHER);
    let out = run(&rig.on(), &right(ids::DELETE));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    assert_eq!(
        rig.pointer.posted(),
        vec![
            PointerEvent::Move(OTHER_CENTRE),
            down(MouseButton::Right, OTHER_CENTRE, 1),
            up(MouseButton::Right, OTHER_CENTRE, 1),
        ]
    );
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn off_a_known_native_surface_a_right_click_is_judged_as_a_press() {
    // The surface is unknown (D52): a page may handle a right click itself,
    // so "Delete" and an element with nothing to read ask, and the pixel
    // route refuses before anyone is asked.
    let rig = rig_unknown_surface();
    rig.frame_for(ids::DELETE, OTHER);
    rig.frame_for(ids::TRANSCRIPT, OTHER);
    for id in [ids::DELETE, ids::TRANSCRIPT] {
        let out = run(&rig.on(), &right(id));
        assert!(failed(&out), "{id}: {:?}", out.status);
        assert!(notes(&out).contains("gate"), "{}", notes(&out));
    }
    // A stroke on the canvas asks there too.
    let out = run(&rig.on(), &stroke(CANVAS, &[(0.1, 0.1)]));
    assert!(failed(&out), "{:?}", out.status);
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn a_drop_on_the_trash_asks_even_when_the_trash_is_found_by_identifier() {
    // A click on "Trash" opens it; a drop on it deletes. The step names the
    // drop target by an identifier that says nothing: the gate is given the
    // title of the element found.
    let rig = rig();
    rig.frame_for(DOCK_ITEM, OTHER);
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, DOCK_ITEM)));
    assert!(failed(&out), "{:?}", out.status);
    let gate = out.record.gate.as_ref().expect("the gate judged it");
    assert!(
        gate.reasons.contains(&"drop:trash".to_owned()),
        "{:?}",
        gate.reasons
    );
    assert!(rig.pointer.events().is_empty());
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
}

/// A button found by part of its title.
fn partial(part: &str) -> Selector {
    Selector {
        title_contains: Some(part.into()),
        ..Selector::role("Button")
    }
}

#[test]
fn a_partial_title_is_judged_on_the_whole_title_of_the_element_found() {
    let rig = rig();
    rig.frame_for(DOCK_ITEM, OTHER);
    rig.frame_for(ids::DELETE, OTHER);
    let reasons = |out: &StepOutcome| out.record.gate.as_ref().unwrap().reasons.clone();
    // A drop target found by "Tras" is the Trash.
    let to_trash = StepAction::Drag {
        from: Selector::id(ids::MUTE),
        to: partial("Tras"),
        from_at: None,
        to_at: None,
        hold_ms: 0,
    };
    let out = run(&rig.on(), &Step::new(to_trash));
    assert!(failed(&out), "{:?}", out.status);
    assert!(
        reasons(&out).contains(&"drop:trash".to_owned()),
        "{:?}",
        reasons(&out)
    );
    // A drop target found with no title has nothing to read.
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::TRANSCRIPT)));
    assert!(failed(&out), "{:?}", out.status);
    assert!(
        reasons(&out).contains(&"drop:unknown-target".to_owned()),
        "{:?}",
        reasons(&out)
    );
    // A source, a double click and a stroke found by "Del" are "Delete".
    let from_delete = StepAction::Drag {
        from: partial("Del"),
        to: Selector::id(ids::SEARCH),
        from_at: None,
        to_at: None,
        hold_ms: 0,
    };
    let double = StepAction::PointerClick {
        target: partial("Del"),
        button: MouseButton::Left,
        count: 2,
        hold_ms: 0,
    };
    let stroke_on = StepAction::Stroke {
        target: partial("Del"),
        points: vec![fp(0.1, 0.1)],
    };
    for action in [from_delete, double, stroke_on] {
        let out = run(&rig.on(), &Step::new(action.clone()));
        assert!(failed(&out), "{action:?}: {:?}", out.status);
        assert!(
            reasons(&out).contains(&"word:delete".to_owned()),
            "{action:?}: {:?}",
            reasons(&out)
        );
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn a_stroke_is_judged_by_the_gate_alone_and_only_a_drawing_surface_passes() {
    // The canvas has no title: a press of it would be unknown and ask, but a
    // stroke on a native drawing surface passes. Anything else asks.
    let rig = rig();
    let out = run(&rig.on(), &stroke(CANVAS, &[(0.1, 0.1), (0.2, 0.2)]));
    assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
    let posted = rig.pointer.posted().len();
    for id in [ids::MUTE, ids::DELETE] {
        rig.frame_for(id, OTHER);
        let out = run(&rig.on(), &stroke(id, &[(0.1, 0.1)]));
        assert!(failed(&out), "{id}: {:?}", out.status);
        assert!(notes(&out).contains("gate"), "{}", notes(&out));
    }
    assert_eq!(rig.pointer.posted().len(), posted);
}

#[test]
fn never_when_the_gate_did_not_allow_the_gesture() {
    let rig = rig();
    let exec = rig.with(ExecMode::Drive, Arc::new(ConfirmAll));
    for step in [
        right(ids::MUTE),
        Step::new(drag(ids::MUTE, ids::SEARCH)),
        stroke(CANVAS, &[(0.1, 0.1)]),
    ] {
        let out = run(&exec, &step);
        assert!(failed(&out), "{:?}", out.status);
        assert!(notes(&out).contains("gate"), "{}", notes(&out));
    }
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.confirmer.calls(), 0, "nobody is asked for nothing");
}

// The refusals of the pixel route.

fn every_gesture() -> Vec<Step> {
    vec![
        right(ids::MUTE),
        click(ids::MUTE, MouseButton::Left, 2, 0),
        Step::new(drag(ids::MUTE, ids::SEARCH)),
        stroke(CANVAS, &[(0.1, 0.1), (0.9, 0.9)]),
    ]
}

#[test]
fn off_by_default_nothing_is_posted_and_the_sink_is_never_asked() {
    let rig = rig();
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(WordGate::new()))
        .build();
    assert!(!exec.pixel_route());
    for step in every_gesture() {
        let out = run(&exec, &step);
        assert!(
            matches!(
                out.status,
                StepStatus::Failed(ExecError::Act(ActError::Unsupported(_)))
            ),
            "{:?}",
            out.status
        );
        assert!(notes(&out).contains("off"), "{}", notes(&out));
    }
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.frames.reads(), 0);
    assert_eq!(rig.sink.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn refused_when_clicks_are_disabled() {
    let rig = rig();
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(WordGate::new()))
        .config(ExecConfig {
            allow_click: false,
            ..ExecConfig::default()
        })
        .pixel_route(true)
        .build();
    for step in every_gesture() {
        assert_eq!(
            run(&exec, &step).status,
            StepStatus::Failed(ExecError::ClickDisabled)
        );
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn never_in_a_dry_run() {
    let rig = rig();
    let exec = rig.with(ExecMode::DryRun, Arc::new(WordGate::new()));
    for step in every_gesture() {
        assert_eq!(run(&exec, &step).status, StepStatus::DryRun);
    }
    assert!(rig.pointer.events().is_empty());
    assert_eq!(rig.frames.reads(), 0);
}

#[test]
fn never_in_background_mode() {
    let rig = rig();
    let exec = rig.with(ExecMode::Background, Arc::new(WordGate::new()));
    for step in every_gesture() {
        let out = run(&exec, &step);
        assert!(failed(&out), "{:?}", out.status);
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn never_on_a_secure_field_at_either_end() {
    let rig = rig();
    rig.frame_for(ids::PASSWORD, OTHER);
    // A gate that allows everything: the secure state alone refuses.
    let exec = rig.with(ExecMode::Drive, Arc::new(AllowAll));
    for step in [
        right(ids::PASSWORD),
        stroke(ids::PASSWORD, &[(0.5, 0.5)]),
        Step::new(drag(ids::PASSWORD, ids::MUTE)),
        Step::new(drag(ids::MUTE, ids::PASSWORD)),
    ] {
        let out = run(&exec, &step);
        assert!(failed(&out), "{step:?}: {:?}", out.status);
        assert!(notes(&out).contains("secure"), "{}", notes(&out));
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn never_at_the_menu_bar() {
    let rig = rig_with(true);
    let item = Selector::id("view-menu");
    rig.frames.set_path(&rig.path_of(&item), OTHER);
    let exec = rig.with(ExecMode::Drive, Arc::new(AllowAll));
    for step in [
        right("view-menu"),
        Step::new(drag(ids::MUTE, "view-menu")),
        Step::new(drag("view-menu", ids::MUTE)),
    ] {
        let out = run(&exec, &step);
        assert!(failed(&out), "{:?}", out.status);
        assert!(notes(&out).contains("menu"), "{}", notes(&out));
    }
    // A point the window server places at the menu bar's level.
    rig.pointer.set_window(Some(WindowAt {
        pid: PID,
        menu_bar: true,
    }));
    for step in every_gesture() {
        assert!(failed(&run(&exec, &step)));
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn another_window_or_another_app_in_front_means_nothing_is_posted() {
    let rig = rig();
    let exec = rig.on();
    rig.pointer.set_window(Some(WindowAt {
        pid: PID + 1,
        menu_bar: false,
    }));
    for step in every_gesture() {
        let out = run(&exec, &step);
        assert_eq!(
            out.status,
            StepStatus::Failed(ExecError::NotFrontmost(AppId::from(APP_ID)))
        );
    }
    rig.pointer.set_window(None);
    for step in every_gesture() {
        assert!(failed(&run(&exec, &step)));
    }
    rig.pointer.set_window(Some(WindowAt {
        pid: PID,
        menu_bar: false,
    }));
    rig.pointer.set_front(Some(PID + 1));
    for step in every_gesture() {
        assert!(failed(&run(&exec, &step)));
    }
    assert!(rig.pointer.events().is_empty());
}

// Stops, failures, records.

#[test]
fn a_stop_during_a_drag_releases_the_button_and_posts_nothing_more() {
    let rig = rig();
    let kill = rig.kill.clone();
    rig.pointer.on_event(Arc::new(move |e| {
        if matches!(e, PointerEvent::Down { .. }) {
            kill.request_stop();
        }
    }));
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert_eq!(out.status, StepStatus::Stopped, "{}", notes(&out));
    let l = MouseButton::Left;
    assert_eq!(
        rig.pointer.events(),
        vec![
            PointerEvent::Move(CENTRE),
            down(l, CENTRE, 1),
            up(l, CENTRE, 1),
        ]
    );
}

#[test]
fn a_stop_during_a_hold_releases_the_button() {
    let rig = rig();
    let kill = rig.kill.clone();
    rig.pointer.on_event(Arc::new(move |e| {
        if matches!(e, PointerEvent::Down { .. }) {
            kill.request_stop();
        }
    }));
    let out = run(&rig.on(), &click(ids::MUTE, MouseButton::Left, 1, 5_000));
    assert_eq!(out.status, StepStatus::Stopped, "{}", notes(&out));
    let posted = rig.pointer.posted();
    assert_eq!(posted.last(), Some(&up(MouseButton::Left, CENTRE, 1)));
    assert_eq!(posted.len(), 3);
}

#[test]
fn a_stop_already_pressed_posts_nothing() {
    let rig = rig();
    rig.kill.request_stop();
    for step in every_gesture() {
        assert_eq!(run(&rig.on(), &step).status, StepStatus::Stopped);
    }
    assert!(rig.pointer.events().is_empty());
}

#[test]
fn a_post_that_fails_part_way_releases_the_button() {
    let rig = rig();
    // Move, down and the first drag go out; the second drag fails.
    rig.pointer
        .fail_after(3, ActError::Platform("event refused".into()));
    let out = run(&rig.on(), &Step::new(drag(ids::MUTE, ids::SEARCH)));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::Platform(_)))
        ),
        "{:?}",
        out.status
    );
    let posted = rig.pointer.posted();
    assert_eq!(posted.len(), 4, "{posted:?}");
    assert!(matches!(posted[2], PointerEvent::Drag { .. }));
    let PointerEvent::Drag { at: last, .. } = posted[2] else {
        unreachable!()
    };
    assert_eq!(posted[3], up(MouseButton::Left, last, 1));
    assert!(notes(&out).contains("released"), "{}", notes(&out));
}

/// A pointer that posts single clicks only.
struct ClicksOnly(FakePointer);

impl Pointer for ClicksOnly {
    fn front_pid(&self) -> Option<i32> {
        self.0.front_pid()
    }
    fn window_at(&self, point: ScreenPoint) -> Option<WindowAt> {
        self.0.window_at(point)
    }
    fn click(&self, point: ScreenPoint) -> Result<(), ActError> {
        self.0.click(point)
    }
}

#[test]
fn a_pointer_without_gestures_fails_the_step_visibly() {
    let rig = rig();
    let exec = rig
        .builder(ExecMode::Drive, Arc::new(WordGate::new()))
        .pointer(Arc::new(ClicksOnly(FakePointer::over(PID))))
        .pixel_route(true)
        .build();
    let out = run(&exec, &right(ids::MUTE));
    assert!(
        matches!(
            out.status,
            StepStatus::Failed(ExecError::Act(ActError::Unsupported(_)))
        ),
        "{:?}",
        out.status
    );
}

#[test]
fn a_gesture_is_never_sent_again_after_a_timeout() {
    let rig = rig();
    let out = run(&rig.on(), &right(ids::MUTE).expecting(MUTED));
    assert!(
        matches!(out.status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert_eq!(rig.pointer.posted().len(), 3, "one gesture, never two");
    assert_eq!(out.deliveries, 1);
    assert_eq!(out.record.retries, 0);
}

#[test]
fn no_point_reaches_a_record_a_note_or_the_outcome() {
    let rig = rig();
    let exec = rig.on();
    let mut printed = String::new();
    for step in every_gesture() {
        let out = run(&exec, &step);
        assert_eq!(out.status, StepStatus::Done, "{}", notes(&out));
        printed.push_str(&format!("{out:?}"));
    }
    printed.push_str(&serde_json::to_string(&rig.recorder.records()).unwrap());
    for n in ["7311", "8435", "7123", "8231", "9150", "9050", "8300"] {
        assert!(!printed.contains(n), "{n} leaked");
    }
}
