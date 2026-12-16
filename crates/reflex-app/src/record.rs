//! One request record per request.
//!
//! The executor sends a [`RequestRecord`] for every routine run and every
//! finished plan. A request may run several (two clauses, an undo, a
//! fallback after a failed route), and some run none (no match, a question).
//! [`Capture`] sits between the executor and the real recorder: it passes
//! action records through and holds request records back, and the session
//! writes exactly one merged record when the request ends.

use reflex_types::{ActionRecord, Predicate, Recorder, RequestRecord, Routine, SlotValues, Tier};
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
    /// The routine running and its slot values, so a record's action and
    /// check can be rendered again from redacted values.
    rendering: Mutex<Option<(Routine, SlotValues)>>,
    /// Also gets every action record, after redaction, while set: the
    /// learner's trace of a step-planned request (see [`crate::learn`]).
    /// In memory only.
    tap: Mutex<Option<Arc<dyn Recorder>>>,
    /// The sum of the action records' retries since the last
    /// [`Capture::take_retries`], for the request's resolution record.
    retries: std::sync::atomic::AtomicU32,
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
            rendering: Mutex::new(None),
            tap: Mutex::new(None),
            retries: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// The retries counted since the last call, and a fresh count.
    pub fn take_retries(&self) -> u32 {
        self.retries.swap(0, std::sync::atomic::Ordering::SeqCst)
    }

    /// Writes the resolution record of a request to the real recorder.
    pub fn write_resolution(&self, record: &reflex_types::ResolutionRecord) {
        self.inner.record_resolution(record);
    }

    /// Sets (or clears) the recorder that also gets each action record.
    pub fn set_tap(&self, tap: Option<Arc<dyn Recorder>>) {
        if let Ok(mut t) = self.tap.lock() {
            *t = tap;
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

    /// Sets (or clears) the routine running and its slot values.
    pub fn set_rendering(&self, rendering: Option<(Routine, SlotValues)>) {
        if let Ok(mut r) = self.rendering.lock() {
            *r = rendering;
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
        self.retries
            .fetch_add(record.retries, std::sync::atomic::Ordering::SeqCst);
        let mut r = record.clone();
        if let Some(text) = self.text.lock().ok().and_then(|t| t.clone()) {
            r.request = text;
        }
        let rendering = self.rendering.lock().ok().and_then(|x| x.clone());
        if let Some((routine, _)) = &rendering {
            hide_menu_titles(&mut r, routine);
        }
        let hidden = self.hidden.lock().map(|h| h.clone()).unwrap_or_default();
        if !hidden.is_empty() {
            if let Some((routine, slots)) = self.rendering.lock().ok().and_then(|x| x.clone()) {
                rerender(&mut r, &routine, &slots, &hidden);
            }
            r = redact_record(&r, &hidden);
        }
        if let Some(tap) = self.tap.lock().ok().and_then(|t| t.clone()) {
            tap.record(&r);
        }
        self.inner.record(&r);
    }

    fn record_request(&self, record: &RequestRecord) {
        if let Ok(mut v) = self.requests.lock() {
            v.push(record.clone());
        }
    }

    /// Passed on as is: the session redacts it before.
    fn record_resolution(&self, record: &reflex_types::ResolutionRecord) {
        self.inner.record_resolution(record);
    }
}

/// What a menu item's title becomes in a record.
pub const MENU_ITEM_MARK: &str = "<menu item>";

/// A record of a menu routine ([`crate::menus`]) names its item by the
/// routine id only: the title in a press-by-title step, and in an error, is
/// replaced by [`MENU_ITEM_MARK`].
fn hide_menu_titles(r: &mut ActionRecord, routine: &Routine) {
    if !crate::menus::is_menu_routine(routine) || r.routine.as_ref() != Some(&routine.id) {
        return;
    }
    let titles: Vec<String> = routine
        .routes
        .iter()
        .flat_map(|route| route.steps())
        .filter_map(|s| match &s.action {
            reflex_types::StepAction::AxPress(sel) => sel.title.clone(),
            _ => None,
        })
        .filter(|t| !t.trim().is_empty())
        .collect();
    if let reflex_types::StepAction::AxPress(sel) = &mut r.action {
        if sel.title.is_some() {
            sel.title = Some(MENU_ITEM_MARK.to_owned());
        }
    }
    if let Some(e) = r.error.as_mut() {
        for t in &titles {
            *e = e.replace(t.as_str(), MENU_ITEM_MARK);
        }
    }
}

/// Slot values with every hidden name replaced by what was heard.
fn redact_slots(slots: &SlotValues, hidden: &[(String, String)]) -> Option<SlotValues> {
    let mut v = serde_json::to_value(slots).ok()?;
    walk(&mut v, hidden);
    serde_json::from_value(v).ok()
}

fn walk(v: &mut serde_json::Value, hidden: &[(String, String)]) {
    match v {
        serde_json::Value::String(s) => *s = crate::vocab::redact_all(s, hidden),
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| walk(x, hidden)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| walk(x, hidden)),
        _ => {}
    }
}

/// Redaction at the typed level, before any rendering: the step the record
/// is of is found in the routine (the route whose step at that index
/// renders to the recorded action), then its action and the check's
/// predicate (the step's `expect` or the routine's goal) are rendered again
/// from redacted slot values. URL encoding and predicate escaping then
/// apply to values that hold no hidden name.
fn rerender(
    r: &mut ActionRecord,
    routine: &Routine,
    slots: &SlotValues,
    hidden: &[(String, String)],
) {
    if r.routine.as_ref() != Some(&routine.id) {
        return;
    }
    let Some(redacted) = redact_slots(slots, hidden) else {
        return;
    };
    for route in &routine.routes {
        let steps = route.steps();
        let Some(step) = steps.get(r.step_index) else {
            continue;
        };
        if step.action.render(slots).ok().as_ref() != Some(&r.action) {
            continue;
        }
        if let Ok(a) = step.action.render(&redacted) {
            r.action = a;
        }
        if let Some(check) = r.check.as_mut() {
            for template in step.expect.iter().chain(routine.goal.iter()) {
                let Ok(p) = template.parse::<Predicate>() else {
                    continue;
                };
                if let (Ok(o), Ok(n)) = (p.render(slots), p.render(&redacted)) {
                    let (o, n) = (o.to_string(), n.to_string());
                    if check.predicate.contains(&o) {
                        check.predicate = check.predicate.replace(&o, &n);
                    }
                }
            }
        }
        return;
    }
}

/// The record with every hidden name replaced in every string it holds.
/// Goes through its JSON form so no field (a text slot of the action, the
/// check predicate, a gate reason, an error) is missed. Should the record
/// not round-trip, the strings that are known to carry text are redacted
/// and the action is dropped to a redacted copy.
fn redact_record(r: &ActionRecord, hidden: &[(String, String)]) -> ActionRecord {
    let back = serde_json::to_value(r).ok().and_then(|mut v| {
        walk(&mut v, hidden);
        serde_json::from_value::<ActionRecord>(v).ok()
    });
    back.unwrap_or_else(|| {
        let mut c = r.clone();
        c.request = crate::vocab::redact_all(&c.request, hidden);
        c.action = c.action.redacted();
        c.check = None;
        c.error = c.error.map(|e| crate::vocab::redact_all(&e, hidden));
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
    /// Typed (command field, `reflex run`, the repl) or spoken.
    pub source: reflex_types::RequestSource,
    /// The session ran it in dry run.
    pub dry_run: bool,
    /// The session's own outcome kind (see [`crate::outcome`]), when it has
    /// one: why it failed, or `goal_already_true`.
    pub outcome: Option<&'static str>,
}

/// The outcome kind of a merged record: the first non-success kind among
/// the runs; else, when the session decided the request failed, its own
/// kind; else dry run, goal already true or done. Always one of
/// [`crate::outcome::ALL`] or a kind the executor wrote.
fn merged_outcome(facts: &RequestFacts, runs: &[RequestRecord], ok: bool) -> String {
    use crate::outcome as k;
    if let Some(bad) = runs
        .iter()
        .filter_map(|r| r.outcome.as_deref())
        .find(|o| !k::is_success(o))
    {
        return bad.to_owned();
    }
    if facts.failed || (!ok && !facts.dry_run) {
        return match facts.outcome {
            Some(o) if !k::is_success(o) => o,
            _ if runs.is_empty() => k::NO_MATCH,
            _ => k::ENGINE_ERROR,
        }
        .to_owned();
    }
    if facts.dry_run || runs.iter().any(|r| r.dry_run) {
        return k::DRY_RUN.to_owned();
    }
    let already = facts.outcome == Some(k::GOAL_ALREADY_TRUE)
        || (!runs.is_empty()
            && runs
                .iter()
                .all(|r| r.outcome.as_deref() == Some(k::GOAL_ALREADY_TRUE)));
    (if already {
        k::GOAL_ALREADY_TRUE
    } else {
        k::DONE
    })
    .to_owned()
}

/// Merges the records of the runs of one request into one.
///
/// - No run: a record with nothing done, `ok = false` unless the request
///   was answered with a reply (not failed).
/// - One run: that record, under the request's id and text.
/// - Several: the earliest request end and first action, the steps and
///   confirmations summed, routine, app, route and tier of the last run,
///   `ok` only when every run was ok, and the done time of the last run
///   only then.
pub fn merge(facts: &RequestFacts, runs: &[RequestRecord]) -> RequestRecord {
    let Some(last) = runs.last() else {
        // Nothing ran: a failure, unless the request was answered (a
        // reply), which is a success with nothing done.
        let ok = !facts.failed;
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
            ok,
            source: Some(facts.source),
            dry_run: facts.dry_run,
            outcome: Some(merged_outcome(facts, runs, ok)),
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
        source: Some(facts.source),
        dry_run: facts.dry_run || runs.iter().any(|r| r.dry_run),
        outcome: Some(merged_outcome(facts, runs, ok)),
    }
}

/// A recorder that passes records on without request text (config
/// `log_text: false`): the request of every request and action record is
/// empty, an action's typed text is redacted, a correction record (raw and
/// corrected transcripts) is not passed on, and a sound record keeps its
/// vectors but not its entity names. Routine, outcome and timings are kept.
pub struct TextFree(pub Arc<dyn Recorder>);

impl Recorder for TextFree {
    fn record(&self, record: &ActionRecord) {
        let mut r = record.clone();
        r.request = String::new();
        r.action = without_text(&r.action);
        // A check can hold a slot value ("window.title == …"): only its
        // kind and result are kept.
        if let Some(c) = r.check.as_mut() {
            c.predicate = TEXT_MARK.to_owned();
        }
        r.error = r.error.map(|_| TEXT_MARK.to_owned());
        self.0.record(&r);
    }

    fn record_request(&self, record: &RequestRecord) {
        let mut r = record.clone();
        r.request = String::new();
        self.0.record_request(&r);
    }

    fn record_sound(&self, record: &reflex_types::SoundRecord) {
        let mut r = record.clone();
        for e in &mut r.entities {
            e.entity = String::new();
        }
        self.0.record_sound(&r);
    }

    fn record_correction(&self, _record: &reflex_types::CorrectionRecord) {}

    /// Slot names and types only, no value.
    fn record_resolution(&self, record: &reflex_types::ResolutionRecord) {
        self.0.record_resolution(&record.without_values());
    }
}

/// What replaces a text in a record written without text.
const TEXT_MARK: &str = "<redacted>";

/// An action with every text that may come from the request replaced: a
/// key chord, an app id, a scroll and an element's role or identifier are
/// kept; typed text, URLs, titles and labels are not.
fn without_text(action: &reflex_types::StepAction) -> reflex_types::StepAction {
    use reflex_types::StepAction as A;
    if matches!(
        action,
        A::Press(_) | A::Launch(_) | A::Quit(_) | A::Scroll { .. }
    ) {
        return action.clone();
    }
    fn walk(v: &mut serde_json::Value, key: Option<&str>) {
        match v {
            serde_json::Value::String(s) if !matches!(key, Some("role" | "identifier")) => {
                *s = TEXT_MARK.to_owned();
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| walk(x, key)),
            serde_json::Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    walk(x, Some(k.as_str()));
                }
            }
            _ => {}
        }
    }
    serde_json::to_value(action)
        .ok()
        .and_then(|mut v| {
            walk(&mut v, None);
            serde_json::from_value(v).ok()
        })
        .unwrap_or_else(|| action.redacted())
}

/// The request log as the app writes it. With request hashing on, the log
/// hashes request text but an action record still holds text that is not
/// the request (URLs with their query, titles, chosen values, check
/// predicates, errors): action records then go through [`TextFree`]'s
/// action path, which keeps the routine, the gate's decision and every
/// clock. Requests, sounds and corrections go to the log as is (it hashes
/// them).
pub fn for_request_log(log: Arc<dyn Recorder>, hashed: bool) -> Arc<dyn Recorder> {
    if hashed {
        Arc::new(HashedLog(TextFree(log)))
    } else {
        log
    }
}

/// See [`for_request_log`].
struct HashedLog(TextFree);

impl Recorder for HashedLog {
    fn record(&self, record: &ActionRecord) {
        self.0.record(record);
    }

    fn record_request(&self, record: &RequestRecord) {
        self.0 .0.record_request(record);
    }

    fn record_sound(&self, record: &reflex_types::SoundRecord) {
        self.0 .0.record_sound(record);
    }

    fn record_correction(&self, record: &reflex_types::CorrectionRecord) {
        self.0 .0.record_correction(record);
    }

    /// Slot values are text that is not the request: dropped, as for an
    /// action record.
    fn record_resolution(&self, record: &reflex_types::ResolutionRecord) {
        self.0.record_resolution(record);
    }
}

/// The recorder for the logs: as is, or [`TextFree`] when `log_text` is
/// false.
pub fn for_logs(inner: Arc<dyn Recorder>, log_text: bool) -> Arc<dyn Recorder> {
    if log_text {
        inner
    } else {
        Arc::new(TextFree(inner))
    }
}

/// The recorder for the logs whose `log_text` can change while the session
/// runs (the Settings window): each record goes as is while the flag is
/// true, through [`TextFree`] while it is false. The flag is read per
/// record, so a change applies from the next record on.
pub struct LogTextSwitch {
    plain: Arc<dyn Recorder>,
    free: TextFree,
    log_text: Arc<std::sync::atomic::AtomicBool>,
}

impl LogTextSwitch {
    /// Wraps `inner`; `log_text` is shared with whoever changes it.
    pub fn new(inner: Arc<dyn Recorder>, log_text: Arc<std::sync::atomic::AtomicBool>) -> Self {
        LogTextSwitch {
            free: TextFree(inner.clone()),
            plain: inner,
            log_text,
        }
    }

    fn on(&self) -> bool {
        self.log_text.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Recorder for LogTextSwitch {
    fn record(&self, record: &ActionRecord) {
        match self.on() {
            true => self.plain.record(record),
            false => self.free.record(record),
        }
    }

    fn record_request(&self, record: &RequestRecord) {
        match self.on() {
            true => self.plain.record_request(record),
            false => self.free.record_request(record),
        }
    }

    fn record_sound(&self, record: &reflex_types::SoundRecord) {
        match self.on() {
            true => self.plain.record_sound(record),
            false => self.free.record_sound(record),
        }
    }

    fn record_correction(&self, record: &reflex_types::CorrectionRecord) {
        match self.on() {
            true => self.plain.record_correction(record),
            false => self.free.record_correction(record),
        }
    }

    fn record_resolution(&self, record: &reflex_types::ResolutionRecord) {
        match self.on() {
            true => self.plain.record_resolution(record),
            false => self.free.record_resolution(record),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps resolution records.
    #[derive(Default)]
    struct Resolutions(Mutex<Vec<reflex_types::ResolutionRecord>>);

    impl Recorder for Resolutions {
        fn record(&self, _: &ActionRecord) {}
        fn record_resolution(&self, r: &reflex_types::ResolutionRecord) {
            self.0.lock().unwrap().push(r.clone());
        }
    }

    fn resolution() -> reflex_types::ResolutionRecord {
        reflex_types::ResolutionRecord {
            request_id: "r-1".into(),
            intents: vec![reflex_types::IntentRecord {
                routine: Some(reflex_types::RoutineId("fixture.open_conversation".into())),
                slots: vec![reflex_types::SlotRecord {
                    name: "person".into(),
                    ty: Some(reflex_types::SlotType::Contact),
                    value: Some("Maria Garcia".into()),
                }],
                ..Default::default()
            }],
            retries: 2,
        }
    }

    #[test]
    fn every_wrapper_passes_resolutions_on_without_values_when_text_is_off() {
        let r = resolution();
        let seen = |rec: &dyn Recorder, inner: &Resolutions| {
            rec.record_resolution(&r);
            inner.0.lock().unwrap().pop().expect("passed on")
        };
        let inner = Arc::new(Resolutions::default());
        assert_eq!(seen(&*for_request_log(inner.clone(), false), &inner), r);
        assert_eq!(
            seen(&*for_request_log(inner.clone(), true), &inner),
            r.without_values(),
            "hashed: no value"
        );
        assert_eq!(seen(&TextFree(inner.clone()), &inner), r.without_values());
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let switch = LogTextSwitch::new(inner.clone(), flag.clone());
        assert_eq!(seen(&switch, &inner), r);
        flag.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(seen(&switch, &inner), r.without_values());
        let capture = Capture::new(inner.clone());
        assert_eq!(seen(&capture, &inner), r);
        assert_eq!(r.without_values().retries, 2, "retries kept");
    }

    /// An action record as the executor writes it for "open the fixture
    /// conversation with Maria Garcia": the name is in the check predicate.
    const OPEN: &str = r#"{"request_id":"r-1","ts_unix_ms":1,"request":"open the fixture conversation with Maria Garcia","tier":"reflex","routine":"fixture.open_conversation","step_index":0,"action":{"ax_set":{"target":{"identifier":"search"},"value":"Maria Garcia"}},"rung":"link","mode":"drive","clocks":{"connection_us":null,"observation_us":null,"transport_us":null,"inference_us":null,"dispatch_us":143,"app_response_us":0,"feedback_us":11},"check":{"predicate":"window.title == \"Fixture - Maria Garcia\"","kind":"predicate","passed":true},"gate":{"verdict":"allow","reasons":[],"countdown_ms":0},"confirmation":null,"retries":0,"usage":{"calls":0,"tokens_in":0,"tokens_out":0,"cost_usd":null},"local_model_calls":0,"skipped":false,"ok":true,"error":null}"#;

    /// A routine whose link carries the name in its URL and whose check
    /// quotes it.
    fn routine() -> Routine {
        let route = reflex_types::Route::Link {
            open: "reflextest://search?q={who}".into(),
            expect: Some(r#"window.title == "Search - {who}""#.into()),
            then: Vec::new(),
        };
        serde_json::from_value(serde_json::json!({
            "id": "test.find",
            "triggers": ["find {who} in test"],
            "reversible": true,
            "routes": [route],
        }))
        .unwrap()
    }

    fn strings(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }

    #[test]
    fn a_hidden_name_leaves_no_field_in_any_rendered_form() {
        let name = r#"Zed "Z" Corp"#;
        let heard = "said corp";
        let routine = routine();
        let mut slots = SlotValues::new();
        slots.insert("who".into(), reflex_types::SlotValue::Text(name.into()));
        // What the executor writes: rendered from the real values.
        let step = &routine.routes[0].steps()[0];
        let mut record: ActionRecord = serde_json::from_str(OPEN).unwrap();
        record.routine = Some(routine.id.clone());
        record.step_index = 0;
        record.action = step.action.render(&slots).unwrap();
        let predicate: Predicate = step.expect.as_ref().unwrap().parse().unwrap();
        record.check.as_mut().unwrap().predicate = predicate.render(&slots).unwrap().to_string();
        let forms = [
            name.to_owned(),
            crate::vocab::percent_encode(name),
            crate::vocab::percent_encode(name).replace("%20", "+"),
            r#"Zed \"Z\" Corp"#.to_owned(),
        ];
        let rendered = serde_json::to_value(&record).unwrap();
        let mut all = Vec::new();
        strings(&rendered, &mut all);
        assert!(
            forms
                .iter()
                .any(|f| all.iter().any(|s| s.contains(f.as_str()))),
            "the test record holds the name: {all:?}"
        );
        let hidden = vec![(name.to_owned(), heard.to_owned())];
        // With the routine known (typed level), and without (string net).
        for with_rendering in [true, false] {
            let inner = Arc::new(reflex_act::MemoryRecorder::new());
            let capture = Capture::new(inner.clone());
            capture.set_hidden(hidden.clone());
            if with_rendering {
                capture.set_rendering(Some((routine.clone(), slots.clone())));
            }
            capture.record(&record);
            let out = serde_json::to_value(&inner.records()[0]).unwrap();
            let mut all = Vec::new();
            strings(&out, &mut all);
            for f in &forms {
                assert!(
                    !all.iter().any(|s| s.contains(f.as_str())),
                    "{f:?} in {all:?} (typed level: {with_rendering})"
                );
                assert!(
                    !all.iter().any(|s| s.to_lowercase().contains("zed")),
                    "{all:?} (typed level: {with_rendering})"
                );
            }
            if with_rendering {
                let r = &inner.records()[0];
                assert_eq!(
                    r.action,
                    step.action
                        .render(&{
                            let mut s = SlotValues::new();
                            s.insert("who".into(), reflex_types::SlotValue::Text(heard.into()));
                            s
                        })
                        .unwrap()
                );
            }
        }
    }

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
            source: None,
            dry_run: false,
            outcome: None,
        }
    }

    fn facts(failed: bool) -> RequestFacts {
        RequestFacts {
            id: "req".into(),
            text: "two things".into(),
            tier: Tier::Reflex,
            end_unix_ms: 100,
            failed,
            source: reflex_types::RequestSource::Typed,
            dry_run: false,
            outcome: None,
        }
    }

    fn with_outcome(mut r: RequestRecord, o: &str) -> RequestRecord {
        r.outcome = Some(o.into());
        r
    }

    #[test]
    fn the_merged_outcome_keeps_the_first_non_success_kind() {
        use crate::outcome as k;
        let ok = run(100, Some(120), Some(150), true);
        let bad = |o| with_outcome(run(100, None, None, false), o);
        // The executor's own kinds win, first non-success first.
        let r = merge(
            &facts(false),
            &[
                with_outcome(ok.clone(), k::DONE),
                bad(k::CHECK_FAILED),
                bad(k::STOPPED),
            ],
        );
        assert_eq!(r.outcome.as_deref(), Some(k::CHECK_FAILED));
        // The session's kind when the runs say nothing.
        let mut f = facts(true);
        f.outcome = Some(k::CORRECTION_NOT_CONFIRMED);
        assert_eq!(
            merge(&f, &[]).outcome.as_deref(),
            Some(k::CORRECTION_NOT_CONFIRMED)
        );
        // A plain success.
        let r = merge(&facts(false), std::slice::from_ref(&ok));
        assert_eq!((r.ok, r.outcome.as_deref()), (true, Some(k::DONE)));
        // Goal already true, from the session or every run.
        let mut f = facts(false);
        f.outcome = Some(k::GOAL_ALREADY_TRUE);
        assert_eq!(
            merge(&f, std::slice::from_ref(&ok)).outcome.as_deref(),
            Some(k::GOAL_ALREADY_TRUE)
        );
        // Dry run.
        let mut f = facts(false);
        f.dry_run = true;
        let r = merge(&f, &[run(100, None, None, false)]);
        assert_eq!((r.dry_run, r.outcome.as_deref()), (true, Some(k::DRY_RUN)));
        assert_eq!(r.source, Some(reflex_types::RequestSource::Typed));
    }

    #[test]
    fn no_match_when_nothing_ran_and_the_session_says_nothing() {
        let r = merge(&facts(true), &[]);
        assert_eq!(r.outcome.as_deref(), Some(crate::outcome::NO_MATCH));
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
        let r = merge(&facts(true), &[]);
        assert!(!r.ok);
        assert_eq!(r.routine, None);
        assert_eq!(r.request_end_unix_ms, 100);
        // Answered with a reply: nothing ran, and that is a success.
        assert!(merge(&facts(false), &[]).ok);
    }
}
