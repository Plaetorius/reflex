//! Replay as a dry run (`replay {"id"}`, `src/replay.rs`): a stored
//! request's words run again as a dry run whatever the mode, never call a
//! model, never answer an open question, never "undo that"; a request
//! whose words were not kept gets a reply saying so. Against the headless
//! fixture world, with temporary logs and a fake planner; nothing real is
//! touched.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::replay::{stored_text, Stored};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_types::{ExecMode, RequestRecord, Tier};
use std::sync::{Arc, Mutex};

/// Records each request it is asked to plan; plans nothing.
#[derive(Default)]
struct Spy(Mutex<Vec<String>>);

impl reflex_types::Planner for Spy {
    fn backend(&self) -> reflex_types::PlanBackend {
        reflex_types::PlanBackend::Text
    }
    fn connect(
        &self,
        _: &reflex_types::CancelToken,
    ) -> Result<std::time::Duration, reflex_types::PlanError> {
        Ok(std::time::Duration::ZERO)
    }
    fn plan(
        &self,
        request: &reflex_types::PlanRequest,
        _: &dyn reflex_types::Observer,
        _: &reflex_types::CancelToken,
        _: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        self.0.lock().unwrap().push(request.request.clone());
        Err(reflex_types::PlanError::MissingInput("spy".into()))
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    spy: Arc<Spy>,
}

fn harness() -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let spy = Arc::new(Spy::default());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(reflex_act::AutoConfirmer::yes()),
        recorder.clone(),
    )
    .unwrap();
    parts.planner = Some(spy.clone());
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    let session = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
        spy,
    }
}

fn replay(h: &mut H, text: &str) {
    h.session
        .handle(Input::Replay("r-1".into(), Stored::Text(text.into())));
}

#[test]
fn a_replay_is_a_dry_run_in_real_mode_and_the_mode_stays_real() {
    let mut h = harness();
    replay(&mut h, "mute fixture");
    assert!(h.world.action_log().is_empty(), "nothing sent");
    assert!(!h.world.model().muted());
    let r = h.recorder.requests().last().cloned().unwrap();
    assert!(r.dry_run, "{r:?}");
    assert_eq!(r.outcome.as_deref(), Some("dry_run"));
    assert!(h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Status(Status::Done { dry_run: true, .. }))));
    // Real input again for the next request.
    assert_eq!(h.session.mode(), ExecMode::Drive);
    h.session.handle(Input::Typed("mute fixture".into()));
    assert!(h.world.model().muted());
}

#[test]
fn a_replay_calls_no_model() {
    let mut h = harness();
    replay(&mut h, "rearrange my fixture contacts by birthday");
    assert!(h.spy.0.lock().unwrap().is_empty(), "no planner");
    // The same words typed do reach the fallback.
    h.session.handle(Input::Typed(
        "rearrange my fixture contacts by birthday".into(),
    ));
    assert_eq!(h.spy.0.lock().unwrap().len(), 1);
}

#[test]
fn undo_that_is_never_replayed() {
    let mut h = harness();
    replay(&mut h, "undo that");
    assert!(h.world.action_log().is_empty());
}

#[test]
fn words_not_kept_get_a_reply_and_nothing_runs() {
    let mut h = harness();
    for stored in [Stored::NotKept, Stored::NotFound, Stored::NoLog] {
        let line = stored.line().unwrap();
        h.session.handle(Input::Replay("r-1".into(), stored));
        assert!(h
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, UiEvent::Reply { text, .. } if text == line)));
    }
    assert!(h.recorder.requests().is_empty());
    assert!(h.world.action_log().is_empty());
}

fn record(id: &str, text: &str) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: text.into(),
        tier: Tier::Reflex,
        routine: None,
        app: None,
        route: None,
        request_end_unix_ms: 1_700_000_000_000,
        first_action_unix_ms: None,
        done_unix_ms: None,
        steps_run: 0,
        steps_skipped: 0,
        confirmations: 0,
        ok: true,
        source: None,
        dry_run: false,
        outcome: Some("done".into()),
    }
}

#[test]
fn the_words_come_from_the_log_when_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("requests.jsonl");
    let store = reflex_log::Store::new(&path);
    store
        .append(&reflex_log::Record::from_run(&record("a", "mute fixture")))
        .unwrap();
    let mut hidden = reflex_log::Record::from_run(&record("b", ""));
    hidden.text = String::new();
    store.append(&hidden).unwrap();
    let mut hashed = reflex_log::Record::from_run(&record("c", "x"));
    hashed.text = "sha256:00".into();
    hashed.hashed = true;
    store.append(&hashed).unwrap();
    assert_eq!(
        stored_text(Some(&path), "a"),
        Stored::Text("mute fixture".into())
    );
    assert_eq!(stored_text(Some(&path), "b"), Stored::NotKept);
    assert_eq!(stored_text(Some(&path), "c"), Stored::NotKept);
    assert_eq!(stored_text(Some(&path), "z"), Stored::NotFound);
    assert_eq!(stored_text(None, "a"), Stored::NoLog);
}
