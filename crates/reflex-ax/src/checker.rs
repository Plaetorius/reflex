//! [`EventChecker`]: waits for a postcondition by evaluating it each time the
//! app reports a change. No polling, no screenshot, no model.

use crate::eval::eval;
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, CancelToken, CheckOutcome, Checker, Predicate,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default longest single wait on the event channel. Between two waits the
/// checker looks at the cancel token and the deadline. It never re-reads the
/// tree on this timer.
pub const DEFAULT_SLICE: Duration = Duration::from_millis(20);

/// A [`Checker`] driven by an [`AxSource`]'s change notifications.
///
/// `wait_for` subscribes first, then takes one snapshot and evaluates it, so
/// a change between the two cannot be missed. After that it blocks on the
/// event channel and takes a fresh snapshot only when an event arrives. A
/// burst of events already queued is drained first, so one snapshot covers
/// it. With no events the tree is read exactly once, however long the
/// timeout.
///
/// Generic over the source: `EventChecker::new(Arc<FixtureWorld>)` and
/// `EventChecker::new(Arc<dyn AxSource>)` both work.
pub struct EventChecker<S: AxSource + ?Sized = dyn AxSource> {
    source: Arc<S>,
    slice: Duration,
}

impl<S: AxSource + ?Sized> Clone for EventChecker<S> {
    fn clone(&self) -> Self {
        EventChecker {
            source: Arc::clone(&self.source),
            slice: self.slice,
        }
    }
}

impl<S: AxSource + ?Sized> std::fmt::Debug for EventChecker<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventChecker")
            .field("slice", &self.slice)
            .finish_non_exhaustive()
    }
}

impl<S: AxSource + ?Sized> EventChecker<S> {
    /// A checker reading trees and events from `source`.
    pub fn new(source: Arc<S>) -> Self {
        EventChecker {
            source,
            slice: DEFAULT_SLICE,
        }
    }

    /// Sets the longest single wait on the event channel (default
    /// [`DEFAULT_SLICE`]). It bounds how late cancellation and the deadline
    /// are noticed. A zero slice is raised to one millisecond.
    pub fn with_slice(mut self, slice: Duration) -> Self {
        self.slice = slice.max(Duration::from_millis(1));
        self
    }

    /// The source this checker reads.
    pub fn source(&self) -> &Arc<S> {
        &self.source
    }

    /// Like [`Checker::wait_for`], and also returns the last tree read, so a
    /// caller can record the state after a step. The tree is `None` only
    /// when no snapshot succeeded (subscribe or the first snapshot failed,
    /// or the token was already cancelled).
    pub fn wait_for_with_tree(
        &self,
        app: &AppId,
        predicate: &Predicate,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> (CheckOutcome, Option<AxTree>) {
        let start = Instant::now();
        let deadline = start + timeout;
        if cancel.is_cancelled() {
            return (CheckOutcome::Cancelled, None);
        }
        // Subscribe before the first snapshot: a change that lands between
        // the two then shows up as an event instead of being lost.
        let events = match self.source.subscribe(app) {
            Ok(rx) => rx,
            Err(e) => return (CheckOutcome::Error(e), None),
        };
        let eval_start = Instant::now();
        let mut tree = match self.source.snapshot(app) {
            Ok(t) => t,
            Err(e) => return (CheckOutcome::Error(e), None),
        };
        if eval(predicate, &tree) {
            let outcome = CheckOutcome::Passed {
                app_response: Duration::ZERO,
                feedback: eval_start.elapsed(),
            };
            return (outcome, Some(tree));
        }
        loop {
            if cancel.is_cancelled() {
                return (CheckOutcome::Cancelled, Some(tree));
            }
            let now = Instant::now();
            if now >= deadline {
                return (CheckOutcome::TimedOut, Some(tree));
            }
            let wait = self.slice.min(deadline - now);
            let first = match events.recv_timeout(wait) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    let e = AxError::Platform(format!("the event stream of {app} closed"));
                    return (CheckOutcome::Error(e), Some(tree));
                }
            };
            // One snapshot covers the whole burst. If the channel closed
            // behind it, the state those events announced is still judged
            // and the next turn reports the closed channel.
            drain(&events);
            tree = match self.source.snapshot(app) {
                Ok(t) => t,
                Err(e) => return (CheckOutcome::Error(e), Some(tree)),
            };
            if eval(predicate, &tree) {
                // The first event of the burst is the earliest moment the
                // app reported the change, so `feedback` errs long rather
                // than short.
                let outcome = CheckOutcome::Passed {
                    app_response: first.at.saturating_duration_since(start),
                    feedback: first.at.elapsed(),
                };
                return (outcome, Some(tree));
            }
        }
    }
}

/// Empties the events already queued.
fn drain(events: &Receiver<AxEvent>) {
    while events.try_recv().is_ok() {}
}

impl<S: AxSource + ?Sized> Checker for EventChecker<S> {
    fn wait_for(
        &self,
        app: &AppId,
        predicate: &Predicate,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> CheckOutcome {
        self.wait_for_with_tree(app, predicate, timeout, cancel).0
    }
}
