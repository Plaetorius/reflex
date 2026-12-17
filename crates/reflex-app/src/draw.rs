//! "Draw around …" on screen: the parts the session needs to draw a loop
//! round an element [`crate::locate`] found, and to keep it on the element
//! while it is held.
//!
//! - The frame is read when the loop is drawn, cut to what can be seen
//!   (its scroll areas, its window, the display: see
//!   [`crate::locate::visible_part`]), and sent as `circle`. Nothing here
//!   stores or logs a position.
//! - While the loop is held ([`HOLD_MS`]) the frame is read again about
//!   eight times a second ([`FOLLOW_EVERY`]): a change is sent as
//!   `circle_move` (the shell moves the loop without drawing it again), and
//!   `circle_clear` goes out when the element goes away, leaves the screen,
//!   or the request is stopped (Esc, Esc twice). The next request stops it
//!   too.
//! - Before "I can't find …", the app is read again every
//!   [`RETRY_EVERY`] for up to a second ([`RETRIES`]): a sheet or a list
//!   that is still opening gets its chance.
//!
//! Every wait goes through [`DrawParts::sleep`], so tests drive time.

use crate::events::{CircleFrame, EventSink, UiEvent};
use crate::locate::CivilTime;
use reflex_ax::{Frame, FrameReader, FrameTarget};
use reflex_types::{AxTree, CancelToken, KillSwitch};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a loop stays by default, in milliseconds.
pub const HOLD_MS: u64 = 6000;

/// The wait between two reads of the app before "I can't find …".
pub const RETRY_EVERY: Duration = Duration::from_millis(250);

/// The reads of the app after the first one, before "I can't find …":
/// four times [`RETRY_EVERY`], one second.
pub const RETRIES: usize = 4;

/// The wait between two reads of a held element's frame: about eight a
/// second.
pub const FOLLOW_EVERY: Duration = Duration::from_millis(125);

/// The routine id a locate request's records carry, and its resolved
/// intent's: it ran no routine, and no position or element text is kept.
pub const LOCATE_ROUTINE: &str = "locate";

/// The deepest level a locate snapshot reads (the default snapshot stops
/// at 40; a message in an Electron chat window sits deeper than that).
pub const LOCATE_MAX_DEPTH: usize = 96;

/// The most elements a locate snapshot reads.
pub const LOCATE_MAX_NODES: usize = 8000;

/// The most children a locate snapshot reads from one list or table.
pub const LOCATE_MAX_ROWS: usize = 200;

/// The longest a locate snapshot may walk.
pub const LOCATE_BUDGET: Duration = Duration::from_secs(3);

/// The snapshot limits of a locate read: deeper and larger than the
/// default, the rest as the default.
#[cfg(target_os = "macos")]
pub fn locate_ax_config() -> reflex_ax::MacAxConfig {
    reflex_ax::MacAxConfig {
        max_depth: LOCATE_MAX_DEPTH,
        max_nodes: LOCATE_MAX_NODES,
        max_rows: LOCATE_MAX_ROWS,
        snapshot_budget: LOCATE_BUDGET,
        ..Default::default()
    }
}

/// Waits for a duration. The default sleeps the thread.
pub type Sleeper = Arc<dyn Fn(Duration) + Send + Sync>;

/// The frames of the displays, in the space of accessibility frames.
pub type Displays = Arc<dyn Fn() -> Vec<Frame> + Send + Sync>;

/// The local time, for "my next meeting". `None` from it: not known.
pub type Clock = Arc<dyn Fn() -> Option<CivilTime> + Send + Sync>;

/// What the session needs to draw round an element.
#[derive(Clone)]
pub struct DrawParts {
    /// Every wait (retries, follow reads).
    pub sleep: Sleeper,
    /// The local time. `None`: this Mac's clock.
    pub now: Option<Clock>,
    /// The displays. `None`: not known, so an element is only checked
    /// against its scroll areas and window.
    pub displays: Option<Displays>,
    /// How long a loop stays, in milliseconds.
    pub hold_ms: u64,
    /// Reads the app for a locate request, with the deeper limits of
    /// [`LOCATE_MAX_DEPTH`] and the others (web and Electron windows nest
    /// far deeper than the default snapshot reads). `None`: the session's
    /// usual reader.
    pub source: Option<Arc<dyn reflex_types::AxSource>>,
}

