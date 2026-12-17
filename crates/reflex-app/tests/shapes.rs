//! Shapes over elements ("put a box around …", "point an arrow at …",
//! "label … as …", "number the …", "circle A and B") end to end in the
//! session, with the same fakes as tests/draw.rs: a fake accessibility
//! world, fake frames, a fake app control and a test-driven clock. Nothing
//! reads a real app or screen.
#![allow(dead_code)]

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, ManualKillSwitch, MemoryRecorder};
use reflex_app::draw::{DrawParts, FOLLOW_EVERY, HOLD_MS, RETRY_EVERY};
use reflex_app::events::{CircleFrame, ShapeKind};
use reflex_app::locate::CivilTime;
use reflex_app::protocol::{encode, Out};
use reflex_app::session::PointerParts;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_ax::{Frame, FrameError, FrameReader, FrameTarget};
use reflex_store::InstalledApp;
use reflex_types::{
    ActError, AppId, AudioClip, AxError, AxEvent, AxNode, AxSource, AxTree, Confirmer, ExecMode,
    GateDecision, Transcriber, TranscriptEvent, UtteranceSound, VoiceError,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAIL: &str = "com.example.mail";
const CALENDAR: &str = "com.example.calendar";

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

/// Apps, their windows and which one is in front.
#[derive(Default)]
struct World {
    front: Mutex<Option<AppId>>,
    trees: Mutex<HashMap<String, AxTree>>,
    running: Mutex<HashMap<String, bool>>,
    snapshots: Mutex<Vec<String>>,
}

impl World {
    fn set_tree(&self, app: &str, root: AxNode) {
        self.trees
            .lock()
            .unwrap()
            .insert(app.into(), tree(app, root));
        self.running.lock().unwrap().insert(app.into(), true);
    }
    fn snapshots_of(&self, app: &str) -> usize {
        self.snapshots
            .lock()
            .unwrap()
            .iter()
            .filter(|a| *a == app)
            .count()
    }
}

impl AxSource for World {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.front
            .lock()
            .unwrap()
            .clone()
            .ok_or(AxError::AppNotFound(AppId::from("none")))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.snapshots.lock().unwrap().push(app.as_str().into());
        self.trees
            .lock()
            .unwrap()
            .get(app.as_str())
            .cloned()
            .ok_or(AxError::AppNotFound(app.clone()))
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events here".into()))
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        Ok(self
            .running
            .lock()
            .unwrap()
            .get(app.as_str())
            .copied()
            .unwrap_or(false))
    }
}

/// Frames by path; every read counted.
#[derive(Default)]
struct Frames {
    by_path: Mutex<HashMap<Vec<usize>, Frame>>,
    reads: AtomicUsize,
}

impl Frames {
    fn set(&self, path: &[usize], f: Frame) {
        self.by_path.lock().unwrap().insert(path.to_vec(), f);
    }
    fn remove(&self, path: &[usize]) {
        self.by_path.lock().unwrap().remove(path);
    }
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl FrameReader for Frames {
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        match target {
            FrameTarget::Path { path, .. } => Ok(self.by_path.lock().unwrap().get(*path).copied()),
            FrameTarget::Focused { .. } => Ok(None),
        }
    }
}

/// Brings apps forward on paper; never launches or quits one.
#[derive(Default)]
struct Apps {
    activated: Mutex<Vec<String>>,
}

impl AppControl for Apps {
    fn is_running(&self, _: &AppId) -> Result<bool, ActError> {
        Err(ActError::Unsupported("ask the world".into()))
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        panic!("{app} must never be launched");
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        panic!("{app} must never be quit");
    }
    fn activate(&self, app: &AppId) -> Result<(), ActError> {
        self.activated.lock().unwrap().push(app.as_str().into());
        Ok(())
    }
}

/// Runs at the n-th retry wait.
type OnRetry = Box<dyn FnMut(usize) + Send>;

/// Every wait of the session: recorded. A retry wait runs `on_retry`; a
/// follow wait blocks until the test lets one tick go (when gated).
#[derive(Default)]
struct Clock {
    waits: Mutex<Vec<Duration>>,
    on_retry: Mutex<Option<OnRetry>>,
    gated: bool,
    /// (follow waits entered, ticks let go, closed)
    gate: Mutex<(usize, usize, bool)>,
    moved: Condvar,
}

