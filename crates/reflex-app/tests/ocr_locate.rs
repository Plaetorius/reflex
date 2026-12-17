//! `ocr_locate`: when "draw around …" finds nothing in the accessibility
//! tree and the setting is on, the front window is captured once (here a
//! `FakeScreenSource`), its text searched (a fake finder), and the match
//! drawn round. Never for a socket request, a dry run or a window with a
//! password field; without Screen Recording nothing is captured. Nothing
//! here reads a real screen or app.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::draw::{DrawParts, HOLD_MS};
use reflex_app::events::CircleFrame;
use reflex_app::locate::CivilTime;
use reflex_app::ocr_locate::{OcrParts, TextFinder};
use reflex_app::session::PointerParts;
use reflex_app::settings::SessionSetting;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_ax::{Frame, FrameError, FrameReader, FrameTarget};
use reflex_ocr::{
    Candidate, Capture, DisplayInfo, FakeScreenSource, Image, OcrError, PixelFormat, PointRect,
    ScreenSource, TextMatch,
};
use reflex_types::{
    AppId, AxError, AxEvent, AxNode, AxSource, AxTree, Confirmer, ExecMode, GateDecision,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAIL: &str = "com.example.mail";
/// What the fake recogniser "reads": must never leave the session.
const SCREEN_TEXT: &str = "Quarterly Falcon chart (private)";

const MAIN: PointRect = PointRect {
    x: 0.0,
    y: 0.0,
    width: 1440.0,
    height: 900.0,
};
/// A display to the left of the main one, a little higher.
const LEFT: PointRect = PointRect {
    x: -1920.0,
    y: -180.0,
    width: 1920.0,
    height: 1080.0,
};
/// The window: mostly on the left display, partly on the main one.
const WINDOW: Frame = Frame {
    x: -1500.0,
    y: 0.0,
    w: 1700.0,
    h: 700.0,
};
const CHART: PointRect = PointRect {
    x: -1200.0,
    y: 300.0,
    width: 240.0,
    height: 30.0,
};

struct World {
    tree: Mutex<AxTree>,
}

impl AxSource for World {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from(MAIL))
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Ok(self.tree.lock().unwrap().clone())
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events here".into()))
    }
    fn running(&self, _: &AppId) -> Result<bool, AxError> {
        Ok(true)
    }
}

struct Frames;

impl FrameReader for Frames {
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError> {
        Ok(match target {
            FrameTarget::Path { path, .. } if *path == [0] => Some(WINDOW),
            FrameTarget::Path { path, .. } if *path == [0, 0] => Some(Frame {
                x: -1490.0,
                y: 10.0,
                w: 60.0,
                h: 24.0,
            }),
            _ => None,
        })
    }
}

/// Answers what it is told; remembers what it was asked.
struct Finder {
    answer: Mutex<TextMatch<PointRect>>,
    asked: Mutex<Vec<(PointRect, Vec<String>)>>,
    warms: AtomicUsize,
}

impl TextFinder for Finder {
    fn warm(&self) {
        self.warms.fetch_add(1, Ordering::SeqCst);
    }
    fn find(&self, capture: &Capture, words: &[String]) -> Result<TextMatch<PointRect>, OcrError> {
        self.asked
            .lock()
            .unwrap()
            .push((capture.area, words.to_vec()));
        Ok(self.answer.lock().unwrap().clone())
    }
}

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

fn n(role: &str) -> AxNode {
    AxNode::new(role)
}

fn titled(role: &str, t: &str) -> AxNode {
    let mut x = n(role);
    x.title = Some(t.into());
    x
}

/// [0] window > [0,0] Send button (and a password field when `secure`).
fn tree(secure: bool) -> AxTree {
    let mut window = titled("Window", "Inbox");
    window.children.push(titled("Button", "Send"));
    if secure {
        let mut p = n("TextField");
        p.secure = true;
        window.children.push(p);
    }
    let mut app = titled("Application", "Mail");
    app.children.push(window);
    AxTree {
        app: AppId::from(MAIL),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: None,
        frontmost: true,
        window_title: None,
        root: app,
    }
}

fn display(id: u32, frame: PointRect) -> (DisplayInfo, Image) {
    // A tenth of a point per pixel: small, and enough for the crop.
    let (w, h) = (
        (frame.width / 10.0) as usize,
        (frame.height / 10.0) as usize,
    );
    let img = Image::new(w, h, PixelFormat::Bgra, 0.1, vec![0; w * h * 4]).unwrap();
    (
        DisplayInfo {
            id,
            frame,
            scale: 0.1,
        },
        img,
    )
}