impl Default for DrawParts {
    fn default() -> Self {
        DrawParts {
            sleep: Arc::new(std::thread::sleep),
            now: None,
            displays: None,
            hold_ms: HOLD_MS,
            source: None,
        }
    }
}

impl DrawParts {
    /// The local time now; the start of 1970 when it cannot be read (only
    /// "next meeting" uses it).
    pub fn now(&self) -> CivilTime {
        let now = match &self.now {
            Some(f) => f(),
            None => CivilTime::now_local(),
        };
        now.or_else(|| CivilTime::new(1970, 1, 1, 0, 0))
            .expect("a valid date")
    }

    /// The displays now, or none when unknown.
    pub fn displays(&self) -> Vec<Frame> {
        self.displays.as_ref().map(|d| d()).unwrap_or_default()
    }
}

/// The displays of this Mac (`CGDisplayBounds` of each active display),
/// read each time; `None` off macOS.
pub fn system_displays() -> Option<Displays> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(mac::displays))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use reflex_ax::Frame;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
    }

    /// Each active display's bounds: global points, origin at the top left
    /// of the main display, as accessibility frames are.
    pub fn displays() -> Vec<Frame> {
        let mut ids = [0u32; 16];
        let mut count = 0u32;
        // SAFETY: the list has room for 16 ids and the call writes at most
        // that many, and their count; both pointers live for the call.
        let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
        if err != 0 {
            return Vec::new();
        }
        let n = (count as usize).min(ids.len());
        ids[..n]
            .iter()
            .map(|&d| {
                // SAFETY: a display id from the list; the call only reads it.
                let r = unsafe { CGDisplayBounds(d) };
                Frame {
                    x: r.origin.x,
                    y: r.origin.y,
                    w: r.size.width,
                    h: r.size.height,
                }
            })
            .collect()
    }
}

/// Reads no frame: a dry run ranks without positions.
pub(crate) struct NoFrames;

impl FrameReader for NoFrames {
    fn frame(&self, _: &FrameTarget<'_>) -> Result<Option<Frame>, reflex_ax::FrameError> {
        Ok(None)
    }
}

/// The element a loop is drawn round: the snapshot it was found in, its
/// path, and the paths of the scroll areas and window that cut it off.
#[derive(Debug, Clone)]
pub struct Target {
    /// The snapshot the path is from.
    pub tree: AxTree,
    /// The element.
    pub path: Vec<usize>,
    /// Its scroll areas and window, nearest first.
    pub clips: Vec<Vec<usize>>,
}

/// What a read of a target's frame found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seen {
    /// This part of it can be seen.
    Visible(Frame),
    /// It is there, but no part of it can be seen (scrolled out of view,
    /// off every display).
    Hidden,
    /// Its frame could not be read: gone, or no frame.
    Gone,
}

impl Target {
    /// A target in `tree`.
    pub fn new(tree: AxTree, path: Vec<usize>) -> Target {
        let clips = crate::locate::clip_paths(&tree, &path);
        Target { tree, path, clips }
    }

    /// Reads its frame and its clips' frames now. A clip with no frame
    /// cuts nothing.
    pub fn read(&self, frames: &dyn FrameReader, displays: &[Frame]) -> Seen {
        let read = |path: &[usize]| {
            frames
                .frame(&FrameTarget::Path {
                    tree: &self.tree,
                    path,
                })
                .ok()
                .flatten()
        };
        let Some(frame) = read(&self.path).filter(|f| f.w > 0.0 && f.h > 0.0) else {
            return Seen::Gone;
        };
        let clips: Vec<Frame> = self.clips.iter().filter_map(|p| read(p)).collect();
        match crate::locate::visible_part(frame, &clips, displays) {
            Some(part) => Seen::Visible(part),
            None => Seen::Hidden,
        }
    }
}

/// A loop being followed. Stopping it is final: once [`Follow::stop`]
/// returns, it sends nothing more.
#[derive(Debug, Clone)]
pub struct Follow {
    /// True while it may still send.
    live: Arc<Mutex<bool>>,
}

