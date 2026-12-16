//! Test doubles and builders shared by the unit tests.

use crate::{TraceRecorder, TraceSecrets};
use reflex_types::{
    AppId, AppMap, AxError, AxEvent, AxNode, AxSource, AxTree, CheckKind, CheckRecord, Clocks,
    Entity, GateDecision, GateInput, LlmUsage, PlanBackend, PlanStep, PlanTiming, Promotion,
    ResolvedBy, Routine, RoutineId, SafetyGate, SlotType, Status, StepAction, Store, StoreError,
    Trace,
};
use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::Mutex;

/// A gate that allows everything.
pub struct AllowAll;

impl SafetyGate for AllowAll {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision::allow()
    }
}

/// An accessibility source that returns the given trees in turn, then the
/// last one again.
pub struct FakeAx {
    trees: Mutex<Vec<AxTree>>,
    count: Mutex<usize>,
}

impl FakeAx {
    pub fn new(trees: Vec<AxTree>) -> Self {
        FakeAx {
            trees: Mutex::new(trees),
            count: Mutex::new(0),
        }
    }

    pub fn snapshots(&self) -> usize {
        *self.count.lock().unwrap()
    }
}

impl AxSource for FakeAx {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from("fixture"))
    }
    fn snapshot(&self, _app: &AppId) -> Result<AxTree, AxError> {
        let mut n = self.count.lock().unwrap();
        let trees = self.trees.lock().unwrap();
        let t = trees[(*n).min(trees.len() - 1)].clone();
        *n += 1;
        Ok(t)
    }
    fn subscribe(&self, _app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events".into()))
    }
}

fn node(role: &str, id: &str, title: Option<&str>) -> AxNode {
    let mut n = AxNode::new(role);
    n.identifier = Some(id.into());
    n.title = title.map(Into::into);
    n
}

/// An app whose one standard window holds `children`.
pub fn tree(children: Vec<AxNode>) -> AxTree {
    let mut window = AxNode::new("Window");
    window.subrole = Some("StandardWindow".into());
    window.title = Some("Fixture".into());
    window.children = children;
    let mut root = AxNode::new("Application");
    root.children = vec![window];
    AxTree {
        app: AppId::from("fixture"),
        captured_unix_ms: 0,
        partial: false,
        cuts: Vec::new(),
        pid: None,
        frontmost: true,
        window_title: Some("Fixture".into()),
        root,
    }
}

pub fn tree_with_search(focused: bool) -> AxTree {
    let mut search = node("TextField", "search", None);
    search.focused = focused;
    tree(vec![search])
}

pub fn password_node(value: &str) -> AxNode {
    let mut p = node("TextField", "password", None);
    p.secure = true;
    p.value = Some(value.into());
    p
}

/// The fixture window with the given field focused (`search`, `message`
/// or none), plus a line of conversation text that must never leave the
/// machine.
pub fn fixture_tree(focused: Option<&str>) -> AxTree {
    let mut search = node("TextField", "search", None);
    search.focused = focused == Some("search");
    let mut message = node("TextField", "message", None);
    message.focused = focused == Some("message");
    let mut transcript = node("List", "transcript", None);
    let mut line = AxNode::new("Row");
    line.title = Some("private transcript line".into());
    transcript.children.push(line);
    tree(vec![
        search,
        node("Row", "row-u3", Some("Maria Garcia")),
        message,
        node("Button", "send", Some("Send")),
        transcript,
        password_node("hunter2"),
    ])
}

pub fn press(chord: &str) -> StepAction {
    StepAction::Press(chord.into())
}

pub fn plan_step(action: StepAction, expect: &str) -> PlanStep {
    PlanStep {
        action,
        slots: BTreeMap::new(),
        expect: Some(expect.into()),
        risk: None,
        via: None,
        check: None,
    }
}

fn passed(expect: &Option<String>) -> Option<CheckRecord> {
    Some(CheckRecord {
        predicate: expect.clone().unwrap_or_default(),
        kind: CheckKind::Predicate,
        passed: true,
    })
}

