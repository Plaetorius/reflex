//! A locate or drawing phrasing that is also a command goes to the command:
//! "show me the sidebar" is a view command, a "mark …" or "show me …" that
//! a routine (active or shadow) has as a trigger runs that routine's path,
//! and a soft "show me X" that finds nothing goes on as a request instead
//! of ending in "I can't find". Explicit drawing and "where" requests are
//! still locate requests. The headless fixture world: no real app.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::session::{Loaded, StoreLoader};
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, UiEvent};
use reflex_types::{Confirmer, ExecMode, GateDecision, Routine};
use std::sync::{Arc, Mutex};

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

/// Routines whose triggers look like drawing or locate requests.
const ROUTINES: &[&str] = &[
    r#"id: zz.mark_done
verb: show
triggers: ["mark the fixture task done"]
reversible: true
source: app_map
status: active
valid_for: { app: fixture }
routes:
  - via: ui
    steps:
      - { press: "cmd+d" }
"#,
    r#"id: zz.show_status
verb: show
triggers: ["show me the fixture status button"]
reversible: true
source: app_map
status: shadow
valid_for: { app: fixture }
routes:
  - via: ui
    steps:
      - { press: "cmd+s" }
"#,
];

struct Loader(FixtureLoader);

impl StoreLoader for Loader {
    fn store(&self) -> Option<Arc<dyn reflex_types::Store>> {
        self.0.store()
    }
    fn load(&self) -> Result<Loaded, String> {
        let loaded = self.0.load()?;
        for y in ROUTINES {
            let r: Routine = serde_yaml_ng::from_str(y).map_err(|e| e.to_string())?;
            loaded.store.put_routine(&r).map_err(|e| e.to_string())?;
        }
        Ok(loaded)
    }
}

struct H {
    session: Session,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness() -> H {
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        Arc::new(FixtureWorld::new()),
        ExecMode::DryRun,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.loader = Arc::new(Loader(FixtureLoader::new().unwrap()));
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        recorder,
        events,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.events.lock().unwrap().clear();
        self.session.handle(Input::Typed(text.into()));
    }
    fn all(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    /// True when the request went down the locate path.
    fn located(&self) -> bool {
        let said = self.all().iter().any(|e| match e {
            UiEvent::Reply { text, .. } => {
                text.starts_with("I can't find") || text.contains("is not open")
            }
            UiEvent::Circle { .. } | UiEvent::Shape { .. } => true,
            _ => false,
        });
        let recorded = self
            .recorder
            .requests()
            .last()
            .and_then(|r| r.routine.as_ref().map(|r| r.as_str() == "locate"))
            .unwrap_or(false);
        said || recorded
    }
}

#[test]
fn view_commands_never_go_to_locate() {
    for text in [
        "show me the sidebar",
        "show me the folders",
        "show me the toolbar",
        "show me the week view",
        "show me the tab bar",
        "show me the status bar",
        "show me the preview",
        "show me the folders in the fixture",
        "please show me the sidebar",
        "show the folders in apple notes",
        "show the sidebar",
    ] {
        let mut h = harness();
        h.typed(text);
        assert!(!h.located(), "{text}: {:?}", h.all());
    }
}

#[test]
fn a_phrasing_a_routine_has_is_that_command_active_or_shadow() {
    for (text, routine) in [
        ("mark the fixture task done", "zz.mark_done"),
        ("show me the fixture status button", "zz.show_status"),
    ] {
        let mut h = harness();
        h.typed(text);
        assert!(!h.located(), "{text}: {:?}", h.all());
        let r = h.recorder.requests();
        let last = r.last().expect("a record");
        assert_ne!(
            last.routine.as_ref().map(|r| r.as_str()),
            Some("locate"),
            "{text}: {routine}"
        );
    }
}

#[test]
fn explicit_drawing_and_where_requests_still_locate() {
    for text in [
        "where is the fixture status button",
        "show me where the sidebar is",
        "circle the sidebar",
        "highlight the toolbar",
        "draw around the week view",
        "point at the folders",
    ] {
        let mut h = harness();
        h.typed(text);
        assert!(h.located(), "{text}: {:?}", h.all());
    }
}

#[test]
fn a_soft_show_me_that_finds_nothing_goes_on_as_a_request() {
    let mut h = harness();
    h.typed("show me the zebra button");
    assert!(
        !h.all()
            .iter()
            .any(|e| matches!(e, UiEvent::Reply { text, .. } if text.starts_with("I can't find"))),
        "{:?}",
        h.all()
    );
    let r = h.recorder.requests();
    assert_ne!(
        r.last()
            .and_then(|r| r.routine.as_ref())
            .map(|r| r.as_str()),
        Some("locate"),
        "{:?}",
        h.all()
    );
    // The same element said with "where" is answered by locate.
    h.typed("where is the zebra button");
    assert!(h.located(), "{:?}", h.all());
}
