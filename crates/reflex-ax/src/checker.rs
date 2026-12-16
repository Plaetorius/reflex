//! [`EventChecker`]: waits for a postcondition by evaluating it each time the
//! app reports a change, plus a few re-reads at fixed times. No polling, no
//! screenshot, no model.

use crate::eval::{proven_knowing, RunningFacts};
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, CancelToken, CheckOutcome, Checker, Predicate,
    Selector,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default longest single wait on the event channel. Between two waits the
/// checker looks at the cancel token and the deadline. It never re-reads the
/// tree on this timer.
pub const DEFAULT_SLICE: Duration = Duration::from_millis(20);

/// Default times, from the start of a wait, at which the checker reads the
/// state again even without an event: some apps (Notes) post almost no
/// notifications, and a check whose state is already true must not wait for
/// its timeout. Three reads at most, so this is not a poll.
pub const DEFAULT_REREADS: [Duration; 3] = [
    Duration::from_millis(150),
    Duration::from_millis(400),
    Duration::from_millis(1000),
];

/// A re-read is skipped when a read started this recently before it was due.
const RECENT: Duration = Duration::from_millis(50);

/// A [`Checker`] driven by an [`AxSource`]'s change notifications.
///
/// `wait_for` subscribes first, then takes one snapshot and evaluates it, so
/// a change between the two cannot be missed. After that it blocks on the
/// event channel and reads the state again when an event arrives. A burst of
/// events already queued is drained first, so one read covers it.
///
/// It also reads the state at a few fixed times after the start
/// ([`DEFAULT_REREADS`]: 150 ms, 400 ms, 1 s), for apps that post no
/// notification for the change; a re-read is skipped when an event caused a
/// read within the last 50 ms. With no events the tree is read at most
/// `1 + rereads` times, however long the timeout.
///
/// A read passes only when [`crate::judge`] gives [`crate::Truth::True`]. On
/// a partial tree ([`AxTree::partial`]) a verdict may be unknown (a node
/// absent, a value not read); the checker then keeps waiting exactly as for
/// false. At the deadline it returns [`CheckOutcome::TimedOut`] with the last
/// tree, with no further evaluation, so an unknown verdict never passes.
///
/// Generic over the source: `EventChecker::new(Arc<FixtureWorld>)` and
/// `EventChecker::new(Arc<dyn AxSource>)` both work.
pub struct EventChecker<S: AxSource + ?Sized = dyn AxSource> {
    source: Arc<S>,
    slice: Duration,
    quick: Option<Arc<dyn QuickCheck>>,
    rereads: Vec<Duration>,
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

    /// A partial tree holding the element `target` addresses, read without
    /// a full walk, for a caller that needs a tree path to act on it (a
    /// gate, a sink). Along the way to the element it has the shape of a
    /// snapshot, so [`reflex_types::AxNode::find_path`] gives the same node
    /// and the path locates it as one from a snapshot; the rest is cut.
    ///
    /// `None` when not supported for this selector, `Some(Err(_))` when the
    /// element was not found or could not be read: the caller then takes a
    /// snapshot. The default supports nothing; `MacAx` supports menu items
    /// ([`crate::MacAx::menu_tree`]).
    fn target_tree(&self, app: &AppId, target: &Selector) -> Option<Result<AxTree, AxError>> {
        let _ = (app, target);
        None
    }
}

impl<S: AxSource + ?Sized> Clone for EventChecker<S> {
    fn clone(&self) -> Self {
        EventChecker {
            source: Arc::clone(&self.source),
            slice: self.slice,
            quick: self.quick.clone(),
            rereads: self.rereads.clone(),
        }
    }
}