/// A trace where every step passed, built through the recorder (so it is
/// redacted as a real one is), with no trees, and the run's real values.
pub fn verified_trace(request: &str, steps: Vec<PlanStep>) -> (Trace, TraceSecrets) {
    traced(request, steps.into_iter().map(|s| (s, None)).collect())
}

/// Like [`verified_trace`], each step with the state before it.
pub fn traced(request: &str, steps: Vec<(PlanStep, Option<AxTree>)>) -> (Trace, TraceSecrets) {
    let rec = TraceRecorder::new(
        "req",
        request,
        Some(AppId::from("fixture")),
        PlanBackend::Text,
        None,
    );
    for (step, before) in steps {
        let check = passed(&step.expect);
        let i = rec
            .begin_step_with_tree(step, PlanTiming::default(), before)
            .unwrap();
        rec.end_step(
            i,
            check,
            false,
            Clocks::default(),
            Some(GateDecision::allow()),
        );
    }
    rec.add_entity(maria());
    rec.finish(LlmUsage::default()).unwrap()
}

pub fn maria() -> Entity {
    Entity {
        name: "Maria Garcia".into(),
        app: AppId::from("fixture"),
        kind: SlotType::Contact,
        ids: BTreeMap::from([("user_id".to_owned(), "U3".to_owned())]),
        resolved_by: ResolvedBy::User,
        last_used: None,
    }
}

pub const REQUEST: &str = "message maria garcia saying hello there";

/// The trace tier 3 would leave for [`REQUEST`] on the fixture: search,
/// type the name, pick the row, type the message, press Send.
pub fn message_trace(send_risk: Option<&str>) -> (Trace, TraceSecrets) {
    traced(REQUEST, message_steps(send_risk))
}

/// The steps of [`message_trace`], each with the state before it.
pub fn message_steps(send_risk: Option<&str>) -> Vec<(PlanStep, Option<AxTree>)> {
    let with = |mut s: PlanStep, k: &str, v: &str| {
        s.slots.insert(k.into(), v.into());
        s
    };
    let mut send = plan_step(
        StepAction::AxPress(reflex_types::Selector::id("send").with_title("Send")),
        "children(id=transcript) > 0",
    );
    send.risk = send_risk.map(Into::into);
    vec![
        (
            plan_step(press("cmd+k"), "focused(id=search)"),
            Some(fixture_tree(None)),
        ),
        (
            with(
                plan_step(
                    StepAction::Type("{person}".into()),
                    "value(id=search) == \"{person}\"",
                ),
                "person",
                "Maria Garcia",
            ),
            Some(fixture_tree(Some("search"))),
        ),
        (
            with(
                plan_step(
                    StepAction::AxPress(reflex_types::Selector::role("Row").with_title("{person}")),
                    "window.title contains \"{person}\"",
                ),
                "person",
                "Maria Garcia",
            ),
            Some(fixture_tree(Some("search"))),
        ),
        (
            with(
                plan_step(
                    StepAction::Type("{text}".into()),
                    "focused.value == \"{text}\"",
                ),
                "text",
                "hello there",
            ),
            Some(fixture_tree(Some("message"))),
        ),
        (send, Some(fixture_tree(Some("message")))),
    ]
}

/// A correct answer for [`message_trace`], as JSON.
pub fn good_answer() -> serde_json::Value {
    serde_json::json!({
        "routine": {
            "id": "learned",
            "triggers": ["message {person} saying {text}", "tell {person} {text}"],
            "negatives": ["read messages from {person}"],
            "opposites": [],
            "slots": {
                "person": {"type": "Contact", "resolve": "entity_cache", "app": "fixture"},
                "text": {"type": "String"}
            },
            "goal": "children(id=transcript) > 0",
            "verb": "message",
            "reversible": false,
            "routes": [{"via": "ui", "steps": [
                {"press": "cmd+k", "expect": "focused(id=search)"},
                {"type": "{person}", "expect": "value(id=search) == \"{person}\""},
                {"ax_press": {"role": "Row", "title": "{person}"},
                 "expect": "window.title contains \"{person}\""},
                {"type": "{text}", "expect": "focused.value == \"{text}\""},
                {"ax_press": {"identifier": "send", "title": "Send"}, "risk": "send",
                 "expect": "children(id=transcript) > 0"}
            ]}]
        },
        "bindings": {"person": "maria garcia", "text": "hello there"}
    })
}

