//! The on-screen frame of one element, read on demand.
//!
//! A snapshot's nodes carry the frame read with them
//! ([`reflex_types::AxNode::frame`]), for the planner's sense of where
//! things are; it is never serialized, so routines, traces and logs stay
//! free of coordinates. That frame is as old as the snapshot. A caller that
//! must draw or act at an element (the shell's pointer) asks for that one
//! element's frame here, right before it is used, and keeps it nowhere.
//!
//! [`FrameReader`] is the platform trait (`MacAx` implements it on macOS);
//! [`FakeFrames`] is the test double. A read never asks for the element's
//! value: only its position and size.

use reflex_types::{AppId, AxTree};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// An element's frame in global screen points, origin at the top-left
/// corner of the main display, y growing downwards (the space of macOS
/// `AXPosition` and `AXSize`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

/// Which element's frame to read. Both address the element the way the
/// executor addresses its target.
#[derive(Debug, Clone, Copy)]
pub enum FrameTarget<'a> {
    /// The node at `path` in `tree`, located live as `MacAx::element_at`
    /// does: the process must still be `tree.pid`, and every level of the
    /// path is matched by identity.
    Path {
        /// The tree the path was taken from.
        tree: &'a AxTree,
        /// Child indexes from the root.
        path: &'a [usize],
    },
    /// The element with keyboard focus in `app` (`AXFocusedUIElement`).
    Focused {
        /// The app.
        app: &'a AppId,
        /// The process the caller judged, when known: a different process
        /// now is refused.
        pid: Option<i32>,
    },
}

/// Why no frame was read. A missing attribute is not an error: the read
/// answers `Ok(None)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// The element could not be reached: not trusted, app gone, another
    /// process, a path that no longer matches, no focused element.
    Unreachable(String),
    /// The element was reached but its position or size could not be read.
    Unreadable(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Unreachable(why) => write!(f, "element not reached: {why}"),
            FrameError::Unreadable(why) => write!(f, "frame not read: {why}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Reads the frame of one element on demand.
pub trait FrameReader: Send + Sync {
    /// The frame of `target`; `Ok(None)` when the element has no position
    /// or no size. Reads `AXPosition` and `AXSize` only (plus what reaching
    /// the element takes), never the element's value.
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError>;
}

/// A [`FrameReader`] for tests: frames by path and for the focused
/// element, an optional delay, an optional failure, and a count of reads.
#[derive(Debug, Default)]
pub struct FakeFrames {
    by_path: Mutex<HashMap<Vec<usize>, Frame>>,
    focused: Mutex<Option<Frame>>,
    delay: Mutex<Duration>,
    fail: Mutex<Option<FrameError>>,
    reads: AtomicUsize,
}

impl FakeFrames {
    /// No frames: every read answers `Ok(None)`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the frame of the node at `path` (in any tree).
    pub fn set_path(&self, path: &[usize], frame: Frame) {
        lock(&self.by_path).insert(path.to_vec(), frame);
    }

    /// Sets the focused element's frame.
    pub fn set_focused(&self, frame: Option<Frame>) {
        *lock(&self.focused) = frame;
    }

    /// Every read sleeps this long first.
    pub fn set_delay(&self, delay: Duration) {
        *lock(&self.delay) = delay;
    }

    /// Every read fails with this error (or succeeds again with `None`).
    pub fn set_failure(&self, error: Option<FrameError>) {
        *lock(&self.fail) = error;
    }

    /// Reads so far.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl FrameReader for FakeFrames {
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let delay = *lock(&self.delay);
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        if let Some(e) = lock(&self.fail).clone() {
            return Err(e);
        }
        Ok(match target {
            FrameTarget::Path { path, .. } => lock(&self.by_path).get(*path).copied(),
            FrameTarget::Focused { .. } => *lock(&self.focused),
        })
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> AxTree {
        AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: None,
            frontmost: true,
            window_title: None,
            root: reflex_types::AxNode::default(),
        }
    }

    #[test]
    fn the_fake_answers_by_path_and_for_focus() {
        let f = FakeFrames::new();
        let frame = Frame {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        f.set_path(&[0, 1], frame);
        let t = tree();
        let at = |path: &[usize]| f.frame(&FrameTarget::Path { tree: &t, path });
        assert_eq!(at(&[0, 1]), Ok(Some(frame)));
        assert_eq!(at(&[0]), Ok(None));
        let app = AppId::from("fixture");
        let focused = FrameTarget::Focused {
            app: &app,
            pid: None,
        };
        assert_eq!(f.frame(&focused), Ok(None));
        f.set_focused(Some(frame));
        assert_eq!(f.frame(&focused), Ok(Some(frame)));
        f.set_failure(Some(FrameError::Unreachable("gone".into())));
        assert!(f.frame(&focused).is_err());
        assert_eq!(f.reads(), 5);
    }
}
