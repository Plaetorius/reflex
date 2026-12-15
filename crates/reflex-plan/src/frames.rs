//! The change gate: a frame leaves this module only when the screen changed.

use reflex_types::{AppId, AxTree, Frame, FrameSource, Observer};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default longest side of a frame sent to the realtime backend, in pixels.
pub const DEFAULT_MAX_SIDE: u32 = 1024;

/// Wraps a [`FrameSource`] and returns a frame only when it differs from the
/// last frame it returned.
///
/// Each call captures through the source, downscaled by the source to
/// `max_side`, and computes a 64-bit FNV-1a fingerprint over the pixel
/// data, the size and the format. Equal fingerprint, no frame. The frame is
/// returned as captured, with its capture timestamp.
///
/// FNV-1a is not collision resistant. A collision would hide one real
/// change until the next one; it cannot send an unchanged frame.
pub struct ChangeGate<S: FrameSource> {
    source: S,
    app: Option<AppId>,
    max_side: u32,
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    last: Option<u64>,
    last_capture: Option<Duration>,
}

/// 64-bit FNV-1a over the frame's size, format and data.
pub fn fingerprint(frame: &Frame) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = OFFSET;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(PRIME);
        }
    };
    eat(&frame.width.to_le_bytes());
    eat(&frame.height.to_le_bytes());
    eat(frame.format.as_bytes());
    eat(&[0]);
    eat(&frame.data);
    h
}

impl<S: FrameSource> ChangeGate<S> {
    /// A gate over this source for this app (the whole screen when `None`),
    /// with the default longest side.
    pub fn new(source: S, app: Option<AppId>) -> Self {
        ChangeGate {
            source,
            app,
            max_side: DEFAULT_MAX_SIDE,
            state: Mutex::new(GateState::default()),
        }
    }

    /// Sets the longest side passed to the source.
    pub fn with_max_side(mut self, max_side: u32) -> Self {
        self.max_side = max_side;
        self
    }

    /// The longest side passed to the source.
    pub fn max_side(&self) -> u32 {
        self.max_side
    }

    /// The wrapped source.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Captures a frame and returns it only when it changed since the last
    /// frame returned. `None` when unchanged, when capture is not permitted
    /// or when capture failed.
    pub fn changed_frame(&self) -> Option<Frame> {
        if !self.source.permitted() {
            return None;
        }
        let started = Instant::now();
        let frame = self.source.capture(self.app.as_ref(), self.max_side).ok()?;
        let print = fingerprint(&frame);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_capture = Some(started.elapsed());
        if state.last == Some(print) {
            return None;
        }
        state.last = Some(print);
        Some(frame)
    }

    /// How long the last capture plus fingerprint took, in this process.
    pub fn last_capture_time(&self) -> Option<Duration> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_capture
    }

    /// Forgets the last frame, so the next capture is returned whatever it
    /// holds. For a new session that has seen no frame.
    pub fn reset(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last = None;
    }
}

/// An [`Observer`] made of a tree reader and a [`ChangeGate`].
pub struct GatedObserver<S: FrameSource, T: Fn() -> Option<AxTree> + Send + Sync> {
    /// The frame half.
    pub gate: ChangeGate<S>,
    /// The tree half.
    pub tree: T,
}

impl<S: FrameSource, T: Fn() -> Option<AxTree> + Send + Sync> Observer for GatedObserver<S, T> {
    fn tree(&self) -> Option<AxTree> {
        (self.tree)()
    }

    fn changed_frame(&self) -> Option<Frame> {
        self.gate.changed_frame()
    }

    fn forget_frames(&self) {
        self.gate.reset();
    }
}
