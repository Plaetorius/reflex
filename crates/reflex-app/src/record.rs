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
    /// Names that may not be stored, with what was heard for them: replaced
    /// in every string of an action record (request, action, check
    /// predicate, anything else) before it is forwarded.
    hidden: Mutex<Vec<(String, String)>>,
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
            hidden: Mutex::new(Vec::new()),
        }
    }

    /// Sets (or clears) the request text action records carry.
    pub fn set_text(&self, text: Option<String>) {
        if let Ok(mut t) = self.text.lock() {
            *t = text;
        }
    }

    /// Sets the names that may not be stored for the request in progress
    /// (see `vocab::scrub`). An empty list clears them.
    pub fn set_hidden(&self, hidden: Vec<(String, String)>) {
        if let Ok(mut h) = self.hidden.lock() {
            *h = hidden;
        }
    }

    /// Adds names that may not be stored.
    pub fn add_hidden(&self, more: Vec<(String, String)>) {
        if let Ok(mut h) = self.hidden.lock() {
            for x in more {
                if !h.contains(&x) {
                    h.push(x);
                }
            }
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
        let mut r = record.clone();
        if let Some(text) = self.text.lock().ok().and_then(|t| t.clone()) {
            r.request = text;
        }
        let hidden = self.hidden.lock().map(|h| h.clone()).unwrap_or_default();
        if !hidden.is_empty() {
            r = redact_record(&r, &hidden);
        }
        self.inner.record(&r);
    }

    fn record_request(&self, record: &RequestRecord) {
        if let Ok(mut v) = self.requests.lock() {
            v.push(record.clone());
        }
    }
}

/// The record with every hidden name replaced in every string it holds.
/// Goes through its JSON form so no field (a text slot of the action, the
/// check predicate, a gate reason, an error) is missed. Should the record
/// not round-trip, the strings that are known to carry text are redacted
/// and the action is dropped to a redacted copy.
fn redact_record(r: &ActionRecord, hidden: &[(String, String)]) -> ActionRecord {
    fn walk(v: &mut serde_json::Value, hidden: &[(String, String)]) {
        match v {
            serde_json::Value::String(s) => *s = crate::vocab::redact(s, hidden),
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| walk(x, hidden)),
            serde_json::Value::Object(o) => o.values_mut().for_each(|x| walk(x, hidden)),
            _ => {}
        }
    }
    let back = serde_json::to_value(r).ok().and_then(|mut v| {
        walk(&mut v, hidden);
        serde_json::from_value::<ActionRecord>(v).ok()
    });
    back.unwrap_or_else(|| {
        let mut c = r.clone();
        c.request = crate::vocab::redact(&c.request, hidden);
        c.action = c.action.redacted();
        c.check = None;
        c.error = c.error.map(|e| crate::vocab::redact(&e, hidden));
        c
    })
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

    /// An action record as the executor writes it for "open the fixture
    /// conversation with Maria Garcia": the name is in the check predicate.
    const OPEN: &str = r#"{"request_id":"r-1","ts_unix_ms":1,"request":"open the fixture conversation with Maria Garcia","tier":"reflex","routine":"fixture.open_conversation","step_index":0,"action":{"ax_set":{"target":{"identifier":"search"},"value":"Maria Garcia"}},"rung":"link","mode":"drive","clocks":{"connection_us":null,"observation_us":null,"transport_us":null,"inference_us":null,"dispatch_us":143,"app_response_us":0,"feedback_us":11},"check":{"predicate":"window.title == \"Fixture - Maria Garcia\"","kind":"predicate","passed":true},"gate":{"verdict":"allow","reasons":[],"countdown_ms":0},"confirmation":null,"retries":0,"usage":{"calls":0,"tokens_in":0,"tokens_out":0,"cost_usd":null},"local_model_calls":0,"skipped":false,"ok":true,"error":null}"#;

    #[test]
    fn hidden_names_leave_no_field_of_an_action_record() {
        let inner = Arc::new(reflex_act::MemoryRecorder::new());
        let capture = Capture::new(inner.clone());
        let record: ActionRecord = serde_json::from_str(OPEN).unwrap();
        capture.set_hidden(vec![("Maria Garcia".into(), "marie garcia".into())]);
        capture.record(&record);
        let line = serde_json::to_string(&inner.records()[0]).unwrap();
        assert!(!line.contains("Maria Garcia"), "{line}");
        assert!(line.contains("Fixture - marie garcia"), "{line}");
        // Cleared: records pass unchanged.
        capture.set_hidden(Vec::new());
        capture.record(&record);
        assert_eq!(inner.records()[1], record);
    }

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
