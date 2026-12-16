//! `MacActivations`: an [`ActivationHistory`] fed by `NSWorkspace`
//! notifications (`didActivateApplication`, `didTerminateApplication`).
//!
//! No permission is needed: `NSWorkspace` notifications and the process
//! list are open to any process. Nothing is polled.
//!
//! # Delivery
//!
//! `NSWorkspace` posts its notifications on the main thread, so they reach
//! this process only while its main thread runs its run loop (an AppKit
//! app, or `CFRunLoopRun` on the main thread). A process whose main thread
//! is busy elsewhere gets none. Two things keep the answer right anyway:
//!
//! - every [`AppActivations::previous_app`] (and [`MacActivations::note_front`])
//!   first reads the frontmost process from LaunchServices ([`front_pid`])
//!   and records it when the history does not already have it in front;
//! - [`MacActivations::record`] takes activations from another source, such
//!   as a host shell that observes them itself.

use crate::apps::{Activation, ActivationHistory, AppActivations};
use crate::mac::{alive, front_pid};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};
use reflex_types::now_unix_ms;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

/// The app activation history of this Mac. See the module documentation
/// for when notifications arrive. Dropping it removes its observers.
#[derive(Debug)]
pub struct MacActivations {
    history: Arc<Mutex<ActivationHistory>>,
    center: Retained<NSNotificationCenter>,
    tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

// SAFETY: `NSNotificationCenter` is documented as thread-safe, and the
// observer tokens are opaque objects this type only passes back to it in
// `removeObserver:` (also thread-safe). The history is behind a mutex.
unsafe impl Send for MacActivations {}
// SAFETY: as above; no method mutates an Objective-C object through `&self`.
unsafe impl Sync for MacActivations {}

/// The app a workspace notification is about.
fn app_of(n: &NSNotification) -> Option<Retained<NSRunningApplication>> {
    let info = n.userInfo()?;
    // SAFETY: an immutable framework constant, valid for the process.
    let key: &AnyObject = unsafe { NSWorkspaceApplicationKey }.as_ref();
    info.objectForKey(key)?
        .downcast::<NSRunningApplication>()
        .ok()
}

/// The activation of a running application, when it has a bundle id.
fn activation_of(app: &NSRunningApplication) -> Option<Activation> {
    Some(Activation {
        bundle_id: app.bundleIdentifier()?.to_string(),
        pid: app.processIdentifier(),
        at_unix_ms: now_unix_ms(),
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// True when the process still runs as the same app (a reused pid with
/// another bundle does not count).
fn still_running(a: &Activation) -> bool {
    alive(a.pid)
        && NSRunningApplication::runningApplicationWithProcessIdentifier(a.pid).is_some_and(|r| {
            !r.isTerminated()
                && r.bundleIdentifier()
                    .is_some_and(|b| b.to_string().eq_ignore_ascii_case(&a.bundle_id))
        })
}

impl MacActivations {
    /// Starts observing activations into `history` (set its capacity and
    /// skipped bundle ids, Reflex's own, there). The current frontmost app
    /// is recorded at once.
    pub fn start(history: ActivationHistory) -> Self {
        let history = Arc::new(Mutex::new(history));
        let center = NSWorkspace::sharedWorkspace().notificationCenter();

        let h = Arc::clone(&history);
        let on_activate = RcBlock::new(move |n: NonNull<NSNotification>| {
            // SAFETY: the notification is valid for the duration of the block.
            let n = unsafe { n.as_ref() };
            if let Some(a) = app_of(n).as_deref().and_then(activation_of) {
                lock(&h).record(a);
            }
        });
        let h = Arc::clone(&history);
        let on_terminate = RcBlock::new(move |n: NonNull<NSNotification>| {
            // SAFETY: as above.
            let n = unsafe { n.as_ref() };
            if let Some(app) = app_of(n) {
                lock(&h).forget(app.processIdentifier());
            }
        });

        let mut tokens = Vec::new();
        // SAFETY: framework constants, valid for the process.
        let names = unsafe {
            [
                (NSWorkspaceDidActivateApplicationNotification, &on_activate),
                (
                    NSWorkspaceDidTerminateApplicationNotification,
                    &on_terminate,
                ),
            ]
        };
        for (name, block) in names {
            // SAFETY: the block only locks a mutex shared through an `Arc`
            // and reads the notification it is given, so running it on the
            // posting thread (queue `nil`) is sound. The center copies the
            // block and keeps it until `removeObserver:` in `Drop`.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, block)
            };
            tokens.push(token);
        }
        let me = MacActivations {
            history,
            center,
            tokens,
        };
        me.note_front();
        me
    }

    /// Reads the frontmost process now and records it unless the history
    /// already has it in front (or it is skipped). Returns it when it was
    /// read. One LaunchServices read; it messages no app.
    pub fn note_front(&self) -> Option<Activation> {
        self.note(front_pid()?)
    }

    fn note(&self, pid: i32) -> Option<Activation> {
        let a = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .as_deref()
            .and_then(activation_of)?;
        let mut h = lock(&self.history);
        if h.newest().map(|n| n.pid) != Some(pid) {
            h.record(a.clone());
        }
        Some(a)
    }

    /// Records an activation reported by another source (a host shell
    /// observing activations itself). Skipped apps are ignored.
    pub fn record(&self, bundle_id: &str, pid: i32) {
        lock(&self.history).record(Activation {
            bundle_id: bundle_id.to_owned(),
            pid,
            at_unix_ms: now_unix_ms(),
        });
    }
}

impl AppActivations for MacActivations {
    /// Notes the frontmost app first (see [`MacActivations::note_front`]),
    /// then applies [`ActivationHistory::previous`] with the frontmost
    /// process and a liveness check per candidate (the process exists and
    /// still has the recorded bundle id). The checks run outside the lock.
    fn previous_app(&self) -> Option<Activation> {
        let front = front_pid();
        if let Some(pid) = front {
            self.note(pid);
        }
        let snapshot = lock(&self.history).clone();
        snapshot.previous(front, still_running)
    }

    fn recent(&self) -> Vec<Activation> {
        lock(&self.history).entries().cloned().collect()
    }
}

impl Drop for MacActivations {
    fn drop(&mut self) {
        for token in &self.tokens {
            let token: &AnyObject = token.as_ref();
            // SAFETY: the token was returned by this center's
            // `addObserverForName:...`; removing it releases the block.
            unsafe { self.center.removeObserver(token) };
        }
    }
}
