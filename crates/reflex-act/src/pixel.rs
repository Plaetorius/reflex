//! The pixel-click route: the last fallback for a press or click whose
//! element has no accessibility press, and the only way to deliver a pointer
//! gesture (a right, middle, double or held click, a drag, a free-hand
//! stroke). Off by default (decision D30); switched on with
//! [`crate::ExecutorBuilder::pixel_route`].
//!
//! The engine decides whether a pixel click may go out (see the crate
//! README, "Pixel route"). A [`Pointer`] only answers two questions about
//! the screen and posts the click. The point is the centre of the target's
//! frame, read through the executor's [`reflex_ax::FrameReader`] at the
//! moment of the click; it is handed to the pointer and dropped. It is never
//! stored, logged, put in a note, a record or a trace. A gesture's points
//! are fractions of the element's frame ([`reflex_types::FramePoint`]),
//! turned into screen points the same way, at the moment of the gesture.

pub use reflex_types::MouseButton;
use reflex_types::{ActError, FramePoint, StepAction};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// A point on screen in global points, origin at the top-left of the main
/// display (the frame reader's coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    /// Horizontal position.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
}

/// The topmost window under a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowAt {
    /// The process that owns it.
    pub pid: i32,
    /// True when it sits at the menu bar's level or above (the menu bar,
    /// status items, an open menu).
    pub menu_bar: bool,
}

/// The accessibility element under a point, or one of its ancestors, read
/// by [`Pointer::elements_at`]: what the pixel route compares with the
/// node the gate judged before it posts at a point taken from a snapshot.
/// Its `Debug` form shows the role only: no title or value is printed.
#[derive(Clone, Default, PartialEq)]
pub struct HitElement {
    /// `AXRole`.
    pub role: String,
    /// `AXTitle`, when it has one.
    pub title: Option<String>,
    /// True when `AXTitle` could not be read (an error, not an absent
    /// title): such an element is never taken for the gated one.
    pub title_unread: bool,
    /// `AXValue` when it is a string; never read for a secure field.
    pub value: Option<String>,
    /// `AXIdentifier`, when it has one.
    pub identifier: Option<String>,
    /// Its frame (`AXPosition`, `AXSize`), when both could be read.
    pub frame: Option<reflex_ax::Frame>,
    /// True for a secure text field (`AXSecureTextField` as its role or
    /// subrole), and when its subrole could not be read.
    pub secure: bool,
}

impl std::fmt::Debug for HitElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HitElement")
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

/// One pointer event of a gesture, in global points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEvent {
    /// The pointer moves to a point with no button held.
    Move(ScreenPoint),
    /// A button goes down. `clicks` is the click count the app sees: 1, then
    /// 2 for the second click of a double click.
    Down {
        /// The button.
        button: MouseButton,
        /// Where.
        at: ScreenPoint,
        /// The click count.
        clicks: u8,
    },
    /// A button goes up.
    Up {
        /// The button.
        button: MouseButton,
        /// Where.
        at: ScreenPoint,
        /// The click count, as on its `Down`.
        clicks: u8,
    },
    /// The pointer moves with a button held.
    Drag {
        /// The button held.
        button: MouseButton,
        /// Where to.
        at: ScreenPoint,
    },
    /// Nothing is posted for this long. Never handed to
    /// [`Pointer::post`]: the gesture's player waits through
    /// [`Pointer::wait`], in slices, checking for a stop between them.
    Wait(Duration),
}