/// The fake screen; on a capture, it may swap the app's tree (a password
/// field appearing, a read that is now partial) for the read after it.
struct Screen {
    fake: FakeScreenSource,
    world: Arc<World>,
    after_capture: Option<AxTree>,
}

impl ScreenSource for Screen {
    fn displays(&self) -> Result<Vec<DisplayInfo>, OcrError> {
        self.fake.displays()
    }
    fn capture_display(&self, id: u32) -> Result<Capture, OcrError> {
        self.fake.capture_display(id)
    }
    fn capture_area(&self, area: PointRect) -> Result<Capture, OcrError> {
        if let Some(t) = &self.after_capture {
            *self.world.tree.lock().unwrap() = t.clone();
        }
        self.fake.capture_area(area)
    }
}

struct H {
    session: Session,
    screen: Arc<Mutex<Screen>>,
    finder: Arc<Finder>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

struct Setup {
    on: bool,
    permitted: bool,
    secure: bool,
    partial: bool,
    after_capture: Option<AxTree>,
    mode: ExecMode,
    screen: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            on: true,
            permitted: true,
            secure: false,
            partial: false,
            after_capture: None,
            mode: ExecMode::Background,
            screen: true,
        }
    }
}

fn harness(s: Setup) -> H {
    let (main, main_img) = display(1, MAIN);
    let (left, left_img) = display(2, LEFT);
    let mut first = tree(s.secure);
    first.partial = s.partial;
    let world = Arc::new(World {
        tree: Mutex::new(first),
    });
    let screen = Arc::new(Mutex::new(Screen {
        fake: FakeScreenSource::new()
            .with_display(main, main_img)
            .with_display(left, left_img),
        world: world.clone(),
        after_capture: s.after_capture,
    }));
    let finder = Arc::new(Finder {
        answer: Mutex::new(TextMatch::Found {
            bbox: CHART,
            text: SCREEN_TEXT.into(),
        }),
        asked: Mutex::default(),
        warms: AtomicUsize::new(0),
    });
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        Arc::new(FixtureWorld::new()),
        s.mode,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.source = world;
    parts.pointer = PointerParts {
        enabled: false,
        frames: Some(Arc::new(Frames)),
    };
    parts.draw = DrawParts {
        sleep: Arc::new(|_| {}),
        now: Some(Arc::new(|| CivilTime::new(2026, 12, 16, 9, 0))),
        displays: Some(Arc::new(|| {
            [MAIN, LEFT]
                .iter()
                .map(|d| Frame {
                    x: d.x,
                    y: d.y,
                    w: d.width,
                    h: d.height,
                })
                .collect()
        })),
        hold_ms: HOLD_MS,
        source: None,
    };
    parts.ocr_locate = s.on;
    let permitted = s.permitted;
    parts.ocr = OcrParts {
        screen: s
            .screen
            .then(|| screen.clone() as reflex_app::ocr_locate::SharedScreen),
        text: finder.clone(),
        permitted: Arc::new(move || permitted),
    };
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        screen,
        finder,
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
            .filter(|e| matches!(e, UiEvent::Circle { .. }))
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
    fn captures(&self) -> usize {
        self.screen.lock().unwrap().fake.capture_count()
    }
    fn warms(&self) -> usize {
        self.finder.warms.load(Ordering::SeqCst)
    }
    fn wait_warms(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.warms() < n {
            assert!(Instant::now() < deadline, "never warmed {n} times");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn text_on_screen_is_drawn_round_when_the_tree_has_nothing() {
    let mut h = harness(Setup::default());
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 1);
    let asked = h.finder.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    // The window, cut to the display it is mostly on (the left one).
    let area = asked[0].0;
    assert_eq!(
        (area.x, area.y, area.width, area.height),
        (-1500.0, 0.0, 1500.0, 700.0)
    );
    assert_eq!(asked[0].1, ["falcon", "chart"]);
    let circles = h.circles();
    assert_eq!(circles.len(), 1, "{:?}", h.all());
    let UiEvent::Circle { frame, label, .. } = &circles[0] else {
        unreachable!()
    };
    assert_eq!(
        *frame,
        CircleFrame::of(Frame {
            x: CHART.x,
            y: CHART.y,
            w: CHART.width,
            h: CHART.height,
        })
    );
    assert_eq!(label.as_deref(), Some("falcon chart"), "the user's words");
    // The recognised text goes nowhere: not to the shell, not to the log.
    let shown = format!("{:?}", h.all());
    assert!(!shown.contains("Quarterly"), "{shown}");
    let reqs = h.recorder.requests();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].ok, "{:?}", reqs[0]);
    let line = serde_json::to_string(&reqs[0]).unwrap();
    assert!(
        !line.contains("Quarterly") && !line.contains("-1200"),
        "{line}"
    );
}