impl Clock {
    fn sleep(&self, d: Duration) {
        self.waits.lock().unwrap().push(d);
        if d == RETRY_EVERY {
            let n = self.retries();
            if let Some(f) = self.on_retry.lock().unwrap().as_mut() {
                f(n);
            }
        } else if d == FOLLOW_EVERY && self.gated {
            let mut g = self.gate.lock().unwrap();
            g.0 += 1;
            let me = g.0;
            self.moved.notify_all();
            while g.1 < me && !g.2 {
                g = self.moved.wait(g).unwrap();
            }
        }
    }
    fn retries(&self) -> usize {
        self.waits
            .lock()
            .unwrap()
            .iter()
            .filter(|d| **d == RETRY_EVERY)
            .count()
    }
    fn follow_waits(&self) -> usize {
        self.gate.lock().unwrap().0
    }
    /// Waits until the follower is in its `n`-th wait.
    fn wait_entered(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut g = self.gate.lock().unwrap();
        while g.0 < n {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the follower never waited {n} times");
            g = self.moved.wait_timeout(g, left).unwrap().0;
        }
    }
    /// Lets one follow tick go.
    fn tick(&self) {
        let mut g = self.gate.lock().unwrap();
        g.1 += 1;
        self.moved.notify_all();
    }
    fn close(&self) {
        self.gate.lock().unwrap().2 = true;
        self.moved.notify_all();
    }
}

/// A microphone that hears nothing by itself: the test sends the words.
struct Mic;

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Trees (invented content)
// ---------------------------------------------------------------------------

fn n(role: &str) -> AxNode {
    AxNode::new(role)
}

fn titled(role: &str, t: &str) -> AxNode {
    let mut x = n(role);
    x.title = Some(t.into());
    x
}

fn kids(mut x: AxNode, c: Vec<AxNode>) -> AxNode {
    x.children = c;
    x
}

fn desc(mut x: AxNode, d: &str) -> AxNode {
    x.description = Some(d.into());
    x
}

fn row(text: &str) -> AxNode {
    let mut t = n("StaticText");
    t.value = Some(text.into());
    kids(n("Row"), vec![kids(n("Cell"), vec![t])])
}

fn tree(app: &str, root: AxNode) -> AxTree {
    AxTree {
        app: AppId::from(app),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: None,
        frontmost: true,
        window_title: None,
        root,
    }
}

/// Paths:
/// - [0] window
///   - [0,0] toolbar: [0,0,0] Send, [0,0,1] Delete
///   - [0,1] scroll area > [0,1,0] table > rows [0,1,0,0] Ada, [0,1,0,1] Ben
///   - [0,2] Inbox group > [0,2,0] Archive
///   - [0,3] Drafts group > [0,3,0] Archive
fn mail() -> AxNode {
    kids(
        titled("Application", "Mail"),
        vec![kids(
            titled("Window", "Inbox"),
            vec![
                kids(
                    n("Toolbar"),
                    vec![titled("Button", "Send"), titled("Button", "Delete")],
                ),
                kids(
                    n("ScrollArea"),
                    vec![kids(
                        n("Table"),
                        vec![row("Ada Example"), row("Ben Sample")],
                    )],
                ),
                kids(desc(n("Group"), "Inbox"), vec![titled("Button", "Archive")]),
                kids(
                    desc(n("Group"), "Drafts"),
                    vec![titled("Button", "Archive")],
                ),
            ],
        )],
    )
}

/// [0] window > [0,0] Standup (this morning), [0,1] Design review (this
/// afternoon).
fn calendar() -> AxNode {
    kids(
        titled("Application", "Calendar"),
        vec![kids(
            titled("Window", "Calendar"),
            vec![
                desc(
                    titled("Button", "Standup"),
                    "December 16, 2026 at 8:00 AM to 8:15 AM",
                ),
                desc(
                    titled("Button", "Design review"),
                    "December 16, 2026 at 4:00 PM to 5:00 PM",
                ),
            ],
        )],
    )
}

fn f(x: f64, y: f64, w: f64, h: f64) -> Frame {
    Frame { x, y, w, h }
}

