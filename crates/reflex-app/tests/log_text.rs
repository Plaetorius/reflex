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