/// Posts pixel input and answers what is on screen.
/// `reflex_act::mac::MacPointer` on macOS; [`FakePointer`] in tests.
pub trait Pointer: Send + Sync {
    /// The system's front process, when it can be read.
    fn front_pid(&self) -> Option<i32>;
    /// The topmost window that contains `point`, when it can be read.
    fn window_at(&self, point: ScreenPoint) -> Option<WindowAt>;
    /// Posts one left click (down, up) at `point`.
    fn click(&self, point: ScreenPoint) -> Result<(), ActError>;
    /// Posts one event of a gesture (never a [`PointerEvent::Wait`]). A
    /// pointer that cannot answers `Unsupported`, and no gesture is played.
    fn post(&self, event: &PointerEvent) -> Result<(), ActError> {
        let _ = event;
        Err(ActError::Unsupported(
            "this pointer posts single left clicks only".into(),
        ))
    }
    /// Waits `d` within a gesture.
    fn wait(&self, d: Duration) {
        std::thread::sleep(d);
    }
    /// The accessibility element of process `pid` under `point`, then its
    /// ancestors, innermost first (a hit test). `None` when it cannot be
    /// read; a pointer that cannot hit-test answers `None`, and the pixel
    /// route then never posts at a point taken from a snapshot's frame.
    fn elements_at(&self, pid: i32, point: ScreenPoint) -> Option<Vec<HitElement>> {
        let _ = (pid, point);
        None
    }
}

/// Most clicks in a row (a triple click).
pub const MAX_CLICKS: u8 = 3;
/// The longest hold of a long press or before a drag, in milliseconds.
pub const MAX_HOLD_MS: u32 = 10_000;
/// Most points in one stroke.
pub const MAX_STROKE_POINTS: usize = 500;
/// The button stays down this long before a drag starts moving, at least.
pub const DRAG_SETTLE: Duration = Duration::from_millis(60);
/// The pause between two moves of a drag or a stroke.
pub const MOVE_STEP: Duration = Duration::from_millis(8);
/// Most moves in a drag's interpolated path.
const DRAG_MOVES_MAX: usize = 40;
/// Fewest moves in a drag's path, so an app sees a drag even over a short
/// distance.
const DRAG_MOVES_MIN: usize = 6;
/// Points between two moves of a drag, at most (until the cap above).
const DRAG_SPACING: f64 = 24.0;
/// Points between two moves of a stroke, at most, so a line drawn by the app
/// follows the stroke.
const STROKE_SPACING: f64 = 6.0;
/// Most moves in one stroke: a longer stroke is moved through more coarsely.
const STROKE_MOVES_MAX: f64 = 2_000.0;
/// A long wait is split into slices this long; a stop is checked between.
pub const WAIT_SLICE: Duration = Duration::from_millis(50);

