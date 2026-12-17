//! "Draw around …" end to end in the session: the app is picked (named or
//! in front, never launched), the element found, its frame read and cut to
//! what can be seen, `circle` sent, and the loop followed while held. A
//! fake accessibility world, fake frames, a fake app control and a fake
//! clock: nothing here reads a real app or screen, and every wait is driven
//! by the test.

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, ManualKillSwitch, MemoryRecorder};
use reflex_app::draw::{DrawParts, FOLLOW_EVERY, HOLD_MS, RETRY_EVERY};
use reflex_app::events::CircleFrame;
use reflex_app::locate::CivilTime;
use reflex_app::protocol::{encode, Out};
use reflex_app::session::PointerParts;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_ax::{Frame, FrameError, FrameReader, FrameTarget};
use reflex_store::InstalledApp;
use reflex_types::{
    ActError, AppId, AudioClip, AxError, AxEvent, AxNode, AxSource, AxTree, Confirmer, ExecMode,
    GateDecision, Transcriber, TranscriptEvent, TranscriptUpdate, UtteranceSound, VoiceError,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAIL: &str = "com.example.mail";
const CALENDAR: &str = "com.example.calendar";
const CHAT: &str = "com.example.t3";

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
        InstalledApp {
            name: "T3 Code".into(),
            bundle_id: CHAT.into(),
            path: PathBuf::from("T3 Code.app"),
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

fn circle(frame: Frame, label: &str) -> UiEvent {
    UiEvent::Circle {
        frame: CircleFrame::of(frame),
        label: Some(label.into()),
        hold_ms: HOLD_MS,
    }
}

// ---------------------------------------------------------------------------
// Drawing round an element
// ---------------------------------------------------------------------------

#[test]
fn a_typed_request_draws_round_the_element_in_the_front_app() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around the send button");
    let all = h.all();
    // The user's words, then what they named, then the loop.
    let heard = all
        .iter()
        .position(
            |e| matches!(e, UiEvent::Heard { text, .. } if text == "draw around the send button"),
        )
        .expect("heard");
    let intended = all
        .iter()
        .position(|e| *e == UiEvent::Intended("Send".into()))
        .expect("intended");
    assert!(heard < intended);
    assert_eq!(h.circles()[0], circle(SEND_AT, "Send"));
    assert_eq!(
        h.last_status(),
        Status::Done {
            ms: None,
            dry_run: false,
            what: Some("draw around Send".into())
        }
    );
    // Nothing ran: no step, no action record, no app brought forward.
    assert!(
        !all.iter().any(|e| matches!(e, UiEvent::Step(_))),
        "{all:?}"
    );
    assert!(h.recorder.records().is_empty());
    assert!(h.apps.activated.lock().unwrap().is_empty());
    // The wire: what the shell decodes.
    assert_eq!(
        encode(&Out::from(circle(SEND_AT, "Send"))),
        r#"{"type":"circle","x":10.0,"y":10.0,"w":60.0,"h":24.0,"label":"Send","hold_ms":6000}"#
    );
}

#[test]
fn the_record_says_locate_and_keeps_no_position_or_element() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("circle the send button");
    let reqs = h.recorder.requests();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(r.routine.as_ref().map(|r| r.as_str()), Some("locate"));
    assert_eq!(r.app.as_ref().map(|a| a.as_str()), Some(MAIL));
    assert!(r.ok);
    assert_eq!(r.outcome.as_deref(), Some("done"));
    let line = serde_json::to_string(r).unwrap();
    // The request's own words only; no frame, no label beyond them.
    for leak in ["10.0", "24.0", "\"Send\"", "x\":", "Toolbar"] {
        assert!(!line.contains(leak), "{leak} in {line}");
    }
}

#[test]
fn a_dry_run_reads_no_frame_draws_nothing_and_says_what_it_would_circle() {
    let mut h = harness(ExecMode::DryRun, false, HOLD_MS);
    h.typed("highlight the send button");
    assert_eq!(h.frames.reads(), 0);
    assert!(h.circles().is_empty());
    assert!(h.all().contains(&UiEvent::Intended("Send".into())));
    let s = h.last_status();
    assert_eq!(s.line(), "Dry run: highlight Send (not done)");
    let r = &h.recorder.requests()[0];
    assert!(r.dry_run);
    assert_eq!(r.routine.as_ref().map(|r| r.as_str()), Some("locate"));
}