impl Follow {
    /// Stops following. True when it was still following (its loop is
    /// still shown).
    pub fn stop(&self) -> bool {
        match self.live.lock() {
            Ok(mut l) => std::mem::replace(&mut *l, false),
            Err(_) => false,
        }
    }

    /// True while it follows.
    pub fn live(&self) -> bool {
        self.live.lock().map(|l| *l).unwrap_or(false)
    }
}

/// What a follower reads and where it sends.
pub struct FollowParts {
    /// Reads frames.
    pub frames: Arc<dyn FrameReader>,
    /// Waits and displays.
    pub draw: DrawParts,
    /// Where `circle_move` and `circle_clear` go.
    pub events: EventSink,
    /// The request's stop (Esc).
    pub cancel: CancelToken,
    /// Esc twice.
    pub kill: Arc<dyn KillSwitch>,
}

/// Follows `target`, drawn at `first`, for the hold on its own thread:
/// sends `circle_move` when what can be seen of it moves or changes size,
/// and `circle_clear` (then stops) when it goes away, cannot be seen, or
/// the request is stopped. At the end of the hold it stops quietly: the
/// shell takes the loop away itself.
pub fn follow(target: Target, first: Frame, parts: FollowParts) -> Follow {
    follow_with(
        target,
        first,
        parts,
        Box::new(|f| UiEvent::CircleMove(CircleFrame::of(f))),
        UiEvent::CircleClear,
    )
}

/// What a follower sends when its element moves: the event for the
/// visible frame now.
pub type OnMove = Box<dyn Fn(Frame) -> UiEvent + Send>;

/// [`follow`], sending `on_move` when the element moves and `clear` when it
/// goes (a shape's `shape_move` and `shape_clear`).
pub fn follow_with(
    target: Target,
    first: Frame,
    parts: FollowParts,
    on_move: OnMove,
    clear: UiEvent,
) -> Follow {
    let live = Arc::new(Mutex::new(true));
    let follow = Follow { live: live.clone() };
    let ticks = usize::try_from(parts.draw.hold_ms / FOLLOW_EVERY.as_millis() as u64).unwrap_or(0);
    let spawned = std::thread::Builder::new()
        .name("reflex-circle-follow".into())
        .spawn(move || {
            let mut last = first;
            // Sends while still live; false when stopped (nothing sent).
            let send = |e: UiEvent| -> bool {
                match live.lock() {
                    Ok(l) if *l => {
                        (parts.events)(e);
                        true
                    }
                    _ => false,
                }
            };
            let end = |e: Option<UiEvent>| {
                if let Ok(mut l) = live.lock() {
                    if *l {
                        if let Some(e) = e {
                            (parts.events)(e);
                        }
                        *l = false;
                    }
                }
            };
            for _ in 0..ticks {
                (parts.draw.sleep)(FOLLOW_EVERY);
                if !follow_live(&live) {
                    return;
                }
                if parts.cancel.is_cancelled() || parts.kill.stop_requested() {
                    return end(Some(clear.clone()));
                }
                match target.read(parts.frames.as_ref(), &parts.draw.displays()) {
                    Seen::Visible(f) if f != last => {
                        if !send(on_move(f)) {
                            return;
                        }
                        last = f;
                    }
                    Seen::Visible(_) => {}
                    Seen::Hidden | Seen::Gone => return end(Some(clear.clone())),
                }
            }
            end(None);
        });
    if spawned.is_err() {
        follow.stop();
    }
    follow
}

fn follow_live(live: &Mutex<bool>) -> bool {
    live.lock().map(|l| *l).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_hold_six_seconds_and_follow_eight_times_a_second() {
        let d = DrawParts::default();
        assert_eq!(d.hold_ms, 6000);
        assert_eq!(FOLLOW_EVERY, Duration::from_millis(125));
        assert_eq!(RETRY_EVERY * RETRIES as u32, Duration::from_secs(1));
        assert!(d.displays.is_none());
    }

    #[test]
    fn a_stopped_follow_says_it_was_live_once() {
        let f = Follow {
            live: Arc::new(Mutex::new(true)),
        };
        assert!(f.live());
        assert!(f.stop());
        assert!(!f.stop());
        assert!(!f.live());
    }
}
