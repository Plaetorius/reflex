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
/// timeout. A partial tree ([`AxTree::partial`]) never passes: it is
/// unknown, so the checker keeps waiting and a timeout returns it as is.
///
/// Generic over the source: `EventChecker::new(Arc<FixtureWorld>)` and
/// `EventChecker::new(Arc<dyn AxSource>)` both work.
pub struct EventChecker<S: AxSource + ?Sized = dyn AxSource> {
    source: Arc<S>,
    slice: Duration,
    quick: Option<Arc<dyn QuickCheck>>,
}

/// A cheaper way to answer some predicates than a full snapshot, tried by
/// [`EventChecker`] after each event before it falls back to a snapshot.
///
/// The answer must follow the same rule as [`crate::eval`] on a complete
/// tree of the same process the source reads. `None` means "not supported
/// here"; `Some(Err(_))` means "could not answer"; both make the checker take
/// a snapshot instead.
pub trait QuickCheck: Send + Sync {
    /// Answers `predicate` for `app` without a walk, when it can.
    fn quick_check(&self, app: &AppId, predicate: &Predicate) -> Option<Result<bool, AxError>>;
}

impl<S: AxSource + ?Sized> Clone for EventChecker<S> {
    fn clone(&self) -> Self {
        EventChecker {
            source: Arc::clone(&self.source),
            slice: self.slice,
            quick: self.quick.clone(),
        }
    }
}

impl<S: AxSource + ?Sized> std::fmt::Debug for EventChecker<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventChecker")
            .field("slice", &self.slice)
            .field("quick", &self.quick.is_some())
            .finish_non_exhaustive()
    }
}

impl<S: AxSource + ?Sized> EventChecker<S> {
    /// A checker reading trees and events from `source`.
    pub fn new(source: Arc<S>) -> Self {
        EventChecker {
            source,
            slice: DEFAULT_SLICE,
            quick: None,
        }
    }

    /// Tries `quick` after each event before taking a snapshot. When it
    /// answers true the check passes at once (`feedback` is then the quick
    /// read's cost) and one snapshot is taken afterwards for the record;
    /// when it answers false the checker waits for the next event without a
    /// snapshot. `MacAx` implements [`QuickCheck`].
    pub fn with_quick(mut self, quick: Arc<dyn QuickCheck>) -> Self {
        self.quick = Some(quick);
        self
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
        if judged_true(predicate, &tree) {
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
            // One read covers the whole burst. If the channel closed behind
            // it, the state those events announced is still judged and the
            // next turn reports the closed channel.
            drain(&events);
            // The first event of the burst is the earliest moment the app
            // reported the change, so `feedback` errs long rather than short.
            let passed = || CheckOutcome::Passed {
                app_response: first.at.saturating_duration_since(start),
                feedback: first.at.elapsed(),
            };
            match self
                .quick
                .as_ref()
                .and_then(|q| q.quick_check(app, predicate))
            {
                Some(Ok(true)) => {
                    let outcome = passed();
                    // For the record only: the verdict is already given.
                    if let Ok(t) = self.source.snapshot(app) {
                        tree = t;
                    }
                    return (outcome, Some(tree));
                }
                Some(Ok(false)) => continue,
                Some(Err(_)) | None => {}
            }
            tree = match self.source.snapshot(app) {
                Ok(t) => t,
                Err(e) => return (CheckOutcome::Error(e), Some(tree)),
            };
            if judged_true(predicate, &tree) {
                return (passed(), Some(tree));
            }
        }
    }
}

/// True when the tree shows the predicate true. A partial tree is unknown,
/// never evidence: something cut away could change the answer either way
/// (a `!exists(..)` or a `count(..)` most obviously), so it never passes and
/// the checker waits for the next event.
fn judged_true(predicate: &Predicate, tree: &AxTree) -> bool {
    !tree.partial && eval(predicate, tree)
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
