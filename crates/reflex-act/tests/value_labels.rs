//! What the gate reads for an element the selector named by its value
//! (`Selector::by_value`): a static name holder (a list row's name field, a
//! static text) carries the value as its label; any other such node goes
//! to the gate unlabeled, so an editable field whose content reads
//! "Cancel" is never judged as a "Cancel" button; a secure field or one
//! whose identity was not read is never matched by value at all. Dry runs
//! on scripted trees: the gate is asked, nothing is sent.

use reflex_act::{AutoConfirmer, Executor, ManualKillSwitch, RunContext, StepStatus};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

struct Scripted(AxTree);

impl AxSource for Scripted {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(self.0.app.clone())
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Ok(self.0.clone())
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events".into()))
    }
}

struct Sink;

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, _: &StepAction, _: bool) -> Result<(), ActError> {
        Ok(())
    }
}

/// Keeps the label of every input the gate was asked about.
#[derive(Default)]
struct Spy(Mutex<Vec<Option<String>>>);

impl SafetyGate for Spy {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.0.lock().unwrap().push(input.target_label.clone());
        WordGate::new().assess(input)
    }
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        self.0.lock().unwrap().push(input.target_label.clone());
        WordGate::new().assess_in(input, context)
    }
}

fn field(value: &str) -> AxNode {
    let mut f = AxNode::new("TextField");
    f.value = Some(value.into());
    f
}

fn in_row(f: AxNode) -> AxNode {
    let mut cell = AxNode::new("Cell");
    cell.children.push(f);
    let mut row = AxNode::new("Row");
    row.children.push(cell);
    row
}

fn tree(children: Vec<AxNode>) -> AxTree {
    let mut window = AxNode::new("Window");
    window.title = Some("Main".into());
    window.children = children;
    let mut root = AxNode::new("Application");
    root.children.push(window);
    AxTree {
        app: "com.example.files".into(),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: Some(9),
        frontmost: true,
        window_title: Some("Main".into()),
        root,
    }
}

/// Presses `role` titled `title` in `tree` (dry run). The labels the gate
/// read, and the step's status.
fn press(tree: AxTree, role: &str, title: &str) -> (Vec<Option<String>>, StepStatus) {
    let source: Arc<dyn AxSource> = Arc::new(Scripted(tree));
    let spy = Arc::new(Spy::default());
    let exec = Executor::builder(
        Arc::new(Sink),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        spy.clone(),
        Arc::new(AutoConfirmer::no()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::DryRun)
    .speed(SpeedMode::Fast)
    .build();
    let step = PlanStep {
        action: StepAction::AxPress(Selector::role(role).with_title(title)),
        slots: Default::default(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    };
    let ctx = RunContext::new("p1", "labels", Tier::Plan).with_app("com.example.files");
    let out = exec.run_plan_step(&step, &ctx, 0, &CancelToken::new()).0;
    let seen = spy.0.lock().unwrap().clone();
    (seen, out.status)
}

#[test]
fn a_name_field_in_a_row_is_judged_on_its_name() {
    let (seen, _) = press(
        tree(vec![in_row(field("Bench box"))]),
        "TextField",
        "Bench box",
    );
    assert!(!seen.is_empty());
    assert!(
        seen.iter().all(|l| l.as_deref() == Some("Bench box")),
        "{seen:?}"
    );
}

#[test]
fn a_static_text_is_judged_on_its_text() {
    let mut text = AxNode::new("StaticText");
    text.value = Some("Bench notes".into());
    let (seen, _) = press(tree(vec![text]), "StaticText", "Bench notes");
    assert!(
        seen.iter().all(|l| l.as_deref() == Some("Bench notes")),
        "{seen:?}"
    );
}

#[test]
fn a_free_standing_field_reading_cancel_goes_to_the_gate_unlabeled() {
    let (seen, status) = press(tree(vec![field("Cancel")]), "TextField", "Cancel");
    assert!(!seen.is_empty(), "the field is found: {status:?}");
    assert!(seen.iter().all(Option::is_none), "{seen:?}");
}

#[test]
fn a_secure_or_unread_field_is_never_matched_by_value() {
    let mut secure = field("hunter2");
    secure.secure = true;
    let (seen, status) = press(tree(vec![in_row(secure)]), "TextField", "hunter2");
    assert!(seen.iter().all(Option::is_none), "never a label: {seen:?}");
    assert_eq!(status, StepStatus::DryRun);

    let mut unread = field("Bench box");
    unread.identity_unread = true;
    let (seen, _) = press(tree(vec![in_row(unread)]), "TextField", "Bench box");
    assert!(seen.iter().all(Option::is_none), "{seen:?}");
}