/// A store in memory, enough for the learner.
#[derive(Default)]
pub struct MemStore {
    pub routines: Mutex<Vec<Routine>>,
    pub entities: Mutex<Vec<Entity>>,
}

fn not_found(id: &RoutineId) -> StoreError {
    StoreError::NotFound(id.to_string())
}

impl Store for MemStore {
    fn put_routine(&self, routine: &Routine) -> Result<(), StoreError> {
        if let Some(i) = routine.validate().into_iter().find(|i| i.fatal) {
            return Err(StoreError::Invalid(i.message));
        }
        let mut rs = self.routines.lock().unwrap();
        rs.retain(|r| r.id != routine.id);
        rs.push(routine.clone());
        Ok(())
    }
    fn routine(&self, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
        Ok(self
            .routines
            .lock()
            .unwrap()
            .iter()
            .find(|r| &r.id == id)
            .cloned())
    }
    fn routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        let rs = self.routines.lock().unwrap();
        Ok(rs
            .iter()
            .filter(|r| status.is_none_or(|s| r.status == s))
            .cloned()
            .collect())
    }
    fn delete_routine(&self, id: &RoutineId) -> Result<bool, StoreError> {
        let mut rs = self.routines.lock().unwrap();
        let n = rs.len();
        rs.retain(|r| &r.id != id);
        Ok(rs.len() != n)
    }
    fn all_routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        self.routines(status)
    }
    fn set_status(&self, id: &RoutineId, status: Status) -> Result<(), StoreError> {
        let mut rs = self.routines.lock().unwrap();
        let r = rs
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or_else(|| not_found(id))?;
        r.status = status;
        Ok(())
    }
    fn set_promotion(&self, id: &RoutineId, promotion: Promotion) -> Result<(), StoreError> {
        let mut rs = self.routines.lock().unwrap();
        let r = rs
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or_else(|| not_found(id))?;
        r.promotion = promotion;
        Ok(())
    }
    fn record_run(&self, _id: &RoutineId, _ok: bool, _ms: u64) -> Result<(), StoreError> {
        Ok(())
    }
    fn put_entity(&self, entity: &Entity) -> Result<(), StoreError> {
        let mut es = self.entities.lock().unwrap();
        es.retain(|e| !(e.name == entity.name && e.app == entity.app && e.ids == entity.ids));
        es.push(entity.clone());
        Ok(())
    }
    fn find_entities(
        &self,
        name: &str,
        _app: Option<&AppId>,
        _kind: Option<SlotType>,
    ) -> Result<Vec<Entity>, StoreError> {
        let es = self.entities.lock().unwrap();
        Ok(es
            .iter()
            .filter(|e| e.name.eq_ignore_ascii_case(name))
            .cloned()
            .collect())
    }
    fn entities(&self) -> Result<Vec<Entity>, StoreError> {
        Ok(self.entities.lock().unwrap().clone())
    }
    fn touch_entity(&self, _entity: &Entity, _when: &str) -> Result<(), StoreError> {
        Ok(())
    }
    fn put_app_map(&self, _map: &AppMap) -> Result<(), StoreError> {
        Ok(())
    }
    fn app_map(&self, _app: &AppId) -> Result<Option<AppMap>, StoreError> {
        Ok(None)
    }
    fn app_maps(&self) -> Result<Vec<AppMap>, StoreError> {
        Ok(Vec::new())
    }
    fn plan_backend(&self, _app: &AppId) -> Result<Option<PlanBackend>, StoreError> {
        Ok(None)
    }
    fn set_plan_backend(&self, _app: &AppId, _b: PlanBackend) -> Result<(), StoreError> {
        Ok(())
    }
    fn put_url_schemes(&self, _bundle_id: &str, _schemes: &[String]) -> Result<(), StoreError> {
        Ok(())
    }
    fn apps_for_scheme(&self, _scheme: &str) -> Result<Vec<String>, StoreError> {
        Ok(Vec::new())
    }
}