#[test]
fn a_spoken_request_is_decided_at_the_final_and_launches_nothing() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    // Calendar runs, behind Mail.
    h.world.set_tree(CALENDAR, calendar());
    h.frames.set(&[0, 1], f(300.0, 200.0, 200.0, 40.0));
    let ev = |u| {
        Input::Transcript(TranscriptEvent {
            at_unix_ms: 1,
            update: u,
        })
    };
    h.session.handle(Input::TalkDown);
    h.session
        .handle(ev(TranscriptUpdate::Partial("draw around my next".into())));
    h.session.handle(ev(TranscriptUpdate::Partial(
        "draw around my next meeting in my calendar".into(),
    )));
    h.session.handle(Input::TalkUp);
    h.session.handle(ev(TranscriptUpdate::EndOfUtterance));
    // Nothing was drawn, asked or done before the final.
    assert!(h.circles().is_empty());
    assert!(h.apps.activated.lock().unwrap().is_empty());
    h.session.handle(ev(TranscriptUpdate::final_text(
        "draw around my next meeting in my calendar",
    )));
    // Named: brought forward, then the next meeting (not this morning's).
    assert_eq!(*h.apps.activated.lock().unwrap(), vec![CALENDAR.to_owned()]);
    assert_eq!(
        h.circles()[0],
        circle(f(300.0, 200.0, 200.0, 40.0), "Design review")
    );
    let r = &h.recorder.requests()[0];
    assert_eq!(r.app.as_ref().map(|a| a.as_str()), Some(CALENDAR));
    assert_eq!(r.source, Some(reflex_types::RequestSource::Spoken));
}

#[test]
fn a_named_app_that_is_not_open_is_said_and_never_launched() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around my next meeting in my calendar");
    assert_eq!(h.replies(), vec!["Calendar is not open.".to_owned()]);
    assert!(h.circles().is_empty());
    assert_eq!(h.world.snapshots_of(CALENDAR), 0);
    assert!(h.apps.activated.lock().unwrap().is_empty());
    let r = &h.recorder.requests()[0];
    assert!(!r.ok);
    assert_eq!(r.outcome.as_deref(), Some("app_unreachable"));
}

#[test]
fn a_named_app_with_no_window_is_not_open_either() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.world
        .set_tree(CALENDAR, titled("Application", "Calendar"));
    h.typed("draw around my next meeting in calendar");
    assert_eq!(h.replies(), vec!["Calendar is not open.".to_owned()]);
    assert!(h.circles().is_empty());
}

#[test]
fn the_front_app_is_used_when_none_is_named_and_is_not_brought_forward() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.world.set_tree(CALENDAR, calendar());
    h.typed("point at the delete button");
    assert_eq!(h.world.snapshots_of(CALENDAR), 0);
    assert!(h.apps.activated.lock().unwrap().is_empty());
    // Delete has no frame here: found, but not drawn.
    assert_eq!(
        h.replies(),
        vec!["I found Delete but can't see where it is.".to_owned()]
    );
    // Naming the app in front brings nothing forward either.
    h.clear();
    h.typed("draw around the send button in mail");
    assert!(h.apps.activated.lock().unwrap().is_empty());
    assert_eq!(h.circles()[0], circle(SEND_AT, "Send"));
}

#[test]
fn a_dry_run_never_brings_a_named_app_forward() {
    let mut h = harness(ExecMode::DryRun, false, HOLD_MS);
    h.world.set_tree(CALENDAR, calendar());
    h.typed("draw around my next meeting in my calendar");
    assert!(h.apps.activated.lock().unwrap().is_empty());
    assert_eq!(
        h.last_status().line(),
        "Dry run: draw around Design review (not done)"
    );
}

// ---------------------------------------------------------------------------
// Not found, out of view, which one
// ---------------------------------------------------------------------------

#[test]
fn before_saying_not_found_the_app_is_read_again_for_a_second() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around the save button");
    assert_eq!(h.clock.retries(), 4);
    assert_eq!(h.world.snapshots_of(MAIL), 5);
    assert!(h
        .clock
        .waits
        .lock()
        .unwrap()
        .iter()
        .all(|d| *d == Duration::from_millis(250)));
    assert_eq!(
        h.replies(),
        vec![
            "I can't find save button in Mail. I looked in Mail's front window for: save, button."
                .to_owned()
        ]
    );
    assert!(h.circles().is_empty());
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some("unlocated")
    );
}

