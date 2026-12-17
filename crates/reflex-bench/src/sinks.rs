//! Input sink decorators used by the benchmarks. Each wraps another sink
//! (on the fixture, the in-memory world) and adds nothing that can reach a
//! real app: they only forward, time or withhold calls.

use reflex_types::{ActError, AppId, InputSink, StepAction};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Records the moment of every call, taken just before the call is
/// forwarded: the moment the input leaves the executor.
pub struct StampSink {
    inner: Arc<dyn InputSink>,
    stamps: Mutex<Vec<Instant>>,
}

impl StampSink {
    /// Wraps `inner`.
    pub fn new(inner: Arc<dyn InputSink>) -> Self {
        StampSink {
            inner,
            stamps: Mutex::new(Vec::new()),
        }
    }

    /// Every call's moment, in order.
    pub fn stamps(&self) -> Vec<Instant> {
        lock(&self.stamps).clone()
    }

    /// Number of calls so far.
    pub fn calls(&self) -> usize {
        lock(&self.stamps).len()
    }
}

impl InputSink for StampSink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        lock(&self.stamps).push(Instant::now());
        self.inner.perform(app, action, background)
    }
}

/// What [`FlakySink`] does to a selected call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The call returns `Ok` and nothing is delivered: the app never sees
    /// the input, so the check times out with the state unchanged.
    Drop,
    /// The call returns `Ok` at once and the input is delivered after this
    /// long on another thread: the app responds late.
    Late(Duration),
}

/// True when `delivered` is the delivery of the step action `step`. The
/// executor pins an element-targeting action (press, focus, click, set) to
/// the element the gate judged, so its selector changes on the way to the
/// sink: those match by kind (and value, for a set). Every other action is
/// delivered as rendered and matches by equality.
pub fn same_delivery(step: &StepAction, delivered: &StepAction) -> bool {
    match (step, delivered) {
        (StepAction::AxPress(_), StepAction::AxPress(_))
        | (StepAction::AxFocus(_), StepAction::AxFocus(_))
        | (StepAction::Click(_), StepAction::Click(_)) => true,
        (StepAction::AxSet { value: a, .. }, StepAction::AxSet { value: b, .. }) => a == b,
        _ => step == delivered,
    }
}

/// Which calls [`FlakySink`] faults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Calls by number, from zero.
    Calls(BTreeSet<usize>),
    /// The `nth` call (from zero) whose action is the same delivery as
    /// this one ([`same_delivery`]). Robust to steps the executor skips,
    /// which make no call.
    Action {
        /// The rendered action (boxed: a `StepAction` is far larger than
        /// the other variant).
        action: Box<StepAction>,
        /// Which matching call.
        nth: usize,
    },
}

/// Withholds or delays selected calls to make checks fail on purpose.
/// Every other call is forwarded unchanged.
pub struct FlakySink {
    inner: Arc<dyn InputSink>,
    fault: Fault,
    selected: Mutex<Option<Selection>>,
    matched: AtomicUsize,
    calls: AtomicUsize,
    faulted: AtomicUsize,
    late: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl FlakySink {
    /// Wraps `inner`; calls whose number is in `selected` get `fault`.
    pub fn new(inner: Arc<dyn InputSink>, fault: Fault, selected: BTreeSet<usize>) -> Self {
        Self::selecting(inner, fault, Selection::Calls(selected))
    }

    /// Wraps `inner`; the calls `selection` picks get `fault`.
    pub fn selecting(inner: Arc<dyn InputSink>, fault: Fault, selection: Selection) -> Self {
        FlakySink {
            inner,
            fault,
            selected: Mutex::new(Some(selection)),
            matched: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            faulted: AtomicUsize::new(0),
            late: Mutex::new(Vec::new()),
        }
    }

    fn pick(&self, n: usize, action: &StepAction) -> bool {
        let mut sel = lock(&self.selected);
        match sel.as_mut() {
            None => false,
            Some(Selection::Calls(set)) => set.remove(&n),
            Some(Selection::Action { action: a, nth }) => {
                if !same_delivery(a, action) {
                    return false;
                }
                let seen = self.matched.fetch_add(1, Ordering::SeqCst);
                if seen == *nth {
                    *sel = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Calls so far.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Calls that were dropped or delayed.
    pub fn faulted(&self) -> usize {
        self.faulted.load(Ordering::SeqCst)
    }

    /// Waits for every delayed delivery to land.
    pub fn settle(&self) {
        let handles: Vec<_> = lock(&self.late).drain(..).collect();
        for h in handles {
            // A delivery thread that panicked delivered nothing; the check
            // already saw that.
            let _ = h.join();
        }
    }
}

impl InputSink for FlakySink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.pick(n, action) {
            return self.inner.perform(app, action, background);
        }
        self.faulted.fetch_add(1, Ordering::SeqCst);
        match self.fault {
            Fault::Drop => Ok(()),
            Fault::Late(d) => {
                let (inner, app, action) = (Arc::clone(&self.inner), app.cloned(), action.clone());
                let h = std::thread::spawn(move || {
                    std::thread::sleep(d);
                    // The executor was told Ok already; a late failure is
                    // the check's to see.
                    let _ = inner.perform(app.as_ref(), &action, background);
                });
                lock(&self.late).push(h);
                Ok(())
            }
        }
    }
}
