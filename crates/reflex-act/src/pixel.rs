//! The pixel-click route: the last fallback for a press or click whose
//! element has no accessibility press. Off by default (decision D30);
//! switched on with [`crate::ExecutorBuilder::pixel_route`].
//!
//! The engine decides whether a pixel click may go out (see the crate
//! README, "Pixel route"). A [`Pointer`] only answers two questions about
//! the screen and posts the click. The point is the centre of the target's
//! frame, read through the executor's [`reflex_ax::FrameReader`] at the
//! moment of the click; it is handed to the pointer and dropped. It is never
//! stored, logged, put in a note, a record or a trace.

use reflex_types::ActError;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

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

/// Posts a pixel click and answers what is on screen. `reflex_act::mac::MacPointer`
/// on macOS; [`FakePointer`] in tests.
pub trait Pointer: Send + Sync {
    /// The system's front process, when it can be read.
    fn front_pid(&self) -> Option<i32>;
    /// The topmost window that contains `point`, when it can be read.
    fn window_at(&self, point: ScreenPoint) -> Option<WindowAt>;
    /// Posts one left click (down, up) at `point`.
    fn click(&self, point: ScreenPoint) -> Result<(), ActError>;
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by [`FakePointer`] on every click.
pub type ClickHook = Arc<dyn Fn() + Send + Sync>;

/// A [`Pointer`] for tests: a settable front process and window under
/// every point, a count of clicks and the points clicked (kept in memory
/// for the test's assertions only), and an optional hook run on each click.
/// Posts nothing.
#[derive(Default)]
pub struct FakePointer {
    front: Mutex<Option<i32>>,
    window: Mutex<Option<WindowAt>>,
    clicks: AtomicUsize,
    points: Mutex<Vec<ScreenPoint>>,
    on_click: Mutex<Option<ClickHook>>,
    fail: Mutex<Option<ActError>>,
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

    fn window_at(&self, _point: ScreenPoint) -> Option<WindowAt> {
        *lock(&self.window)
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