#[test]
fn an_element_that_appears_while_reading_again_is_drawn() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    let world = h.world.clone();
    let frames = h.frames.clone();
    *h.clock.on_retry.lock().unwrap() = Some(Box::new(move |n| {
        if n == 2 {
            // A sheet opened.
            let mut root = mail();
            root.children[0]
                .children
                .push(kids(n_sheet(), vec![titled("Button", "Save")]));
            world.set_tree(MAIL, root);
            frames.set(&[0, 4], f(200.0, 100.0, 400.0, 200.0));
            frames.set(&[0, 4, 0], f(450.0, 250.0, 80.0, 24.0));
        }
    }));
    h.typed("draw around the save button");
    assert_eq!(h.clock.retries(), 2);
    assert_eq!(h.circles()[0], circle(f(450.0, 250.0, 80.0, 24.0), "Save"));
}

fn n_sheet() -> AxNode {
    n("Sheet")
}

#[test]
fn an_element_scrolled_out_of_view_is_said_not_drawn() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("point at the second row");
    assert_eq!(
        h.replies(),
        vec!["It is in Mail but scrolled out of view.".to_owned()]
    );
    assert!(h.circles().is_empty());
    // The first row can be seen.
    h.clear();
    h.typed("point at the first row");
    assert_eq!(
        h.circles()[0],
        circle(f(0.0, 60.0, 1000.0, 20.0), "Ada Example")
    );
}

#[test]
fn an_element_off_every_display_is_not_drawn() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.frames.set(&[0], f(2000.0, 0.0, 1000.0, 800.0));
    h.frames.set(&SEND, f(2010.0, 10.0, 60.0, 24.0));
    h.typed("draw around the send button");
    assert_eq!(
        h.replies(),
        vec!["It is in Mail but scrolled out of view.".to_owned()]
    );
    assert!(h.circles().is_empty());
}

#[test]
fn several_matches_ask_which_one_and_the_answer_draws() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around the archive button");
    assert!(h.all().contains(&UiEvent::Ask(
        "Which one? 1. Archive (Inbox) or 2. Archive (Drafts)?".into()
    )));
    assert!(h.circles().is_empty());
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some("needs_slot")
    );
    h.clear();
    h.typed("the second one");
    assert_eq!(
        h.circles()[0],
        circle(f(100.0, 600.0, 80.0, 24.0), "Archive")
    );
    // By words.
    h.typed("draw around the archive button");
    h.clear();
    h.typed("the one in inbox");
    assert_eq!(
        h.circles()[0],
        circle(f(100.0, 500.0, 80.0, 24.0), "Archive")
    );
}

#[test]
fn never_mind_drops_the_question_and_another_request_ends_it() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around the archive button");
    h.clear();
    h.typed("never mind");
    assert!(h.all().contains(&UiEvent::Notice("OK, never mind.".into())));
    assert!(h.circles().is_empty());
    // The question is gone: "second" is a request of its own now.
    h.clear();
    h.typed("the second one");
    assert!(h.circles().is_empty());
    // A new locate request is not taken as the answer.
    h.typed("draw around the archive button");
    h.clear();
    h.typed("circle the send button");
    assert_eq!(h.circles()[0], circle(SEND_AT, "Send"));
}

// ---------------------------------------------------------------------------
// Following the element while the loop is held
// ---------------------------------------------------------------------------

#[test]
fn a_held_loop_follows_its_element_and_clears_when_it_goes() {
    let mut h = harness(ExecMode::Background, true, HOLD_MS);
    h.typed("draw around the send button");
    h.clock.wait_entered(1);
    // Unchanged: nothing sent.
    h.clock.tick();
    h.clock.wait_entered(2);
    assert_eq!(h.circles().len(), 1);
    // Moved: the loop moves with it.
    let moved = f(40.0, 12.0, 60.0, 24.0);
    h.frames.set(&SEND, moved);
    h.clock.tick();
    h.clock.wait_entered(3);
    assert_eq!(h.circles()[1], UiEvent::CircleMove(CircleFrame::of(moved)));
    assert_eq!(
        encode(&Out::from(h.circles()[1].clone())),
        r#"{"type":"circle_move","x":40.0,"y":12.0,"w":60.0,"h":24.0}"#
    );
    // Gone: the loop goes, and the follower stops.
    h.frames.remove(&SEND);
    h.clock.tick();
    h.wait_for(|e| *e == UiEvent::CircleClear);
    assert_eq!(h.circles().len(), 3);
    assert_eq!(h.clock.follow_waits(), 3);
}