#[test]
fn off_by_default_and_the_screen_is_never_read() {
    let mut h = harness(Setup {
        on: false,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());
    assert!(
        h.replies()
            .iter()
            .any(|r| r.starts_with("I can't find falcon chart in Mail.")),
        "{:?}",
        h.replies()
    );
    assert_eq!(h.warms(), 0, "nothing warmed when off");
}

#[test]
fn an_element_in_the_tree_needs_no_capture() {
    let mut h = harness(Setup::default());
    h.typed("draw around the send button");
    assert_eq!(h.captures(), 0);
    assert_eq!(h.circles().len(), 1);
}

#[test]
fn without_screen_recording_nothing_is_captured_and_it_says_so() {
    let mut h = harness(Setup {
        permitted: false,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());
    let replies = h.replies();
    assert!(
        replies
            .iter()
            .any(|r| r.contains("needs the Screen Recording permission")),
        "{replies:?}"
    );
}

#[test]
fn a_window_with_a_password_field_is_never_captured() {
    let mut h = harness(Setup {
        secure: true,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());
    assert!(
        h.replies().iter().any(|r| r.contains("password field")),
        "{:?}",
        h.replies()
    );
}

#[test]
fn a_socket_request_or_a_dry_run_never_captures() {
    let mut h = harness(Setup::default());
    h.session
        .handle(Input::Remote(reflex_app::events::RemoteRequest {
            what: reflex_app::events::RemoteWhat::Text("draw around the falcon chart".into()),
            real: true,
            refused: Arc::new(|_| {}),
            withdrawn: Arc::default(),
            started: Arc::new(|| {}),
            declined: Arc::new(|_, _| {}),
        }));
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());

    let mut h = harness(Setup {
        mode: ExecMode::DryRun,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());
}

#[test]
fn text_in_several_places_asks_for_more_words() {
    let mut h = harness(Setup::default());
    let c = |y| Candidate {
        bbox: PointRect { y, ..CHART },
        text: SCREEN_TEXT.to_owned(),
    };
    *h.finder.answer.lock().unwrap() = TextMatch::Ambiguous {
        candidates: vec![c(100.0), c(400.0)],
    };
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 1);
    assert!(h.circles().is_empty());
    let replies = h.replies();
    assert!(
        replies.iter().any(|r| r.contains("in 2 places")),
        "{replies:?}"
    );
    assert!(!format!("{replies:?}").contains("Quarterly"));
}

#[test]
fn text_not_on_screen_either_is_said() {
    let mut h = harness(Setup::default());
    *h.finder.answer.lock().unwrap() = TextMatch::NotFound;
    h.typed("draw around the falcon chart");
    assert!(h.circles().is_empty());
    assert!(
        h.replies()
            .iter()
            .any(|r| r.contains("nor in the text on screen")),
        "{:?}",
        h.replies()
    );
}

#[test]
fn a_build_without_a_screen_falls_back_to_the_usual_answer() {
    let mut h = harness(Setup {
        screen: false,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(
        h.replies()
            .iter()
            .any(|r| r.starts_with("I can't find falcon chart in Mail.")),
        "{:?}",
        h.replies()
    );
}

#[test]
fn the_recogniser_is_warmed_once_at_start_and_when_switched_on() {
    let h = harness(Setup::default());
    h.wait_warms(1);
    let mut h = harness(Setup {
        on: false,
        ..Setup::default()
    });
    h.session
        .handle(Input::Setting(SessionSetting::OcrLocate(true)));
    h.wait_warms(1);
    // Already on: not again.
    h.session
        .handle(Input::Setting(SessionSetting::OcrLocate(true)));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.warms(), 1);
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 1);
}

#[test]
fn a_window_read_only_in_part_is_never_captured() {
    let mut h = harness(Setup {
        partial: true,
        ..Setup::default()
    });
    h.typed("draw around the falcon chart");
    assert_eq!(h.captures(), 0);
    assert!(h.circles().is_empty());
    assert!(
        h.replies().iter().any(|r| r.contains("could not read")),
        "{:?}",
        h.replies()
    );
}

#[test]
fn a_password_field_or_a_partial_read_after_the_capture_drops_the_image_unread() {
    let mut partial = tree(false);
    partial.partial = true;
    for after in [tree(true), partial] {
        let mut h = harness(Setup {
            after_capture: Some(after),
            ..Setup::default()
        });
        h.typed("draw around the falcon chart");
        assert_eq!(h.captures(), 1, "captured, then read again");
        assert!(
            h.finder.asked.lock().unwrap().is_empty(),
            "the image was never recognised"
        );
        assert!(h.circles().is_empty());
        assert!(
            h.replies().iter().any(|r| r.contains("password field")),
            "{:?}",
            h.replies()
        );
    }
}
