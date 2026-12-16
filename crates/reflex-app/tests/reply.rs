//! Questions answered without a model: a spoken `reply`, nothing matched,
//! planned or run, and the request is a success. Against the headless
//! fixture world with a scripted provider that is given nothing to say.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::fallback::{stats_of, step_loop_planner};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::ScriptedProvider;
use reflex_types::{Confirmer, ExecMode, GateDecision};
use std::sync::{Arc, Mutex};

struct Yes;
impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    provider: ScriptedProvider,
}

fn harness() -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    let provider = ScriptedProvider::new();
    let store = parts.loader.store().unwrap();
    let planner = step_loop_planner(Arc::new(provider.clone()), Some(store));
    parts.plan_stats = Some(stats_of(&planner));
    parts.planner = Some(planner);
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    parts.local_time = Some(Arc::new(|| Some((9, 5))));
    parts.spend = Some(Arc::new(|| Some((0.02, 1.5))));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let session =
        Session::new(parts, Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))).unwrap();
    H {
        session,
        world,
        recorder,
        events,
        provider,
    }
}

impl H {
    /// The reply to a typed question, checking nothing else happened.
    fn ask(&mut self, text: &str) -> String {
        self.events.lock().unwrap().clear();
        let sent = self.world.action_log().len();
        self.session.handle(Input::Typed(text.into()));
        assert_eq!(self.world.action_log().len(), sent, "nothing sent");
        assert!(self.provider.inputs().is_empty(), "no model");
        let r = self.recorder.requests().last().cloned().unwrap();
        assert!(r.ok && r.routine.is_none(), "{r:?}");
        let events = self.events.lock().unwrap().clone();
        assert!(
            matches!(
                events.last(),
                Some(UiEvent::Status(Status::Done { dry_run: false, .. }))
            ),
            "{events:?}"
        );
        events
            .iter()
            .find_map(|e| match e {
                UiEvent::Reply { text, speak, .. } => {
                    assert!(speak);
                    Some(text.clone())
                }
                _ => None,
            })
            .expect("a reply")
    }
}

#[test]
fn questions_are_answered_from_what_the_session_knows() {
    let mut h = harness();
    assert_eq!(h.ask("what time is it"), "It's 09:05.");
    assert_eq!(h.ask("What's my spend?"), "Today $0.02, this month $1.50.");
    assert_eq!(h.ask("which app is in front"), "Fixture is in front.");
    assert_eq!(h.ask("what did you just do"), "Nothing yet.");
    h.session.handle(Input::Typed("mute fixture".into()));
    assert_eq!(h.ask("what did you just do"), "I just did: Mute Fixture.");
    let can = h.ask("what can you do here");
    assert!(can.starts_with("In Fixture you can say: "), "{can}");
}

#[test]
fn replies_are_numbered_on_the_wire() {
    let mut h = harness();
    h.ask("what time is it");
    h.ask("what time is it");
    let line = serde_json::to_value(reflex_app::protocol::Out::from(UiEvent::Reply {
        id: 2,
        text: "It's 09:05.".into(),
        speak: true,
    }))
    .unwrap();
    assert_eq!(
        line,
        serde_json::json!({"type": "reply", "id": 2, "text": "It's 09:05.", "speak": true})
    );
}