#[test]
fn a_loop_scrolled_off_screen_is_cleared() {
    let mut h = harness(ExecMode::Background, true, HOLD_MS);
    h.typed("point at the first row");
    h.clock.wait_entered(1);
    h.frames.set(&[0, 1, 0, 0], f(0.0, 420.0, 1000.0, 20.0));
    h.clock.tick();
    h.wait_for(|e| *e == UiEvent::CircleClear);
}

#[test]
fn the_next_request_takes_the_loop_away_and_stops_following() {
    let mut h = harness(ExecMode::Background, true, HOLD_MS);
    h.typed("draw around the send button");
    h.clock.wait_entered(1);
    h.clear();
    h.typed("what time is it");
    assert_eq!(h.circles(), vec![UiEvent::CircleClear]);
    // Its element moves: nothing more is sent.
    h.frames.set(&SEND, f(400.0, 400.0, 60.0, 24.0));
    let reads = h.frames.reads();
    h.clock.tick();
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline && h.frames.reads() == reads {
        std::thread::yield_now();
    }
    assert_eq!(h.frames.reads(), reads, "a stopped follower reads nothing");
    assert_eq!(h.circles(), vec![UiEvent::CircleClear]);
}

#[test]
fn esc_and_the_kill_switch_take_the_loop_away() {
    let mut h = harness(ExecMode::Background, true, HOLD_MS);
    h.typed("draw around the send button");
    h.clock.wait_entered(1);
    h.session.stop_handle().stop();
    h.clock.tick();
    h.wait_for(|e| *e == UiEvent::CircleClear);

    let mut h = harness(ExecMode::Background, true, HOLD_MS);
    h.typed("draw around the send button");
    h.clock.wait_entered(1);
    h.kill.request_stop();
    h.clock.tick();
    h.wait_for(|e| *e == UiEvent::CircleClear);
}

#[test]
fn the_loop_is_followed_for_its_hold_only() {
    // 375 ms: three follow reads, then the shell takes it away itself.
    let mut h = harness(ExecMode::Background, true, 375);
    h.typed("draw around the send button");
    match &h.circles()[0] {
        UiEvent::Circle { hold_ms, .. } => assert_eq!(*hold_ms, 375),
        other => panic!("{other:?}"),
    }
    for k in 1..=3 {
        h.clock.wait_entered(k);
        h.clock.tick();
    }
    // The follower ended without a clear and waits no more.
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(h.clock.follow_waits(), 3);
    assert_eq!(h.circles().len(), 1);
}

#[test]
fn the_wire_has_circle_clear() {
    assert_eq!(
        encode(&Out::from(UiEvent::CircleClear)),
        r#"{"type":"circle_clear"}"#
    );
    // No label: none sent.
    let line = encode(&Out::from(UiEvent::Circle {
        frame: CircleFrame::of(SEND_AT),
        label: None,
        hold_ms: 6000,
    }));
    assert_eq!(
        line,
        r#"{"type":"circle","x":10.0,"y":10.0,"w":60.0,"h":24.0,"hold_ms":6000}"#
    );
}

// ---------------------------------------------------------------------------
// A chat app in front (the first live try's two requests)
// ---------------------------------------------------------------------------

/// An Electron-style chat window: a channel list, a message list of groups
/// in groups, an input box.
fn chat() -> AxNode {
    let text = |v: &str| {
        let mut t = n("StaticText");
        t.value = Some(v.into());
        t
    };
    let message = |who: &str, body: &str| {
        kids(
            n("Group"),
            vec![
                kids(n("Group"), vec![text(who)]),
                kids(n("Group"), vec![kids(n("Group"), vec![text(body)])]),
            ],
        )
    };
    kids(
        titled("Application", "T3 Code"),
        vec![kids(
            titled("Window", "T3 Code"),
            vec![kids(
                n("WebArea"),
                vec![
                    kids(
                        n("Group"),
                        vec![titled("Link", "general"), titled("Link", "random")],
                    ),
                    kids(
                        n("Group"),
                        vec![kids(
                            n("Group"),
                            vec![
                                message("Ada", "The build is green again"),
                                message("Ben", "Can someone review the parser"),
                                message("Cleo", "Ship it after lunch"),
                            ],
                        )],
                    ),
                    desc(n("TextArea"), "Message input"),
                ],
            )],
        )],
    )
}

