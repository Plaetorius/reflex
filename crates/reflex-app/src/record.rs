//! One request record per request.
//!
//! The executor sends a [`RequestRecord`] for every routine run and every
//! finished plan. A request may run several (two clauses, an undo, a
//! fallback after a failed route), and some run none (no match, a question).
//! [`Capture`] sits between the executor and the real recorder: it passes
//! action records through and holds request records back, and the session
//! writes exactly one merged record when the request ends.

use reflex_types::{ActionRecord, Recorder, RequestRecord, Tier};
use std::sync::{Arc, Mutex};

/// A recorder that forwards action records and keeps request records for
/// the session to merge.
pub struct Capture {
    inner: Arc<dyn Recorder>,
    requests: Mutex<Vec<RequestRecord>>,
    /// The request text records carry for the request in progress, when it
    /// differs from what the executor was given (a corrected transcript with
    /// on-screen terms scrubbed, see `vocab::scrub`).
    text: Mutex<Option<String>>,
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture").finish_non_exhaustive()
    }
}

impl Capture {
    /// A capture in front of `inner`.
    pub fn new(inner: Arc<dyn Recorder>) -> Self {
        Capture {
            inner,
            requests: Mutex::new(Vec::new()),
            text: Mutex::new(None),
        }
    }

    /// Sets (or clears) the request text action records carry.
    pub fn set_text(&self, text: Option<String>) {
        if let Ok(mut t) = self.text.lock() {
            *t = text;
        }
    }

    /// The request records held since the last call.
    pub fn take(&self) -> Vec<RequestRecord> {
        self.requests
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    /// Writes the one record of a request to the real recorder.
    pub fn write(&self, record: &RequestRecord) {
        self.inner.record_request(record);
    }
}

impl Recorder for Capture {
    fn record(&self, record: &ActionRecord) {
        match self.text.lock().ok().and_then(|t| t.clone()) {
            Some(text) => {
                let mut r = record.clone();
                r.request = text;
                self.inner.record(&r);
            }
            None => self.inner.record(record),
        }
    }

    fn record_request(&self, record: &RequestRecord) {
        if let Ok(mut v) = self.requests.lock() {
            v.push(record.clone());
        }
    }
}

/// What the session knows about a request besides the executor's records.
#[derive(Debug, Clone)]
pub struct RequestFacts {
    /// The request id.
    pub id: String,
    /// The request as understood.
    pub text: String,
    /// The tier that answered when nothing ran.
    pub tier: Tier,
    /// When the request ended, Unix milliseconds.
    pub end_unix_ms: u64,
    /// True when the session decided the request failed (a question, no
    /// match, a step it refused), whatever the runs say.
    pub failed: bool,
}

/// Merges the records of the runs of one request into one.
///
/// - No run: a record with nothing done and `ok = false`.
/// - One run: that record, under the request's id and text.
/// - Several: the earliest request end and first action, the steps and
///   confirmations summed, routine, app, route and tier of the last run,
///   `ok` only when every run was ok, and the done time of the last run
///   only then.
pub fn merge(facts: &RequestFacts, runs: &[RequestRecord]) -> RequestRecord {
    let Some(last) = runs.last() else {
        return RequestRecord {
            request_id: facts.id.clone(),
            request: facts.text.clone(),
            tier: facts.tier,
            routine: None,
            app: None,
            route: None,
            request_end_unix_ms: facts.end_unix_ms,
            first_action_unix_ms: None,
            done_unix_ms: None,
            steps_run: 0,
            steps_skipped: 0,
            confirmations: 0,
            ok: false,
        };
    };
    let ok = !facts.failed && runs.iter().all(|r| r.ok);
    RequestRecord {
        request_id: facts.id.clone(),
        request: facts.text.clone(),
        tier: last.tier,
        routine: last.routine.clone(),
        app: last.app.clone(),
        route: last.route.clone(),
        request_end_unix_ms: runs
            .iter()
            .map(|r| r.request_end_unix_ms)
            .chain(std::iter::once(facts.end_unix_ms))
            .min()
            .unwrap_or(facts.end_unix_ms),
        first_action_unix_ms: runs.iter().filter_map(|r| r.first_action_unix_ms).min(),
        done_unix_ms: if ok {
            runs.iter().filter_map(|r| r.done_unix_ms).max()
        } else {
            None
        },
        steps_run: runs.iter().map(|r| r.steps_run).sum(),
        steps_skipped: runs.iter().map(|r| r.steps_skipped).sum(),
        confirmations: runs.iter().map(|r| r.confirmations).sum(),
        ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(end: u64, first: Option<u64>, done: Option<u64>, ok: bool) -> RequestRecord {
        RequestRecord {
            request_id: "x".into(),
            request: "x".into(),
            tier: Tier::Reflex,
            routine: Some("r".into()),
            app: None,
            route: Some("link#0".into()),
            request_end_unix_ms: end,
            first_action_unix_ms: first,
            done_unix_ms: done,
            steps_run: 1,
            steps_skipped: 0,
            confirmations: 0,
            ok,
        }
    }

    fn facts(failed: bool) -> RequestFacts {
        RequestFacts {
            id: "req".into(),
            text: "two things".into(),
            tier: Tier::Reflex,
            end_unix_ms: 100,
            failed,
        }
    }

    #[test]
    fn two_runs_become_one() {
        let r = merge(
            &facts(false),
            &[
                run(100, Some(120), Some(150), true),
                run(100, Some(160), Some(200), true),
            ],
        );
        assert_eq!(r.request_id, "req");
        assert_eq!(r.time_to_done_ms(), Some(100));
        assert_eq!(r.time_to_first_action_ms(), Some(20));
        assert_eq!(r.steps_run, 2);
        assert!(r.ok);
    }

    #[test]
    fn any_failure_fails_the_request() {
        let r = merge(
            &facts(false),
            &[
                run(100, Some(120), Some(150), true),
                run(100, None, None, false),
            ],
        );
        assert!(!r.ok);
        assert_eq!(r.done_unix_ms, None);
        let r = merge(&facts(true), &[run(100, Some(120), Some(150), true)]);
        assert!(!r.ok);
    }

    #[test]
    fn nothing_ran() {
        let r = merge(&facts(false), &[]);
        assert!(!r.ok);
        assert_eq!(r.routine, None);
        assert_eq!(r.request_end_unix_ms, 100);
    }
}