impl<S: AxSource + ?Sized> std::fmt::Debug for EventChecker<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventChecker")
            .field("slice", &self.slice)
            .field("quick", &self.quick.is_some())
            .field("rereads", &self.rereads)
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
            rereads: DEFAULT_REREADS.to_vec(),
        }
    }

    /// Sets the times, from the start of a wait, at which the state is read
    /// again without an event (default [`DEFAULT_REREADS`]). Empty turns
    /// re-reads off. A pass from a re-read reports `app_response` up to that
    /// read and `feedback` as the read's own cost.
    pub fn with_rereads(mut self, mut at: Vec<Duration>) -> Self {
        at.sort();
        self.rereads = at;
        self
    }

    /// Tries `quick` after each event before taking a snapshot. When it
    /// answers true the check passes at once (`feedback` is then the quick
    /// read's cost) and [`EventChecker::wait_for_with_tree`] takes one
    /// snapshot afterwards for the record;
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
    ///
    /// For that tree, the first read is always a snapshot, and a pass by
    /// the quick path is followed by one snapshot for the record.
    /// [`Checker::wait_for`] keeps no tree and takes neither: every read,
    /// the first included, tries the quick path first.
    pub fn wait_for_with_tree(
        &self,
        app: &AppId,
        predicate: &Predicate,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> (CheckOutcome, Option<AxTree>) {
        self.run(app, predicate, timeout, cancel, true)
    }

    /// The wait; `keep` asks for the last tree (see
    /// [`EventChecker::wait_for_with_tree`]).
    fn run(
        &self,
        app: &AppId,
        predicate: &Predicate,
        timeout: Duration,
        cancel: &CancelToken,
        keep: bool,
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
        let mut tree = None;
        let first = if keep {
            self.source.snapshot(app).map(|t| {
                let pass = self.proves(app, predicate, &t);
                tree = Some(t);
                pass
            })
        } else {
            self.judge(app, predicate, &mut tree)
                .map(|j| j != Judged::Fail)
        };
        let passed = match first {
            Ok(p) => p,
            Err(e) => return (CheckOutcome::Error(e), None),
        };
        if passed {
            let outcome = CheckOutcome::Passed {
                app_response: Duration::ZERO,
                feedback: eval_start.elapsed(),
            };
            return (outcome, tree);
        }
        // Every read counts from when it started: a long first snapshot
        // must not stand in for a re-read due after its start.
        let mut last_read = eval_start;
        let mut rereads = self
            .rereads
            .iter()
            .map(|d| start + *d)
            .filter(|t| *t < deadline)
            .peekable();
        loop {
            if cancel.is_cancelled() {
                return (CheckOutcome::Cancelled, tree);
            }
            let now = Instant::now();
            if now >= deadline {
                return (CheckOutcome::TimedOut, tree);
            }
            if let Some(&due) = rereads.peek() {
                if now >= due {
                    rereads.next();
                    if last_read + RECENT > due {
                        continue;
                    }
                    // A read with no event behind it.
                    let read_start = Instant::now();
                    drain(&events);
                    last_read = read_start;
                    match self.judge(app, predicate, &mut tree) {
                        Ok(Judged::Fail) => continue,
                        Ok(pass) => {
                            let outcome = CheckOutcome::Passed {
                                app_response: read_start.saturating_duration_since(start),
                                feedback: read_start.elapsed(),
                            };
                            if keep {
                                self.record(pass, app, &mut tree);
                            }
                            return (outcome, tree);
                        }
                        Err(e) => return (CheckOutcome::Error(e), tree),
                    }
                }
            }
            let mut wait = self.slice.min(deadline - now);
            if let Some(&due) = rereads.peek() {
                wait = wait.min(due.saturating_duration_since(now));
            }
            let first = match events.recv_timeout(wait) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    let e = AxError::Platform(format!("the event stream of {app} closed"));
                    return (CheckOutcome::Error(e), tree);
                }
            };
            // One read covers the whole burst. If the channel closed behind
            // it, the state those events announced is still judged and the
            // next turn reports the closed channel.
            drain(&events);
            last_read = Instant::now();
            match self.judge(app, predicate, &mut tree) {
                Ok(Judged::Fail) => {}
                Ok(pass) => {
                    // The first event of the burst is the earliest moment
                    // the app reported the change, so `feedback` errs long
                    // rather than short.
                    let outcome = CheckOutcome::Passed {
                        app_response: first.at.saturating_duration_since(start),
                        feedback: first.at.elapsed(),
                    };
                    if keep {
                        self.record(pass, app, &mut tree);
                    }
                    return (outcome, tree);
                }
                Err(e) => return (CheckOutcome::Error(e), tree),
            }
        }
    }

    /// Reads the state once: the quick path when it answers, else a
    /// snapshot, which replaces `tree`.
    fn judge(
        &self,
        app: &AppId,
        predicate: &Predicate,
        tree: &mut Option<AxTree>,
    ) -> Result<Judged, AxError> {
        match self
            .quick
            .as_ref()
            .and_then(|q| q.quick_check(app, predicate))
        {
            Some(Ok(true)) => return Ok(Judged::QuickPass),
            Some(Ok(false)) => return Ok(Judged::Fail),
            Some(Err(_)) | None => {}
        }
        let fresh = self.source.snapshot(app)?;
        let pass = self.proves(app, predicate, &fresh);
        *tree = Some(fresh);
        Ok(if pass { Judged::TreePass } else { Judged::Fail })
    }

    /// [`crate::proven`], with any `running(..)`, `hidden(..)` and window
    /// flag answered by the source at this moment
    /// ([`RunningFacts::ask_about`] for `app`).
    fn proves(&self, app: &AppId, predicate: &Predicate, tree: &AxTree) -> bool {
        let running = RunningFacts::ask_about(app, predicate, self.source.as_ref());
        proven_knowing(predicate, tree, &running)
    }

    /// After a quick pass, one snapshot for the record, taken once the
    /// verdict and its timing are fixed. A failed read keeps the older tree.
    fn record(&self, judged: Judged, app: &AppId, tree: &mut Option<AxTree>) {
        if judged == Judged::QuickPass {
            if let Ok(t) = self.source.snapshot(app) {
                *tree = Some(t);
            }
        }
    }
}

/// The outcome of one read of the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judged {
    /// Not proven.
    Fail,
    /// Proven by the quick path; the tree held is older.
    QuickPass,
    /// Proven by the snapshot just taken.
    TreePass,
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
        // No tree is returned, so none is read only to be kept.
        self.run(app, predicate, timeout, cancel, false).0
    }
}
