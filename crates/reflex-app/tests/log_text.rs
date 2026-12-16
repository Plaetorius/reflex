//! `log_text: false`: the logs keep routine, outcome and timings, never the
//! request text. Against the headless fixture world; nothing real is
//! touched.

use fixture_app::FixtureWorld;
use reflex_app::config::Config;
use reflex_app::record::for_logs;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_types::{
    ActionRecord, Confirmer, CorrectionRecord, ExecMode, GateDecision, Recorder, RequestRecord,
    SoundRecord, StepAction,
};
use std::sync::{Arc, Mutex};

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _d: &str, _g: &GateDecision) -> bool {
        true
    }
}

/// Keeps every kind of record, as the log would.
#[derive(Default)]
struct Log {
    actions: Mutex<Vec<ActionRecord>>,
    requests: Mutex<Vec<RequestRecord>>,
    corrections: Mutex<Vec<CorrectionRecord>>,
    sounds: Mutex<Vec<SoundRecord>>,
}

impl Recorder for Log {
    fn record(&self, r: &ActionRecord) {
        self.actions.lock().unwrap().push(r.clone());
    }
    fn record_request(&self, r: &RequestRecord) {
        self.requests.lock().unwrap().push(r.clone());
    }
    fn record_sound(&self, r: &SoundRecord) {
        self.sounds.lock().unwrap().push(r.clone());
    }
    fn record_correction(&self, r: &CorrectionRecord) {
        self.corrections.lock().unwrap().push(r.clone());
    }
}

const OPEN: &str = "open the fixture conversation with maria garcia";

fn run(log_text: bool, line: &str) -> (Arc<Log>, Arc<FixtureWorld>) {
    let world = Arc::new(FixtureWorld::new());
    let log = Arc::new(Log::default());
    let parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(Yes),
        for_logs(log.clone(), log_text),
    )
    .unwrap();
    let mut session = Session::new(parts, Arc::new(|_: UiEvent| {})).unwrap();
    session.handle(Input::Typed(line.into()));
    (log, world)
}

#[test]
fn the_default_keeps_the_text() {
    assert!(Config::default().log_text);
    let (log, _) = run(true, OPEN);
    assert_eq!(log.requests.lock().unwrap()[0].request, OPEN);
}

#[test]
fn without_text_the_records_keep_routine_outcome_and_timings_only() {
    let (log, world) = run(false, OPEN);
    let requests = log.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let r = &requests[0];
    assert_eq!(r.request, "");
    assert!(r.ok, "{r:?}");
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some("fixture.open_conversation")
    );
    assert!(r.done_unix_ms.is_some() && r.steps_run > 0);
    let actions = log.actions.lock().unwrap().clone();
    assert!(!actions.is_empty());
    for a in &actions {
        assert_eq!(a.request, "");
        let json = serde_json::to_string(a).unwrap();
        assert!(!json.to_lowercase().contains("maria"), "{json}");
    }
    // The request still ran: the conversation is open.
    assert_eq!(
        world.model().open_conversation().map(|c| c.name.to_owned()),
        Some("Maria Garcia".to_owned())
    );
}

#[test]
fn without_text_typed_text_and_corrections_are_not_written() {
    let (log, _) = run(false, "send hello there to maria garcia in fixture");
    for a in log.actions.lock().unwrap().iter() {
        if let StepAction::Type(t) = &a.action {
            assert!(!t.contains("hello"), "{t}");
        }
    }
    // A correction record (raw and corrected transcripts) never reaches
    // the log.
    let log = Arc::new(Log::default());
    for_logs(log.clone(), false).record_correction(&CorrectionRecord {
        request_id: "1".into(),
        raw: "marie".into(),
        corrected: "Maria".into(),
        corrections: Vec::new(),
        undone: false,
    });
    assert!(log.corrections.lock().unwrap().is_empty());
}

#[test]
fn the_switch_is_read_from_the_config_file() {
    assert!(!Config::parse("log_text: false").unwrap().log_text);
    assert!(Config::parse("log_text: true").unwrap().log_text);
    assert!(
        Config::parse(reflex_app::config::DEFAULT_FILE)
            .unwrap()
            .log_text
    );
}

/// Runs `lines` against the fixture world into a real log in a temporary
/// folder, opened as the app opens it. Returns the folder and every file's
/// contents.
fn run_into_real_log(log_text: bool, lines: &[&str]) -> (tempfile::TempDir, Vec<(String, String)>) {
    let dir = tempfile::tempdir().unwrap();
    let options = reflex_app::cli::log_options();
    assert!(options.record_actions, "the app records actions");
    let log =
        Arc::new(reflex_log::RequestLog::open(dir.path().join("requests.jsonl"), options).unwrap());
    let world = Arc::new(FixtureWorld::new());
    let parts = fixture_parts(
        world,
        ExecMode::Drive,
        Arc::new(Yes),
        for_logs(log.clone(), log_text),
    )
    .unwrap();
    let mut session = Session::new(parts, Arc::new(|_: UiEvent| {})).unwrap();
    for line in lines {
        session.handle(Input::Typed((*line).into()));
    }
    assert_eq!(log.errors(), 0);
    let mut files = Vec::new();
    for e in std::fs::read_dir(dir.path()).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_file() {
            let name = e.file_name().to_string_lossy().into_owned();
            let body = std::fs::read_to_string(e.path()).unwrap_or_default();
            files.push((name, body));
        }
    }
    (dir, files)
}

const SEND: &str = "send hello there to maria garcia in fixture";

#[test]
fn action_records_carry_the_clocks_and_never_the_typed_text() {
    let (_dir, files) = run_into_real_log(true, &[OPEN, SEND]);
    let actions = files
        .iter()
        .find(|(n, _)| n == "actions.jsonl")
        .map(|(_, b)| b.clone())
        .expect("actions.jsonl is written");
    let lines: Vec<serde_json::Value> = actions
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 2, "{actions}");
    for l in &lines {
        assert!(l.get("clocks").is_some(), "the seven clocks: {l}");
        // The text sent into the message box is never written outside the
        // request text itself, which `log_text: true` keeps.
        let mut rest = l.clone();
        rest.as_object_mut().unwrap().remove("request");
        assert!(!rest.to_string().contains("hello there"), "{l}");
    }
    assert!(actions.contains("<redacted>"), "{actions}");
}

#[test]
fn without_text_no_request_or_typed_text_reaches_any_log_file() {
    let (dir, files) = run_into_real_log(false, &[OPEN, SEND]);
    assert!(files.iter().any(|(n, _)| n == "actions.jsonl"), "{files:?}");
    assert!(
        files.iter().any(|(n, _)| n == "requests.jsonl"),
        "{files:?}"
    );
    for (name, body) in &files {
        let low = body.to_lowercase();
        for secret in [
            "maria",
            "garcia",
            "hello there",
            "send hello",
            "conversation with",
        ] {
            assert!(!low.contains(secret), "{name} holds {secret:?}: {body}");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (name, _) in &files {
            let mode = std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }
}