/// Why a pointer gesture's parameters are refused before the gate, or
/// `None` for an action that is not a gesture or a gesture within limits.
pub(crate) fn gesture_problem(action: &StepAction) -> Option<String> {
    match action {
        StepAction::PointerClick { count, hold_ms, .. } => {
            if !(1..=MAX_CLICKS).contains(count) {
                return Some(format!(
                    "a pointer click is 1 to {MAX_CLICKS} clicks, not {count}"
                ));
            }
            if *hold_ms > 0 && *count != 1 {
                return Some("a held click is a single click".into());
            }
            (*hold_ms > MAX_HOLD_MS)
                .then(|| format!("a hold is at most {MAX_HOLD_MS} ms, not {hold_ms}"))
        }
        StepAction::Drag { hold_ms, .. } => (*hold_ms > MAX_HOLD_MS)
            .then(|| format!("a hold is at most {MAX_HOLD_MS} ms, not {hold_ms}")),
        StepAction::Stroke { points, .. } => {
            if points.is_empty() {
                Some("a stroke needs at least one point".into())
            } else if points.len() > MAX_STROKE_POINTS {
                Some(format!(
                    "a stroke has at most {MAX_STROKE_POINTS} points, not {}",
                    points.len()
                ))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The screen point at `at` inside `frame`: `x + fx * w`, `y + fy * h`,
/// kept one point inside the frame's edges (or at the centre of a frame
/// under two points wide), so even `[1, 1]` lands on the element.
pub(crate) fn frame_point(frame: &reflex_ax::Frame, at: FramePoint) -> ScreenPoint {
    fn along(origin: f64, size: f64, f: f64) -> f64 {
        let inset = (size / 2.0).min(1.0);
        origin + inset + f * (size - 2.0 * inset)
    }
    ScreenPoint {
        x: along(frame.x, frame.w, at.x()),
        y: along(frame.y, frame.h, at.y()),
    }
}

fn lerp(a: ScreenPoint, b: ScreenPoint, t: f64) -> ScreenPoint {
    ScreenPoint {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

fn distance(a: ScreenPoint, b: ScreenPoint) -> f64 {
    (b.x - a.x).hypot(b.y - a.y)
}

/// A click of `button`, `count` times, at `at`, the button held `hold`
/// on a single click: a move there, then down and up per click with the
/// click count rising (1, 2, 3).
pub(crate) fn click_events(
    button: MouseButton,
    count: u8,
    hold: Duration,
    at: ScreenPoint,
) -> Vec<PointerEvent> {
    let mut out = vec![PointerEvent::Move(at)];
    for clicks in 1..=count.max(1) {
        out.push(PointerEvent::Down { button, at, clicks });
        if !hold.is_zero() {
            out.push(PointerEvent::Wait(hold));
        }
        out.push(PointerEvent::Up { button, at, clicks });
    }
    out
}

/// A left-button drag: a move to `from`, down, a hold (at least
/// [`DRAG_SETTLE`]), a short straight path of held moves ending exactly at
/// `to`, [`MOVE_STEP`] apart, and up at `to`.
pub(crate) fn drag_events(from: ScreenPoint, to: ScreenPoint, hold: Duration) -> Vec<PointerEvent> {
    let button = MouseButton::Left;
    let moves =
        ((distance(from, to) / DRAG_SPACING).ceil() as usize).clamp(DRAG_MOVES_MIN, DRAG_MOVES_MAX);
    let mut out = vec![
        PointerEvent::Move(from),
        PointerEvent::Down {
            button,
            at: from,
            clicks: 1,
        },
        PointerEvent::Wait(hold.max(DRAG_SETTLE)),
    ];
    for i in 1..=moves {
        out.push(PointerEvent::Drag {
            button,
            at: lerp(from, to, i as f64 / moves as f64),
        });
        out.push(PointerEvent::Wait(MOVE_STEP));
    }
    out.push(PointerEvent::Up {
        button,
        at: to,
        clicks: 1,
    });
    out
}

/// A free-hand stroke through `points` with the left button held: a move
/// to the first, down, held moves through every following point (each
/// segment cut into moves at most [`STROKE_SPACING`] apart, coarser for a
/// very long stroke), and up at the last. One point is a dot: down and up.
pub(crate) fn stroke_events(points: &[ScreenPoint]) -> Vec<PointerEvent> {
    let button = MouseButton::Left;
    let Some(&first) = points.first() else {
        return Vec::new();
    };
    let total: f64 = points.windows(2).map(|w| distance(w[0], w[1])).sum();
    let spacing = STROKE_SPACING.max(total / STROKE_MOVES_MAX);
    let mut out = vec![
        PointerEvent::Move(first),
        PointerEvent::Down {
            button,
            at: first,
            clicks: 1,
        },
    ];
    for w in points.windows(2) {
        let moves = ((distance(w[0], w[1]) / spacing).ceil() as usize).max(1);
        for i in 1..=moves {
            out.push(PointerEvent::Drag {
                button,
                at: lerp(w[0], w[1], i as f64 / moves as f64),
            });
            out.push(PointerEvent::Wait(MOVE_STEP));
        }
    }
    let last = points[points.len() - 1];
    out.push(PointerEvent::Up {
        button,
        at: last,
        clicks: 1,
    });
    out
}

/// Every point a gesture puts the pointer at, in order.
pub(crate) fn points_of(events: &[PointerEvent]) -> impl Iterator<Item = ScreenPoint> + '_ {
    events.iter().filter_map(|e| match *e {
        PointerEvent::Move(at)
        | PointerEvent::Down { at, .. }
        | PointerEvent::Up { at, .. }
        | PointerEvent::Drag { at, .. } => Some(at),
        PointerEvent::Wait(_) => None,
    })
}

/// How a gesture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Played {
    /// Every event was posted.
    Done,
    /// A stop arrived; whatever button was down was released where the
    /// pointer was, and nothing else was posted.
    Stopped,
}

/// Posts `events` through `pointer` in order. `stop` is asked before every
/// event and between wait slices of at most [`WAIT_SLICE`]. On a stop, or a
/// post that fails, while a button is down, that button is released at
/// the last point posted: a gesture never leaves a button held.
pub(crate) fn play(
    pointer: &dyn Pointer,
    events: &[PointerEvent],
    stop: &dyn Fn() -> bool,
) -> Result<Played, ActError> {
    let mut held: Option<(MouseButton, ScreenPoint, u8)> = None;
    let mut last: Option<ScreenPoint> = None;
    let release = |held: Option<(MouseButton, ScreenPoint, u8)>, last: Option<ScreenPoint>| {
        if let Some((button, at, clicks)) = held {
            let _ = pointer.post(&PointerEvent::Up {
                button,
                at: last.unwrap_or(at),
                clicks,
            });
        }
    };
    for event in events {
        if stop() {
            release(held, last);
            return Ok(Played::Stopped);
        }
        if let PointerEvent::Wait(d) = *event {
            let mut left = d;
            while !left.is_zero() {
                let slice = left.min(WAIT_SLICE);
                pointer.wait(slice);
                left -= slice;
                if !left.is_zero() && stop() {
                    release(held, last);
                    return Ok(Played::Stopped);
                }
            }
            continue;
        }
        if let Err(e) = pointer.post(event) {
            release(held, last);
            return Err(e);
        }
        match *event {
            PointerEvent::Down { button, at, clicks } => held = Some((button, at, clicks)),
            PointerEvent::Up { .. } => held = None,
            _ => {}
        }
        last = points_of(std::slice::from_ref(event)).next().or(last);
    }
    Ok(Played::Done)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by [`FakePointer`] on every click.
pub type ClickHook = Arc<dyn Fn() + Send + Sync>;

/// Called by [`FakePointer`] on every gesture event it records.
pub type EventHook = Arc<dyn Fn(&PointerEvent) + Send + Sync>;

/// Answers the window under one point, for [`FakePointer::set_window_at`].
pub type WindowFn = Arc<dyn Fn(ScreenPoint) -> Option<WindowAt> + Send + Sync>;

/// Answers the elements under one point, for [`FakePointer::set_elements_at`].
pub type HitFn = Arc<dyn Fn(ScreenPoint) -> Option<Vec<HitElement>> + Send + Sync>;

/// A [`Pointer`] for tests: a settable front process and window under
/// every point (or per point), a count of clicks and the points clicked,
/// every gesture event in order (waits included, adjacent waits merged),
/// all kept in memory for the test's assertions only, and optional hooks
/// run on each click and each event. Posts nothing and never sleeps.
#[derive(Default)]
pub struct FakePointer {
    front: Mutex<Option<i32>>,
    window: Mutex<Option<WindowAt>>,
    window_fn: Mutex<Option<WindowFn>>,
    window_reads: AtomicUsize,
    hit_fn: Mutex<Option<HitFn>>,
    hit_reads: AtomicUsize,
    clicks: AtomicUsize,
    points: Mutex<Vec<ScreenPoint>>,
    events: Mutex<Vec<PointerEvent>>,
    on_click: Mutex<Option<ClickHook>>,
    on_event: Mutex<Option<EventHook>>,
    fail: Mutex<Option<ActError>>,
    fail_after: Mutex<Option<(usize, ActError)>>,
}

impl std::fmt::Debug for FakePointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakePointer")
            .field("clicks", &self.clicks())
            .finish_non_exhaustive()
    }
}

impl FakePointer {
    /// `pid` in front, and its window, below the menu bar, under every
    /// point.
    pub fn over(pid: i32) -> Self {
        let p = FakePointer::default();
        p.set_front(Some(pid));
        p.set_window(Some(WindowAt {
            pid,
            menu_bar: false,
        }));
        p
    }

    /// Sets the front process.
    pub fn set_front(&self, pid: Option<i32>) {
        *lock(&self.front) = pid;
    }

    /// Sets the window under every point.
    pub fn set_window(&self, window: Option<WindowAt>) {
        *lock(&self.window) = window;
    }

    /// Answers the window under each point with `f`, in place of the one
    /// set with [`FakePointer::set_window`]; `None` goes back to it.
    pub fn set_window_at(&self, f: Option<WindowFn>) {
        *lock(&self.window_fn) = f;
    }

    /// Windows looked up so far.
    pub fn window_reads(&self) -> usize {
        self.window_reads.load(Ordering::SeqCst)
    }

    /// Answers the hit test under each point with `f`
    /// ([`Pointer::elements_at`]); `None` (the default) answers nothing.
    pub fn set_elements_at(&self, f: Option<HitFn>) {
        *lock(&self.hit_fn) = f;
    }

    /// Hit tests made so far.
    pub fn hit_reads(&self) -> usize {
        self.hit_reads.load(Ordering::SeqCst)
    }

    /// Runs `hook` on every gesture event recorded.
    pub fn on_event(&self, hook: EventHook) {
        *lock(&self.on_event) = Some(hook);
    }

    /// Makes the next gesture event fail with `e` once `n` have been
    /// posted; the ones after it are posted and recorded again.
    pub fn fail_after(&self, n: usize, e: ActError) {
        *lock(&self.fail_after) = Some((n, e));
    }

    /// Every gesture event, in order, adjacent waits merged into one.
    pub fn events(&self) -> Vec<PointerEvent> {
        lock(&self.events).clone()
    }

    /// The gesture events without the waits.
    pub fn posted(&self) -> Vec<PointerEvent> {
        self.events()
            .into_iter()
            .filter(|e| !matches!(e, PointerEvent::Wait(_)))
            .collect()
    }

    /// Runs `hook` on every click (to apply its effect to a test world).
    pub fn on_click(&self, hook: ClickHook) {
        *lock(&self.on_click) = Some(hook);
    }

    /// Makes every click fail with `e`.
    pub fn fail_with(&self, e: Option<ActError>) {
        *lock(&self.fail) = e;
    }

    /// Clicks posted.
    pub fn clicks(&self) -> usize {
        self.clicks.load(Ordering::SeqCst)
    }

    /// The points clicked, in order.
    pub fn points(&self) -> Vec<ScreenPoint> {
        lock(&self.points).clone()
    }
}

impl Pointer for FakePointer {
    fn front_pid(&self) -> Option<i32> {
        *lock(&self.front)
    }

    fn window_at(&self, point: ScreenPoint) -> Option<WindowAt> {
        self.window_reads.fetch_add(1, Ordering::SeqCst);
        let f = lock(&self.window_fn).clone();
        match f {
            Some(f) => f(point),
            None => *lock(&self.window),
        }
    }

    fn elements_at(&self, _pid: i32, point: ScreenPoint) -> Option<Vec<HitElement>> {
        self.hit_reads.fetch_add(1, Ordering::SeqCst);
        let f = lock(&self.hit_fn).clone();
        f.and_then(|f| f(point))
    }

    fn post(&self, event: &PointerEvent) -> Result<(), ActError> {
        if let Some(e) = lock(&self.fail).clone() {
            return Err(e);
        }
        {
            let posted = lock(&self.events)
                .iter()
                .filter(|e| !matches!(e, PointerEvent::Wait(_)))
                .count();
            let mut fail = lock(&self.fail_after);
            if fail.as_ref().is_some_and(|(n, _)| posted >= *n) {
                if let Some((_, e)) = fail.take() {
                    return Err(e);
                }
            }
        }
        lock(&self.events).push(*event);
        let hook = lock(&self.on_event).clone();
        if let Some(hook) = hook {
            hook(event);
        }
        Ok(())
    }

    fn wait(&self, d: Duration) {
        let mut events = lock(&self.events);
        if let Some(PointerEvent::Wait(prev)) = events.last_mut() {
            *prev += d;
        } else {
            events.push(PointerEvent::Wait(d));
        }
    }

    fn click(&self, point: ScreenPoint) -> Result<(), ActError> {
        if let Some(e) = lock(&self.fail).clone() {
            return Err(e);
        }
        self.clicks.fetch_add(1, Ordering::SeqCst);
        lock(&self.points).push(point);
        let hook = lock(&self.on_click).clone();
        if let Some(hook) = hook {
            hook();
        }
        Ok(())
    }
}