const SEND: [usize; 3] = [0, 0, 0];
const SEND_AT: Frame = Frame {
    x: 10.0,
    y: 10.0,
    w: 60.0,
    h: 24.0,
};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct H {
    session: Session,
    world: Arc<World>,
    frames: Arc<Frames>,
    apps: Arc<Apps>,
    clock: Arc<Clock>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(mode: ExecMode, gated: bool, hold_ms: u64) -> H {
    let world = Arc::new(World::default());
    world.set_tree(MAIL, mail());
    *world.front.lock().unwrap() = Some(AppId::from(MAIL));
    let frames = Arc::new(Frames::default());
    frames.set(&[0], f(0.0, 0.0, 1000.0, 800.0));
    frames.set(&SEND, SEND_AT);
    frames.set(&[0, 1], f(0.0, 50.0, 1000.0, 300.0));
    frames.set(&[0, 1, 0, 0], f(0.0, 60.0, 1000.0, 20.0));
    // Below the scroll area's bottom: scrolled out of view.
    frames.set(&[0, 1, 0, 1], f(0.0, 400.0, 1000.0, 20.0));
    frames.set(&[0, 2, 0], f(100.0, 500.0, 80.0, 24.0));
    frames.set(&[0, 3, 0], f(100.0, 600.0, 80.0, 24.0));
    let apps = Arc::new(Apps::default());
    let clock = Arc::new(Clock {
        gated,
        ..Default::default()
    });
    let kill = Arc::new(ManualKillSwitch::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        Arc::new(FixtureWorld::new()),
        mode,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.source = world.clone();
    parts.loader = Arc::new(FixtureLoader::new().unwrap().with_installed(vec![
        InstalledApp {
            name: "Mail".into(),
            bundle_id: MAIL.into(),
            path: PathBuf::from("Mail.app"),
        },
        InstalledApp {
            name: "Calendar".into(),
            bundle_id: CALENDAR.into(),
            path: PathBuf::from("Calendar.app"),
        },
    ]));
    parts.apps = Some(apps.clone());
    parts.kill = kill.clone();
    parts.transcriber = Some(Arc::new(Mic));
    parts.pointer = PointerParts {
        enabled: false,
        frames: Some(frames.clone()),
    };
    let c = clock.clone();
    parts.draw = DrawParts {
        sleep: Arc::new(move |d| c.sleep(d)),
        now: Some(Arc::new(|| CivilTime::new(2026, 12, 16, 9, 0))),
        displays: Some(Arc::new(|| vec![f(0.0, 0.0, 1440.0, 900.0)])),
        hold_ms,
        source: None,
    };
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        world,
        frames,
        apps,
        clock,
        kill,
        recorder,
        events,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.session.handle(Input::Typed(text.into()));
    }
    fn all(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    fn circles(&self) -> Vec<UiEvent> {
        self.all()
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    UiEvent::Circle { .. } | UiEvent::CircleMove(_) | UiEvent::CircleClear
                )
            })
            .collect()
    }
    fn replies(&self) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|e| match e {
                UiEvent::Reply { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }
    fn last_status(&self) -> Status {
        self.all()
            .into_iter()
            .rev()
            .find_map(|e| match e {
                UiEvent::Status(s) if s.is_final() => Some(s),
                _ => None,
            })
            .expect("a final status")
    }
    fn clear(&self) {
        self.events.lock().unwrap().clear();
    }
    /// Waits until an event matching `p` was sent.
    fn wait_for(&self, p: impl Fn(&UiEvent) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.all().iter().any(&p) {
            assert!(Instant::now() < deadline, "never sent: {:?}", self.all());
            std::thread::yield_now();
        }
    }
}

impl Drop for H {
    fn drop(&mut self) {
        self.clock.close();
    }
}

