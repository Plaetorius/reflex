//! A direct call refused for lack of Automation consent says so plainly on
//! the pill. Against the headless fixture world, whose sink knows no system
//! call, with a fake probe: nothing reaches the real System Events.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::automation::{AutomationState as A, FakeAutomation, SYSTEM_EVENTS};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_types::{Confirmer, ExecMode, GateDecision};
use std::sync::{Arc, Mutex};

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

fn last_failure(state: Option<A>) -> String {
    let mut parts = fixture_parts(
        Arc::new(FixtureWorld::new()),
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    let fake = Arc::new(FakeAutomation::new());
    if let Some(s) = state {
        fake.set(SYSTEM_EVENTS, s);
        parts.automation = Some(fake.clone());
    }
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    let mut s = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    s.handle(Input::Typed("toggle dark mode".into()));
    assert!(fake.requests().is_empty(), "a failure never prompts");
    let events = events.lock().unwrap();
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            UiEvent::Status(Status::Failed(f)) => Some(f.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{events:?}"))
}

#[test]
fn a_call_without_consent_names_the_app_and_the_way_to_grant_it() {
    let line = last_failure(Some(A::Denied));
    assert!(
        line.starts_with("Reflex needs permission to control System Events."),
        "{line}"
    );
    assert!(line.contains("Privacy & Security > Automation"), "{line}");
    let line = last_failure(Some(A::NotAsked));
    assert!(line.contains("setup"), "{line}");
}

#[test]
fn with_consent_the_failure_is_the_calls_own() {
    let line = last_failure(Some(A::Granted));
    assert!(!line.contains("needs permission"), "{line}");
    // No probe and a failure that is not the Automation refusal: as before.
    let line = last_failure(None);
    assert!(!line.contains("needs permission"), "{line}");
}

/// Refuses every call as the executor's Automation check does.
struct Refusing;

impl reflex_types::InputSink for Refusing {
    fn perform(
        &self,
        _app: Option<&reflex_types::AppId>,
        _action: &reflex_types::StepAction,
        _background: bool,
    ) -> Result<(), reflex_types::ActError> {
        Err(reflex_types::ActError::Unsupported(
            "Reflex has not been allowed to control com.apple.systemevents yet (Automation \
             permission); nothing was sent"
                .into(),
        ))
    }
}

#[test]
fn without_a_probe_the_executors_refusal_still_gets_the_plain_line() {
    let mut parts = fixture_parts(
        Arc::new(FixtureWorld::new()),
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    parts.sink = Arc::new(Refusing);
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    let mut s = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    s.handle(Input::Typed("toggle dark mode".into()));
    let events = events.lock().unwrap();
    let line = events
        .iter()
        .rev()
        .find_map(|e| match e {
            UiEvent::Status(Status::Failed(f)) => Some(f.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        line.starts_with("Reflex needs permission to control System Events."),
        "{line}"
    );
}
