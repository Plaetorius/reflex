//! A `return` the gate asks about leaves a note with what the gate's
//! newline rule read, as field values only, so an unattended run that was
//! asked can tell which condition did not hold. Scripted trees only.

use reflex_act::{
    AutoConfirmer, Executor, ManualKillSwitch, RunContext, StepStatus, GATE_INPUTS_NOTE,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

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

/// A document window whose text area has focus; `cut_window`: the read
/// left part of the window out.
fn document(app: &str, cut_window: bool) -> AxTree {
    let mut area = AxNode::new("TextArea");
    area.value = Some("plumbago".into());
    area.focused = true;
    let mut scroll = AxNode::new("ScrollArea");
    scroll.children.push(area);
    let mut window = AxNode::new("Window");
    window.subrole = Some("AXStandardWindow".into());
    window.title = Some("Untitled".into());
    window.children.push(scroll);
    let mut root = AxNode::new("Application");
    root.children.push(window);
    AxTree {
        app: app.into(),
        captured_unix_ms: 0,
        partial: cut_window,
        cuts: if cut_window { vec![vec![0, 0]] } else { vec![] },
        pid: Some(7),
        frontmost: true,
        window_title: Some("Untitled".into()),
        root,
    }
}

fn press_return(tree: AxTree) -> reflex_act::StepOutcome {
    let source: Arc<dyn AxSource> = Arc::new(Scripted(tree));
    let exec = Executor::builder(
        Arc::new(Sink),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::no()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Drive)
    .speed(SpeedMode::Fast)
    .build();
    let step = PlanStep {
        action: StepAction::Press("return".into()),
        slots: Default::default(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    };
    let ctx = RunContext::new("p1", "return", Tier::Plan).with_app("com.example.editor");
    exec.run_plan_step(&step, &ctx, 0, &CancelToken::new()).0
}

#[test]
fn a_return_the_gate_asks_about_says_what_the_newline_rule_read() {
    // A text area in a window the read cut: the gate cannot place it and
    // asks; the note says where it fell short, with no text of the screen.
    let out = press_return(document("com.example.editor", true));
    assert_eq!(out.status, StepStatus::NotConfirmed, "{:?}", out.notes);
    let note = out
        .notes
        .iter()
        .find(|n| n.starts_with(GATE_INPUTS_NOTE))
        .expect("a note on the gate's inputs");
    assert!(note.contains("role TextArea"), "{note}");
    assert!(note.contains("in_web_area unknown"), "{note}");
    assert!(note.contains("context not read"), "{note}");
    assert!(note.contains("tree partial where it matters"), "{note}");
    assert!(!note.contains("plumbago"), "no screen text: {note}");
}

#[test]
fn a_step_the_gate_lets_through_has_no_such_note() {
    let out = press_return(document("com.apple.TextEdit", false));
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert!(!out.notes.iter().any(|n| n.starts_with(GATE_INPUTS_NOTE)));
}
