//! App activation history, for "switch back" (plan v2, 9.4: "subscribe to
//! app activation notifications, keep a short history, activate directly").
//!
//! [`ActivationHistory`] is the pure core: a short, bounded list of the apps
//! that became frontmost, newest first, one entry per process. It never
//! records the apps it is told to skip (Reflex itself).
//! [`ActivationHistory::previous`] is the one rule for "the previous app":
//! the newest entry that is not the current frontmost process and is still
//! running.
//!
//! [`AppActivations`] is the trait a session uses. `MacActivations` (macOS)
//! feeds a history from `NSWorkspace` activation notifications;
//! [`FakeActivations`] is the in-memory one for tests.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

/// One app that became frontmost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    /// Its bundle identifier, as the system reports it.
    pub bundle_id: String,
    /// Its process.
    pub pid: i32,
    /// When it became frontmost (Unix milliseconds), or when it was first
    /// seen in front when no notification told.
    pub at_unix_ms: u64,
}

/// The apps that became frontmost, newest first, one entry per process.
#[derive(Debug, Clone)]
pub struct ActivationHistory {
    capacity: usize,
    /// Bundle identifiers never recorded, lowercased.
    skip: Vec<String>,
    entries: VecDeque<Activation>,
}

impl Default for ActivationHistory {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

impl ActivationHistory {
    /// Entries kept by [`ActivationHistory::default`].
    pub const DEFAULT_CAPACITY: usize = 16;

    /// An empty history keeping at most `capacity` entries (at least 2).
    pub fn new(capacity: usize) -> Self {
        ActivationHistory {
            capacity: capacity.max(2),
            skip: Vec::new(),
            entries: VecDeque::new(),
        }
    }

    /// Never records `bundle_id` (compared without regard to case). Use it
    /// for Reflex's own processes: the shell and the engine.
    pub fn skipping(mut self, bundle_id: &str) -> Self {
        self.skip.push(bundle_id.trim().to_lowercase());
        self
    }

    /// True when `bundle_id` is one this history never records.
    pub fn skips(&self, bundle_id: &str) -> bool {
        let b = bundle_id.trim().to_lowercase();
        self.skip.contains(&b)
    }

    /// Records that `a` became frontmost. A skipped app, or one with an
    /// empty bundle identifier, is ignored. A process already listed moves
    /// to the front; the oldest entry goes once the capacity is reached.
    /// Returns whether it was recorded.
    pub fn record(&mut self, a: Activation) -> bool {
        if a.bundle_id.trim().is_empty() || self.skips(&a.bundle_id) {
            return false;
        }
        self.entries.retain(|e| e.pid != a.pid);
        self.entries.push_front(a);
        self.entries.truncate(self.capacity);
        true
    }

    /// Drops the entry of a process that quit.
    pub fn forget(&mut self, pid: i32) {
        self.entries.retain(|e| e.pid != pid);
    }

    /// The newest entry: the frontmost app, as far as notifications told.
    pub fn newest(&self) -> Option<&Activation> {
        self.entries.front()
    }

    /// Every entry, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &Activation> {
        self.entries.iter()
    }

    /// The previous app: the newest entry that is not the frontmost process
    /// and for which `live` is true (its process still runs, as the same
    /// app).
    ///
    /// `front` is the frontmost process read now, when it could be read.
    /// When it is Reflex (never recorded), the answer is the newest live
    /// entry: the app the user was in before Reflex came to the front. When
    /// it is `None`, the newest entry is taken to be the frontmost one and
    /// is skipped.
    pub fn previous(
        &self,
        front: Option<i32>,
        live: impl Fn(&Activation) -> bool,
    ) -> Option<Activation> {
        let skip_newest = usize::from(front.is_none());
        self.entries
            .iter()
            .skip(skip_newest)
            .filter(|e| Some(e.pid) != front)
            .find(|e| live(e))
            .cloned()
    }
}

/// Where "switch back" goes. Implementations are fed by app activation
/// notifications, never by polling.
pub trait AppActivations: Send + Sync {
    /// The most recent app before the current frontmost one that is still
    /// running, never Reflex itself. `None` when there is none.
    fn previous_app(&self) -> Option<Activation>;

    /// The history, newest first, including apps that may have quit.
    fn recent(&self) -> Vec<Activation>;
}

/// An in-memory [`AppActivations`] for tests: activations, quits and the
/// frontmost process are set by hand.
#[derive(Debug, Default)]
pub struct FakeActivations {
    state: Mutex<FakeState>,
}

#[derive(Debug, Default)]
struct FakeState {
    history: ActivationHistory,
    running: HashSet<i32>,
    /// The frontmost process; `None` means it cannot be read.
    front: Option<i32>,
    clock: u64,
}

