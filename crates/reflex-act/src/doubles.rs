//! Small ready-made parts for tests and other packages: a confirmer that
//! always answers the same, a kill switch with settable flags and a recorder
//! that keeps records in memory.

use reflex_types::{ActionRecord, Confirmer, GateDecision, KillSwitch, Recorder, RequestRecord};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A [`Confirmer`] that always gives the same answer at once, and counts
/// the questions.
#[derive(Debug)]
pub struct AutoConfirmer {
    answer: bool,
    calls: AtomicUsize,
    descriptions: Mutex<Vec<String>>,
}

impl AutoConfirmer {
    /// Always says yes.
    pub fn yes() -> Self {
        Self::answering(true)
    }

    /// Always says no.
    pub fn no() -> Self {
        Self::answering(false)
    }

    /// Always gives `answer`.
    pub fn answering(answer: bool) -> Self {
        AutoConfirmer {
            answer,
            calls: AtomicUsize::new(0),
            descriptions: Mutex::new(Vec::new()),
        }
    }

    /// Number of confirmations asked for.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The description of every confirmation asked for, in order.
    pub fn descriptions(&self) -> Vec<String> {
        lock(&self.descriptions).clone()
    }
}

impl Confirmer for AutoConfirmer {
    fn confirm(&self, description: &str, _decision: &GateDecision) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.descriptions).push(description.to_owned());
        self.answer
    }
}

/// A [`KillSwitch`] whose flags are set by hand.
///
/// Starts able to monitor, with no stop request and an idle user.
#[derive(Debug)]
pub struct ManualKillSwitch {
    can_monitor: AtomicBool,
    stop: AtomicBool,
    active: AtomicBool,
    active_until: Mutex<Option<Instant>>,
    resets: AtomicUsize,
}

impl Default for ManualKillSwitch {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualKillSwitch {
    /// Able to monitor, no stop request, user idle.
    pub fn new() -> Self {
        ManualKillSwitch {
            can_monitor: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
            active_until: Mutex::new(None),
            resets: AtomicUsize::new(0),
        }
    }

    /// A switch that cannot monitor the stop key, so live modes refuse.
    pub fn unmonitored() -> Self {
        let k = Self::new();
        k.set_can_monitor(false);
        k
    }

    /// Sets what [`KillSwitch::can_monitor`] returns.
    pub fn set_can_monitor(&self, on: bool) {
        self.can_monitor.store(on, Ordering::SeqCst);
    }

    /// Presses the stop key.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Marks the user active (true) or idle (false) until changed.
    pub fn set_user_active(&self, active: bool) {
        self.active.store(active, Ordering::SeqCst);
        if !active {
            *lock(&self.active_until) = None;
        }
    }

    /// Marks the user active for `period` from now, then idle.
    pub fn user_active_for(&self, period: Duration) {
        *lock(&self.active_until) = Some(Instant::now() + period);
    }

    /// Number of calls to [`KillSwitch::reset`].
    pub fn resets(&self) -> usize {
        self.resets.load(Ordering::SeqCst)
    }
}

impl KillSwitch for ManualKillSwitch {
    fn can_monitor(&self) -> bool {
        self.can_monitor.load(Ordering::SeqCst)
    }

    fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// True while marked active, or until the end of a `user_active_for`
    /// period. The window is not used: the flags say directly whether the
    /// user counts as active.
    fn user_active_within(&self, _window: Duration) -> bool {
        self.active.load(Ordering::SeqCst)
            || lock(&self.active_until).is_some_and(|until| Instant::now() < until)
    }

    fn reset(&self) {
        self.stop.store(false, Ordering::SeqCst);
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

/// A [`Recorder`] that keeps every record in memory.
#[derive(Debug, Default)]
pub struct MemoryRecorder {
    records: Mutex<Vec<ActionRecord>>,
    requests: Mutex<Vec<RequestRecord>>,
}

impl MemoryRecorder {
    /// An empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of every record so far, in order.
    pub fn records(&self) -> Vec<ActionRecord> {
        lock(&self.records).clone()
    }

    /// Number of records so far.
    pub fn len(&self) -> usize {
        lock(&self.records).len()
    }

    /// True when nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A copy of every request record so far, in order.
    pub fn requests(&self) -> Vec<RequestRecord> {
        lock(&self.requests).clone()
    }

    /// Forgets every record and request record.
    pub fn clear(&self) {
        lock(&self.records).clear();
        lock(&self.requests).clear();
    }
}

impl Recorder for MemoryRecorder {
    fn record(&self, record: &ActionRecord) {
        lock(&self.records).push(record.clone());
    }

    fn record_request(&self, record: &RequestRecord) {
        lock(&self.requests).push(record.clone());
    }
}
