//! One resolution record per request (`Recorder::record_resolution`): what
//! the request resolved into, with slot values only where the log may hold
//! text, and the sum of its steps' retries. Against the headless fixture
//! world; the step-planned case on the scripted provider (no network).

use fixture_app::FixtureWorld;
use reflex_act::ManualKillSwitch;
use reflex_app::fallback::{stats_of, step_loop_planner};
use reflex_app::record::LogTextSwitch;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{
    ActionRecord, Confirmer, ExecMode, GateDecision, Recorder, RequestRecord, ResolutionRecord,
    SlotType,
};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Keeps request and resolution records.
#[derive(Default)]
struct Log {
    requests: Mutex<Vec<RequestRecord>>,
    resolutions: Mutex<Vec<ResolutionRecord>>,
}

impl Recorder for Log {
    fn record(&self, _: &ActionRecord) {}
    fn record_request(&self, r: &RequestRecord) {
        self.requests.lock().unwrap().push(r.clone());
    }
    fn record_resolution(&self, r: &ResolutionRecord) {
        self.resolutions.lock().unwrap().push(r.clone());
    }
}

struct Yes;
impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

/// A session whose log keeps text while `log_text` is set.
fn session(log_text: bool, provider: Option<&ScriptedProvider>) -> (Session, Arc<Log>) {
    let world = Arc::new(FixtureWorld::new());
    let log = Arc::new(Log::default());
    let switch = Arc::new(LogTextSwitch::new(
        log.clone(),
        Arc::new(AtomicBool::new(log_text)),
    ));
    let mut parts = fixture_parts(world, ExecMode::Drive, Arc::new(Yes), switch).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    if let Some(p) = provider {
        let planner = step_loop_planner(Arc::new(p.clone()), parts.loader.store());
        parts.plan_stats = Some(stats_of(&planner));
        parts.planner = Some(planner);
        parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    }
    let sink = Arc::new(|_: UiEvent| {});
    (Session::new(parts, sink).unwrap(), log)
}

const OPEN: &str = "open the fixture conversation with Maria Garcia";

#[test]
fn a_routine_request_records_its_intent_and_slots() {
    let (mut s, log) = session(true, None);
    s.handle(Input::Typed(OPEN.into()));
    let res = log.resolutions.lock().unwrap().clone();
    let req = log.requests.lock().unwrap().clone();
    assert_eq!(res.len(), 1, "one per request");
    assert_eq!(res[0].request_id, req[0].request_id);
    assert_eq!(res[0].retries, 0);
    let intent = &res[0].intents[0];
    assert_eq!(
        intent.routine.as_ref().map(|r| r.as_str()),
        Some("fixture.open_conversation")
    );
    let slot = &intent.slots[0];
    assert_eq!(slot.name, "person");
    assert_eq!(slot.ty, Some(SlotType::Contact));
    assert_eq!(slot.value.as_deref(), Some("Maria Garcia"));
}

#[test]
fn without_text_in_the_log_no_value_is_kept() {
    let (mut s, log) = session(false, None);
    s.handle(Input::Typed(OPEN.into()));
    let res = log.resolutions.lock().unwrap().clone();
    assert_eq!(res.len(), 1);
    let slot = &res[0].intents[0].slots[0];
    assert_eq!(slot.name, "person");
    assert_eq!(slot.ty, Some(SlotType::Contact), "names and types stay");
    assert_eq!(slot.value, None);
}

#[test]
fn a_request_that_matched_nothing_still_gets_one_record() {
    let (mut s, log) = session(true, None);
    s.handle(Input::Typed("rearrange the zebra sock drawer".into()));
    let res = log.resolutions.lock().unwrap().clone();
    assert_eq!(res.len(), 1);
    assert!(res[0].intents.is_empty());
}

#[test]
fn a_planned_request_records_slot_names_only() {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(concat!(
        r#"{"goal": "value(id=search) contains \"zebra\""}"#,
        "\n",
        r#"{"action": {"type": "{word}"}, "slots": {"word": "zebra"}, "expect": "value(id=search) contains {word}"}"#,
        "\n",
        r#"{"done": true}"#,
        "\n"
    )));
    let (mut s, log) = session(true, Some(&p));
    s.handle(Input::Typed("rearrange the zebra sock drawer".into()));
    let res = log.resolutions.lock().unwrap().clone();
    assert_eq!(res.len(), 1);
    let intent = &res[0].intents[0];
    assert_eq!(intent.routine, None, "tier 3");
    assert_eq!(intent.slots.len(), 1);
    assert_eq!(intent.slots[0].name, "word");
    assert_eq!(intent.slots[0].ty, None);
    assert_eq!(intent.slots[0].value, None, "a plan's value is never kept");
}
