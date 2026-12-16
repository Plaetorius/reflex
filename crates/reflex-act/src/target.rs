//! The target observer: tells the app, just before a live step delivers
//! its action, which element it is about to act on and where that element
//! is on screen, so the shell can draw Reflex's own pointer there.
//!
//! What it fires on: a live step (background or drive mode) whose action
//! lands on an element, after the gate allowed it (and after any
//! confirmation), right before the sink is called, and again before a
//! retry. Never for a dry run, a refused, skipped or unconfirmed step, a
//! launch, open, quit, call or scroll, or a key press with no focused
//! element.
//!
//! Cost and isolation:
//! - With no observer set ([`crate::ExecutorBuilder::on_target`]), nothing
//!   is read and nothing is spawned.
//! - The frame is read by the [`reflex_ax::FrameReader`] given with
//!   [`crate::ExecutorBuilder::frames`], on a short-lived thread. Delivery
//!   waits for it at most [`TARGET_FRAME_BOUND`]; a read that is slower,
//!   fails, panics or finds no position gives `frame: None`. Without a
//!   reader, `frame` is always `None`.
//! - The callback runs on one dispatcher thread per executor, in step
//!   order, never on the delivery path: a slow callback delays later hints,
//!   never a delivery. A panic in it is caught and the dispatcher goes on.
//!
//! Nothing here reaches a record, a trace or a log: the frame lives only in
//! the [`TargetHint`] handed to the callback.

use reflex_ax::{FrameReader, FrameTarget};
use reflex_types::{AppId, AxTree};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub use reflex_ax::Frame;

/// Longest a delivery waits for the target's frame: 25 ms (target, not
/// measured). A slower read fires the hint with `frame: None`.
pub const TARGET_FRAME_BOUND: Duration = Duration::from_millis(25);

/// What the step is about to do to its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAction {
    /// An accessibility press (`ax_press`, or `choose` on a row).
    Press,
    /// A pixel click (`click`).
    Click,
    /// Text or keys into the element: `type`, `ax_set`, or a key `press`
    /// with a focused element.
    Type,
    /// Keyboard focus (`ax_focus`).
    Focus,
}

/// The element a live step is about to act on, for drawing a pointer.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetHint {
    /// Its frame on screen in global points, origin at the top-left of the
    /// main display. `None` without a frame reader, or when the read failed
    /// or took longer than [`TARGET_FRAME_BOUND`].
    pub frame: Option<Frame>,
    /// Its role (`Button`, `TextField`, ...), when known.
    pub role: Option<String>,
    /// Its own title or label, never its value or the text typed. Always
    /// `None` for a secure field.
    pub title: Option<String>,
    /// What is about to happen to it.
    pub action: TargetAction,
    /// True for a password or other secure field.
    pub secure: bool,
}

/// The callback set with [`crate::ExecutorBuilder::on_target`].
pub type TargetCallback = Arc<dyn Fn(&TargetHint) + Send + Sync>;

/// Hands hints to the callback on its own thread.
pub(crate) struct Observer {
    tx: Sender<TargetHint>,
}

impl Observer {
    /// Starts the dispatcher thread; `None` when it cannot be started (the
    /// executor then runs with no observer).
    pub(crate) fn start(callback: TargetCallback) -> Option<Observer> {
        let (tx, rx) = mpsc::channel::<TargetHint>();
        thread::Builder::new()
            .name("reflex-target-hint".into())
            .spawn(move || {
                // Ends when the executor, and with it the sender, is dropped.
                for hint in rx {
                    let _ = catch_unwind(AssertUnwindSafe(|| callback(&hint)));
                }
            })
            .ok()?;
        Some(Observer { tx })
    }

    fn send(&self, hint: TargetHint) {
        // The dispatcher only stops with the sender; ignore a closed one.
        let _ = self.tx.send(hint);
    }
}

/// Where the frame is read from.
pub(crate) enum FrameJob {
    /// The node at this path of the gated tree.
    Path(Box<AxTree>, Vec<usize>),
    /// The app's focused element, in the gated process.
    Focused(AppId, Option<i32>),
}

/// Fires `hint` after reading its frame with `reader` for at most `bound`.
pub(crate) fn announce(
    observer: &Observer,
    reader: Option<&Arc<dyn FrameReader>>,
    job: Option<FrameJob>,
    bound: Duration,
    mut hint: TargetHint,
) {
    hint.frame = match (reader, job) {
        (Some(reader), Some(job)) => read_bounded(reader.clone(), job, bound),
        _ => None,
    };
    observer.send(hint);
}

/// Reads the frame on a short-lived thread and waits at most `bound`. A
/// late result is dropped with the thread.
fn read_bounded(reader: Arc<dyn FrameReader>, job: FrameJob, bound: Duration) -> Option<Frame> {
    let (tx, rx) = mpsc::sync_channel::<Option<Frame>>(1);
    thread::Builder::new()
        .name("reflex-target-frame".into())
        .spawn(move || {
            let target = match &job {
                FrameJob::Path(tree, path) => FrameTarget::Path { tree, path },
                FrameJob::Focused(app, pid) => FrameTarget::Focused { app, pid: *pid },
            };
            let frame = catch_unwind(AssertUnwindSafe(|| reader.frame(&target)))
                .ok()
                .and_then(Result::ok)
                .flatten();
            let _ = tx.send(frame);
        })
        .ok()?;
    rx.recv_timeout(bound).ok().flatten()
}
