//! One request in several parts ("open notes and then switch to
//! obsidian"): the matcher cuts it at "and then", "then", ", then" or "and"
//! only when every part matches a routine at tier 1 strictly (no model);
//! the session runs the parts in order, each through the gate, and stops at
//! the first part that does not complete. The headless fixture world: no
//! real app.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, UiEvent};
use reflex_store::InstalledApp;
use reflex_types::{ActError, AppId, Confirmer, ExecMode, GateDecision, InputSink, StepAction};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Says no to every prompt and keeps what it was asked.
#[derive(Default)]
struct No(Mutex<Vec<String>>);

impl Confirmer for No {
    fn confirm(&self, d: &str, _: &GateDecision) -> bool {
        self.0.lock().unwrap().push(d.into());
        false
    }
}

/// The fixture sink, failing every action.
struct Broken;

impl InputSink for Broken {
    fn perform(&self, _: Option<&AppId>, _: &StepAction, _: bool) -> Result<(), ActError> {
        Err(ActError::Platform("broken on purpose".into()))
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    asked: Arc<No>,
    recorder: Arc<MemoryRecorder>,
    world: Arc<FixtureWorld>,
}

fn harness(mode: ExecMode, tweak: impl FnOnce(&mut reflex_app::Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let asked = Arc::new(No::default());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(world.clone(), mode, asked.clone(), recorder.clone()).unwrap();
    let app = |n: &str, b: &str| InstalledApp {
        name: n.into(),
        bundle_id: b.into(),
        path: PathBuf::from(format!("{n}.app")),
    };
    parts.loader = Arc::new(FixtureLoader::new().unwrap().with_installed(vec![
        app("Notes", "com.apple.Notes"),
        app("Obsidian", "md.obsidian"),
        app("Calendar", "com.apple.iCal"),
    ]));
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        events,
        asked,
        recorder,
        world,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.events.lock().unwrap().clear();
        self.session.handle(Input::Typed(text.into()));
    }
    fn lines(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Intended(s) => Some(format!("intended: {s}")),
                UiEvent::Step(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn every_part_runs_in_order_however_the_parts_are_joined() {
    for text in [
        "open notes and then switch to obsidian",
        "open notes then switch to obsidian",
        "open notes, then switch to obsidian",
        "open notes and switch to obsidian",
    ] {
        let mut h = harness(ExecMode::DryRun, |_| {});
        h.typed(text);
        assert_eq!(
            h.lines(),
            vec![
                "intended: Open Notes",
                "would launch com.apple.Notes",
                "intended: Open Obsidian",
                "would launch md.obsidian",
            ],
            "{text}"
        );
        assert!(h.asked.0.lock().unwrap().is_empty(), "{text}");
    }
}

#[test]
fn the_parts_after_one_that_failed_do_not_run() {
    let mut h = harness(ExecMode::Drive, |p| p.sink = Arc::new(Broken));
    h.typed("mute fixture and then unmute fixture");
    let lines = h.lines();
    assert!(
        lines.contains(&"skipped part 2 of 2: an earlier part did not complete".to_string()),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("Unmute")),
        "the second part's intended line is not shown: {lines:?}"
    );
    assert_eq!(h.recorder.requests().len(), 1);
}

#[test]
fn a_risky_part_asks_as_usual_and_a_no_stops_the_rest() {
    let mut h = harness(ExecMode::Drive, |_| {});
    h.typed("send hello to maria garcia in fixture and then mute fixture");
    assert_eq!(h.asked.0.lock().unwrap().len(), 1, "{:?}", h.lines());
    assert!(h.world.sent_messages().is_empty());
    assert!(
        h.lines()
            .iter()
            .any(|l| l.starts_with("skipped part 2 of 2")),
        "{:?}",
        h.lines()
    );
}