fn shapes(h: &H) -> Vec<reflex_app::events::Shape> {
    h.all()
        .into_iter()
        .filter_map(|e| match e {
            UiEvent::Shape(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn a_box_is_drawn_round_the_element_and_followed() {
    let mut h = harness(ExecMode::Drive, true, HOLD_MS);
    h.typed("put a box around the send button");
    let s = shapes(&h);
    assert_eq!(s.len(), 1, "{:?}", h.all());
    assert_eq!(s[0].kind, ShapeKind::Box);
    assert_eq!(s[0].frame, CircleFrame::of(SEND_AT));
    assert_eq!(s[0].label.as_deref(), Some("Send"));
    assert_eq!(s[0].number, None);
    assert!(h.circles().is_empty(), "no loop");
    // The element moves: the box follows it.
    let moved = f(20.0, 15.0, 60.0, 24.0);
    h.frames.set(&SEND, moved);
    h.clock.wait_entered(1);
    h.clock.tick();
    let id = s[0].id.clone();
    h.wait_for(|e| matches!(e, UiEvent::ShapeMove { id: i, frame } if *i == id && *frame == CircleFrame::of(moved)));
    // It goes away: the box is cleared.
    h.frames.remove(&SEND);
    h.clock.wait_entered(2);
    h.clock.tick();
    h.wait_for(|e| matches!(e, UiEvent::ShapeClear(Some(i)) if *i == id));
    // The wire shape the shell decodes.
    let line = encode(&Out::from(UiEvent::Shape(s[0].clone())));
    assert!(
        line.contains(r#""type":"shape""#) && line.contains(r#""kind":"box""#),
        "{line}"
    );
}

#[test]
fn an_arrow_points_at_the_element_and_a_label_says_its_text() {
    let mut h = harness(ExecMode::Drive, false, HOLD_MS);
    h.typed("point an arrow at the send button");
    let s = shapes(&h);
    assert_eq!(s[0].kind, ShapeKind::Arrow);
    // Kept on the display the element is on (its tail does not go above
    // the top of the screen).
    let display = CircleFrame::of(f(0.0, 0.0, 1440.0, 900.0));
    let (tail, head) = reflex_app::shapes::arrow_at(CircleFrame::of(SEND_AT), Some(display));
    assert_eq!((s[0].frame, s[0].to), (tail, Some(head)));
    assert!(tail.y >= 0.0, "{tail:?}");
    h.typed("label the send button as Step One");
    let s = shapes(&h);
    assert_eq!(s.last().unwrap().kind, ShapeKind::Label);
    assert_eq!(s.last().unwrap().label.as_deref(), Some("Step One"));
}

#[test]
fn several_targets_are_numbered_in_the_order_said() {
    let mut h = harness(ExecMode::Drive, false, HOLD_MS);
    h.frames.set(&[0, 0, 1], f(80.0, 10.0, 60.0, 24.0));
    h.typed("circle the send button and the delete button");
    let s = shapes(&h);
    assert_eq!(s.len(), 2, "{:?}", h.all());
    assert!(s.iter().all(|x| x.kind == ShapeKind::Circle));
    assert_eq!(s[0].label.as_deref(), Some("Send"));
    assert_eq!(s[1].label.as_deref(), Some("Delete"));
    assert_eq!((s[0].number, s[1].number), (Some(1), Some(2)));
    assert_ne!(s[0].id, s[1].id);
}

#[test]
fn number_the_things_numbers_every_match() {
    let mut h = harness(ExecMode::Drive, false, HOLD_MS);
    h.typed("number the archive buttons");
    let s = shapes(&h);
    assert_eq!(s.len(), 2, "{:?}", h.all());
    assert_eq!((s[0].number, s[1].number), (Some(1), Some(2)));
    assert!(
        s.iter()
            .all(|x| x.label.as_deref().is_some_and(|l| l.starts_with("Archive"))),
        "{s:?}"
    );
}

#[test]
fn a_new_request_or_the_x_ends_the_shapes() {
    let mut h = harness(ExecMode::Drive, true, HOLD_MS);
    h.typed("put a box around the send button");
    h.clear();
    h.typed("what time is it");
    assert!(
        h.all().contains(&UiEvent::ShapeClear(None)),
        "{:?}",
        h.all()
    );
    // Closed with the X: no more moves, nothing sent back.
    h.typed("put a box around the send button");
    h.clear();
    h.session.handle(Input::DrawingsClosed);
    h.frames.set(&SEND, f(30.0, 30.0, 60.0, 24.0));
    h.clock.close();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        !h.all()
            .iter()
            .any(|e| matches!(e, UiEvent::ShapeMove { .. } | UiEvent::ShapeClear(_))),
        "{:?}",
        h.all()
    );
}

#[test]
fn a_dry_run_reads_no_frame_and_draws_nothing() {
    let mut h = harness(ExecMode::DryRun, false, HOLD_MS);
    let before = h.frames.reads();
    h.typed("put a box around the send button");
    assert!(shapes(&h).is_empty());
    assert_eq!(h.frames.reads(), before);
    assert!(h.all().contains(&UiEvent::Intended("Send".into())));
}

#[test]
fn an_unclear_or_missing_target_says_so_and_draws_nothing() {
    let mut h = harness(ExecMode::Drive, false, HOLD_MS);
    h.typed("put a box around the archive button");
    assert!(shapes(&h).is_empty());
    assert!(
        h.replies().last().unwrap().starts_with("I see several"),
        "{:?}",
        h.replies()
    );
    h.typed("put a box around the frobnicate button");
    assert!(shapes(&h).is_empty());
    assert!(
        h.replies().last().unwrap().starts_with("I can't find"),
        "{:?}",
        h.replies()
    );
}
