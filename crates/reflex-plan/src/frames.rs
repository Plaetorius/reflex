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

/// A region of a frame for a closer look, as fractions of its width and
/// height: `x` and `y` of the top-left corner, then `width` and `height`,
/// each in `0.0..=1.0`, with the region inside the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomRegion {
    /// Left edge, as a fraction of the width.
    pub x: f64,
    /// Top edge, as a fraction of the height.
    pub y: f64,
    /// Width, as a fraction of the width.
    pub width: f64,
    /// Height, as a fraction of the height.
    pub height: f64,
}

/// A rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width, at least 1.
    pub width: u32,
    /// Height, at least 1.
    pub height: u32,
}

/// Why a frame could not be zoomed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoomError {
    /// A fraction is not finite, negative, the region is empty, or it
    /// reaches past the frame.
    BadRegion,
    /// The frame has no pixels.
    EmptyFrame,
    /// The frame is encoded (`png`, `jpeg`, ...): this crate has no image
    /// decoder. Capture the region itself instead ([`zoom_rect`] gives the
    /// pixels to capture) or pass raw pixels.
    Encoded(String),
    /// The data length does not match width, height and format.
    BadData,
}

impl std::fmt::Display for ZoomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ZoomError::BadRegion => f.write_str("zoom region is not inside the frame"),
            ZoomError::EmptyFrame => f.write_str("frame has no pixels"),
            ZoomError::Encoded(fmt) => write!(
                f,
                "frame format {fmt:?} is encoded; only raw pixel formats can be zoomed"
            ),
            ZoomError::BadData => f.write_str("frame data does not match its size"),
        }
    }
}

impl std::error::Error for ZoomError {}

/// Raw pixel formats [`zoom_frame`] can crop, with bytes per pixel. Rows
/// are packed, top to bottom, no padding.
pub const RAW_FORMATS: &[(&str, usize)] = &[("rgba", 4), ("bgra", 4), ("rgb", 3), ("gray", 1)];

/// How far past 1.0 a region may reach, for rounding in the caller.
const SLACK: f64 = 1e-6;

/// The pixels of `region` in a `width` × `height` frame: edges rounded
/// outwards, clamped to the frame, at least one pixel each way.
pub fn zoom_rect(width: u32, height: u32, region: ZoomRegion) -> Result<PixelRect, ZoomError> {
    if width == 0 || height == 0 {
        return Err(ZoomError::EmptyFrame);
    }
    let ZoomRegion {
        x,
        y,
        width: w,
        height: h,
    } = region;
    let fine = [x, y, w, h].iter().all(|v| v.is_finite() && *v >= 0.0)
        && w > 0.0
        && h > 0.0
        && x + w <= 1.0 + SLACK
        && y + h <= 1.0 + SLACK;
    if !fine {
        return Err(ZoomError::BadRegion);
    }
    let edge = |frac: f64, side: u32, up: bool| -> u32 {
        let v = frac.min(1.0) * f64::from(side);
        let v = if up { v.ceil() } else { v.floor() };
        (v as u32).min(side)
    };
    let x0 = edge(x, width, false).min(width - 1);
    let y0 = edge(y, height, false).min(height - 1);
    let x1 = edge(x + w, width, true).max(x0 + 1);
    let y1 = edge(y + h, height, true).max(y0 + 1);
    Ok(PixelRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// The size a `width` × `height` image is scaled to so its longer side is
/// at most `max_side` (at least 1), keeping its aspect. Never larger than
/// the input: zooming does not invent detail.
pub fn zoomed_size(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let max_side = max_side.max(1);
    let long = width.max(height);
    if long <= max_side {
        return (width, height);
    }
    let scale = f64::from(max_side) / f64::from(long);
    let side = |v: u32| ((f64::from(v) * scale).round() as u32).clamp(1, max_side);
    (side(width), side(height))
}

/// A closer look at part of a frame: crops `frame` to `region` and scales
/// the crop down, by averaging, so its longer side is at most `max_side`
/// (the same cap as any frame, [`DEFAULT_MAX_SIDE`] by default). A pure
/// function: it captures nothing and sends nothing.
///
/// For real detail the source frame must be sharper than the cap, for
/// example a capture at full resolution: a crop of an already downscaled
/// frame is only as sharp as that frame. Works on the raw pixel formats in
/// [`RAW_FORMATS`]; an encoded frame is [`ZoomError::Encoded`]. The result
/// keeps the frame's capture time and format.
pub fn zoom_frame(frame: &Frame, region: ZoomRegion, max_side: u32) -> Result<Frame, ZoomError> {
    let fmt = frame.format.to_ascii_lowercase();
    let Some(&(_, bpp)) = RAW_FORMATS.iter().find(|(f, _)| *f == fmt) else {
        return Err(ZoomError::Encoded(frame.format.clone()));
    };
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    if frame.data.len() != fw * fh * bpp {
        return Err(ZoomError::BadData);
    }
    let r = zoom_rect(frame.width, frame.height, region)?;
    let (ow, oh) = zoomed_size(r.width, r.height, max_side);
    let (cw, ch) = (r.width as usize, r.height as usize);
    let (ow_u, oh_u) = (ow as usize, oh as usize);
    let mut data = Vec::with_capacity(ow_u * oh_u * bpp);
    let mut sum = vec![0u64; bpp];
    for oy in 0..oh_u {
        // Source rows [sy0, sy1) of the crop map to output row oy.
        let sy0 = oy * ch / oh_u;
        let sy1 = ((oy + 1) * ch / oh_u).max(sy0 + 1);
        for ox in 0..ow_u {
            let sx0 = ox * cw / ow_u;
            let sx1 = ((ox + 1) * cw / ow_u).max(sx0 + 1);
            sum.iter_mut().for_each(|s| *s = 0);
            for sy in sy0..sy1 {
                let row = (r.y as usize + sy) * fw;
                for sx in sx0..sx1 {
                    let at = (row + r.x as usize + sx) * bpp;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(frame.data[at + c]);
                    }
                }
            }
            let n = ((sy1 - sy0) * (sx1 - sx0)) as u64;
            data.extend(sum.iter().map(|s| ((s + n / 2) / n) as u8));
        }
    }
    Ok(Frame {
        captured_unix_ms: frame.captured_unix_ms,
        width: ow,
        height: oh,
        data,
        format: frame.format.clone(),
    })
}

/// Where a closer look comes from: the caller's capture of the target
/// app's window at full resolution, in a raw pixel format
/// ([`RAW_FORMATS`]). The planner asks only when a frame may be sent
/// (`PlannerConfig::allow_frames`, the frame list, no secure field) and
/// crops it with [`zoom_frame`]; this crate captures nothing itself.
pub trait ZoomSource: Send + Sync {
    /// The window of `app` now, or `None` when it cannot be captured.
    fn full_frame(&self, app: Option<&AppId>) -> Option<Frame>;
}