impl FakeActivations {
    /// An empty fake over `history` (set its capacity and skipped apps
    /// there).
    pub fn new(history: ActivationHistory) -> Self {
        FakeActivations {
            state: Mutex::new(FakeState {
                history,
                ..FakeState::default()
            }),
        }
    }

    /// `bundle_id` (process `pid`) starts if needed and becomes frontmost,
    /// as an activation notification would report it.
    pub fn activate(&self, bundle_id: &str, pid: i32) {
        let mut st = lock(&self.state);
        st.clock += 1;
        let at_unix_ms = st.clock;
        st.running.insert(pid);
        st.front = Some(pid);
        st.history.record(Activation {
            bundle_id: bundle_id.to_owned(),
            pid,
            at_unix_ms,
        });
    }

    /// Process `pid` quits. Its entry stays in the history, as it would
    /// when the termination notification has not arrived yet.
    pub fn quit(&self, pid: i32) {
        let mut st = lock(&self.state);
        st.running.remove(&pid);
        if st.front == Some(pid) {
            st.front = None;
        }
    }

    /// Sets the frontmost process as read now (`None`: unreadable), without
    /// a notification.
    pub fn set_front(&self, pid: Option<i32>) {
        lock(&self.state).front = pid;
    }
}

impl AppActivations for FakeActivations {
    fn previous_app(&self) -> Option<Activation> {
        let st = lock(&self.state);
        st.history
            .previous(st.front, |a| st.running.contains(&a.pid))
    }

    fn recent(&self) -> Vec<Activation> {
        lock(&self.state).history.entries().cloned().collect()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(b: &str, pid: i32) -> Activation {
        Activation {
            bundle_id: b.into(),
            pid,
            at_unix_ms: 0,
        }
    }

    #[test]
    fn the_previous_app_is_the_newest_other_live_process() {
        let mut h = ActivationHistory::default();
        h.record(act("a", 1));
        h.record(act("b", 2));
        h.record(act("c", 3));
        assert_eq!(h.previous(Some(3), |_| true).map(|a| a.pid), Some(2));
        // Process 2 quit: the one before it.
        assert_eq!(h.previous(Some(3), |a| a.pid != 2).map(|a| a.pid), Some(1));
        // Front unreadable: the newest entry counts as front.
        assert_eq!(h.previous(None, |_| true).map(|a| a.pid), Some(2));
        // A missed notification: 1 is in front but the history says 3.
        assert_eq!(h.previous(Some(1), |_| true).map(|a| a.pid), Some(3));
    }

    #[test]
    fn reflex_is_never_recorded_nor_returned() {
        let mut h = ActivationHistory::default().skipping("dev.Reflex.App");
        h.record(act("a", 1));
        h.record(act("b", 2));
        assert!(!h.record(act("dev.reflex.app", 9)));
        // Reflex in front: switch back goes to the app before it.
        assert_eq!(h.previous(Some(9), |_| true).map(|a| a.pid), Some(2));
        assert!(h.entries().all(|e| e.pid != 9));
    }

    #[test]
    fn one_entry_per_process_and_bounded() {
        let mut h = ActivationHistory::new(3);
        for (i, b) in ["a", "b", "a", "c", "d"].iter().enumerate() {
            let pid = if *b == "a" { 1 } else { 10 + i as i32 };
            h.record(act(b, pid));
        }
        let pids: Vec<i32> = h.entries().map(|e| e.pid).collect();
        assert_eq!(pids, vec![14, 13, 1]);
        h.forget(13);
        assert_eq!(h.entries().count(), 2);
        assert!(!h.record(act("  ", 5)));
    }

    #[test]
    fn nothing_before_the_first_app() {
        let mut h = ActivationHistory::default();
        assert_eq!(h.previous(Some(1), |_| true), None);
        h.record(act("a", 1));
        assert_eq!(h.previous(Some(1), |_| true), None);
        assert_eq!(h.previous(None, |_| true), None);
    }

    #[test]
    fn the_fake_skips_apps_that_quit() {
        let f = FakeActivations::new(ActivationHistory::default().skipping("reflex"));
        f.activate("mail", 1);
        f.activate("notes", 2);
        f.activate("safari", 3);
        assert_eq!(f.previous_app().map(|a| a.bundle_id), Some("notes".into()));
        f.quit(2);
        assert_eq!(f.previous_app().map(|a| a.bundle_id), Some("mail".into()));
        f.activate("reflex", 7);
        assert_eq!(f.previous_app().map(|a| a.bundle_id), Some("safari".into()));
        assert_eq!(f.recent().len(), 3);
    }
}