fn chat_in_front(h: &H) {
    h.world.set_tree(CHAT, chat());
    *h.world.front.lock().unwrap() = Some(AppId::from(CHAT));
}

#[test]
fn my_latest_message_in_the_chat_app_in_front_is_found_however_it_is_asked() {
    for text in [
        "Circle around my latest T3 message.",
        "Make a circle around my latest T3 message.",
        "Can you put a circle on my latest T3 message please",
        // The app's name misheard: a word in no message is left out.
        "Circle around my latest tea message.",
    ] {
        let mut h = harness(ExecMode::DryRun, false, HOLD_MS);
        chat_in_front(&h);
        h.typed(text);
        assert!(
            h.all()
                .contains(&UiEvent::Intended("Cleo Ship it after lunch".into())),
            "{text}: {:?}",
            h.all()
        );
        let r = &h.recorder.requests()[0];
        assert_eq!(
            r.routine.as_ref().map(|r| r.as_str()),
            Some("locate"),
            "{text}"
        );
        // Searched in the app in front, never brought forward.
        assert!(h.apps.activated.lock().unwrap().is_empty());
        assert_eq!(h.world.snapshots_of(MAIL), 0, "{text}");
    }
}

#[test]
fn not_found_says_where_it_looked_and_for_what() {
    let mut h = harness(ExecMode::DryRun, false, HOLD_MS);
    chat_in_front(&h);
    h.typed("circle the purple elephant button");
    let last = h.replies().last().cloned().unwrap_or_default();
    assert!(
        last.ends_with("I looked in T3 Code's front window for: purple, elephant, button."),
        "{last}"
    );
}

// ---------------------------------------------------------------------------
// Requests from another program (the engine socket)
// ---------------------------------------------------------------------------

fn remote(text: &str) -> Input {
    Input::Remote(reflex_app::events::RemoteRequest {
        what: reflex_app::events::RemoteWhat::Text(text.into()),
        real: true,
        refused: Arc::new(|_| {}),
        withdrawn: Arc::default(),
        started: Arc::new(|| {}),
        declined: Arc::new(|_, _| {}),
    })
}

fn total_snapshots(h: &H) -> usize {
    h.world.snapshots.lock().unwrap().len()
}

#[test]
fn a_socket_request_never_draws_or_reads_the_screen() {
    use reflex_app::session::REMOTE_DRAWING_REFUSED;
    for text in [
        "Circle around my latest T3 message.",
        "circle the latest message",
        "draw around the send button",
        "draw a box around the send button",
        "draw an arrow to the archive button",
        "where is the send button",
    ] {
        let mut h = harness(ExecMode::Background, false, HOLD_MS);
        chat_in_front(&h);
        h.session.handle(remote(text));
        assert_eq!(total_snapshots(&h), 0, "{text}: no tree read");
        assert_eq!(h.frames.reads(), 0, "{text}: no frame read");
        assert!(h.circles().is_empty(), "{text}");
        assert!(
            !h.all().iter().any(|e| matches!(
                e,
                UiEvent::Shape { .. } | UiEvent::Intended(_) | UiEvent::Ask(_)
            )),
            "{text}: {:?}",
            h.all()
        );
        assert_eq!(
            h.replies(),
            vec![REMOTE_DRAWING_REFUSED.to_owned()],
            "{text}"
        );
        assert_eq!(
            h.recorder.requests()[0].outcome.as_deref(),
            Some("refused_by_gate"),
            "{text}"
        );
    }
}

#[test]
fn a_socket_request_never_answers_the_users_which_one() {
    let mut h = harness(ExecMode::Background, false, HOLD_MS);
    h.typed("draw around the archive button");
    h.clear();
    h.session.handle(remote("the second one"));
    assert!(h.circles().is_empty(), "{:?}", h.all());
    // The user's question is still open: their own answer draws.
    h.clear();
    h.typed("the second one");
    assert_eq!(
        h.circles()[0],
        circle(f(100.0, 600.0, 80.0, 24.0), "Archive")
    );
}
