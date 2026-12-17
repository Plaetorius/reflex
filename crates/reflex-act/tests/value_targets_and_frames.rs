//! Fixes from the security review of the value-named targets and the
//! pixel route's frames:
//!
//! 1. an element matched only by its value and left unlabeled for the gate
//!    reaches it with no label anywhere: the selector's title (that value)
//!    is taken out of the action judged too;
//! 2. the name the gate judged is part of the identity checked before
//!    delivery: a different name in the same row is gated again;
//! 3. the pixel route takes a frame only from an explicit reader answer,
//!    falls back to the snapshot's frame only without a reader or for the
//!    ambiguous look-alike case, and hit-tests every point taken from a
//!    snapshot frame before posting;
//! 4. a title that finds its element by value only in the tree read after
//!    delivery is not recorded.
//!
//! Every test runs on scripted trees, a fake pointer and fake frames:
//! nothing is posted to the system.

use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, FakePointer, HitElement, ManualKillSwitch, MemoryRecorder,
    RunContext, StepOutcome, StepStatus,
};
use reflex_ax::{EventChecker, FakeFrames, Frame, FrameError};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: &str = "com.example.files";
const PID: i32 = 5151;

type Script = dyn Fn(usize) -> AxTree + Send + Sync;

/// Answers snapshot `n` (0 for the first) with `script(n)`.
struct Scripted {
    script: Box<Script>,
    reads: AtomicUsize,
}

impl Scripted {
    fn new(script: impl Fn(usize) -> AxTree + Send + Sync + 'static) -> Arc<Scripted> {
        Arc::new(Scripted {
            script: Box::new(script),
            reads: AtomicUsize::new(0),
        })
    }
}

impl AxSource for Scripted {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(APP.into())
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Ok((self.script)(self.reads.fetch_add(1, Ordering::SeqCst)))
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events".into()))
    }
}

/// Keeps every action handed to it; answers `Unsupported` when `refuse`
/// (an element with no accessibility press).
#[derive(Default)]
struct Sink {
    refuse: bool,
    seen: Mutex<Vec<StepAction>>,
}

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, a: &StepAction, _: bool) -> Result<(), ActError> {
        self.seen.lock().unwrap().push(a.clone());
        if self.refuse {
            return Err(ActError::Unsupported("no press".into()));
        }
        Ok(())
    }
}

/// `WordGate`, keeping every input it was given.
#[derive(Default)]
struct Spy(Mutex<Vec<GateInput>>);

impl SafetyGate for Spy {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.0.lock().unwrap().push(input.clone());
        WordGate::new().assess(input)
    }
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        self.0.lock().unwrap().push(input.clone());
        WordGate::new().assess_in(input, context)
    }
}

fn tree(children: Vec<AxNode>) -> AxTree {
    let mut window = AxNode::new("Window");
    window.title = Some("Main".into());
    window.children = children;
    let mut root = AxNode::new("Application");
    root.children.push(window);
    AxTree {
        app: APP.into(),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: Some(PID),
        frontmost: true,
        window_title: Some("Main".into()),
        root,
    }
}

fn with_value(role: &str, value: &str) -> AxNode {
    let mut n = AxNode::new(role);
    n.value = Some(value.into());
    n
}

fn titled(role: &str, title: &str) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = Some(title.into());
    n
}

/// A list row: Row > Cell > TextField showing `name` as its value.
fn row(name: &str) -> AxNode {
    let mut cell = AxNode::new("Cell");
    cell.children.push(with_value("TextField", name));
    let mut row = AxNode::new("Row");
    row.children.push(cell);
    row
}

struct Rig {
    source: Arc<Scripted>,
    sink: Arc<Sink>,
    spy: Arc<Spy>,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
    pointer: Arc<FakePointer>,
    frames: Option<Arc<FakeFrames>>,
}

impl Rig {
    fn new(source: Arc<Scripted>) -> Rig {
        Rig {
            source,
            sink: Arc::default(),
            spy: Arc::default(),
            confirmer: Arc::new(AutoConfirmer::no()),
            recorder: Arc::new(MemoryRecorder::new()),
            pointer: Arc::new(FakePointer::over(PID)),
            frames: None,
        }
    }

    fn exec(&self, mode: ExecMode, pixel: bool) -> Executor {
        let source: Arc<dyn AxSource> = self.source.clone();
        let mut b = Executor::builder(
            self.sink.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            self.spy.clone(),
            self.confirmer.clone(),
            Arc::new(ManualKillSwitch::new()),
        )
        .mode(mode)
        .speed(SpeedMode::Fast)
        .pixel_route(pixel)
        .pointer(self.pointer.clone())
        .recorder(self.recorder.clone())
        .config(ExecConfig {
            check_timeout: Duration::from_millis(150),
            allow_click: true,
            ..ExecConfig::default()
        });
        if let Some(f) = &self.frames {
            b = b.frames(f.clone());
        }
        b.build()
    }

    fn sent(&self) -> Vec<StepAction> {
        self.sink.seen.lock().unwrap().clone()
    }
}

fn run(exec: &Executor, action: StepAction, expect: Option<&str>) -> StepOutcome {
    let step = PlanStep {
        action,
        slots: Default::default(),
        expect: expect.map(str::to_owned),
        risk: None,
        via: None,
        check: None,
    };
    let ctx = RunContext::new("p1", "review", Tier::Plan).with_app(APP);
    exec.run_plan_step(&step, &ctx, 0, &CancelToken::new()).0
}

fn by_name(role: &str, name: &str) -> Selector {
    Selector::role(role).with_title(name)
}

// ----- 1. An element named by its value, unlabeled for the gate -----

/// Every action kind that names its element by `sel`, a drag's source
/// included (dropped on a titled folder).
fn every_kind(sel: &Selector) -> Vec<StepAction> {
    vec![
        StepAction::AxPress(sel.clone()),
        StepAction::Click(sel.clone()),
        StepAction::PointerClick {
            target: sel.clone(),
            button: MouseButton::Left,
            count: 1,
            hold_ms: 0,
        },
        StepAction::Stroke {
            target: sel.clone(),
            points: vec![FramePoint::CENTRE],
        },
        StepAction::Drag {
            from: sel.clone(),
            to: by_name("Button", "Archive"),
            from_at: None,
            to_at: None,
            hold_ms: 0,
        },
    ]
}

/// What the gate made of `action` on `target` (dry run).
struct Judged {
    decision: GateDecision,
    /// The value reached the gate as the target's label.
    labeled: bool,
    /// The gate also read the action with the value in no selector title.
    unnamed_seen: bool,
}

fn judged(target: AxNode, value: &str, action: StepAction) -> Judged {
    let t = tree(vec![target, titled("Button", "Archive")]);
    let rig = Rig::new(Scripted::new(move |_| t.clone()));
    let out = run(&rig.exec(ExecMode::DryRun, false), action.clone(), None);
    let decision = out
        .record
        .gate
        .unwrap_or_else(|| panic!("{action:?} was not gated: {:?}", out.status));
    let inputs = rig.spy.0.lock().unwrap().clone();
    let named = |s: &Selector| {
        [&s.title, &s.title_contains]
            .into_iter()
            .flatten()
            .any(|t| t.contains(value))
    };
    let names = |a: &StepAction| match a {
        StepAction::AxPress(s)
        | StepAction::Click(s)
        | StepAction::PointerClick { target: s, .. }
        | StepAction::Stroke { target: s, .. } => named(s),
        StepAction::Drag { from, to, .. } => named(from) || named(to),
        _ => false,
    };
    Judged {
        decision,
        labeled: inputs
            .iter()
            .any(|i| i.target_label.as_deref().is_some_and(|l| l.contains(value))),
        unnamed_seen: inputs.iter().any(|i| !names(&i.action)),
    }
}

#[test]
fn a_titled_cancel_button_is_allowed_as_a_back_out() {
    // The allowance the fix keeps out of reach of a value.
    let j = judged(
        titled("Button", "Cancel"),
        "Cancel",
        StepAction::AxPress(by_name("Button", "Cancel")),
    );
    assert_eq!(j.decision.verdict, Verdict::Allow);
}

/// Every action kind on `target` named by `value` is confirmed, the value
/// is never its label, and the gate also read it with no title.
fn confirmed_for_every_kind(role: &str, value: &str) -> Vec<GateDecision> {
    every_kind(&by_name(role, value))
        .into_iter()
        .map(|action| {
            let j = judged(with_value(role, value), value, action.clone());
            assert_eq!(j.decision.verdict, Verdict::Confirm, "{action:?}");
            assert!(!j.labeled, "the value was the label: {action:?}");
            assert!(j.unnamed_seen, "never judged unnamed: {action:?}");
            j.decision
        })
        .collect()
}

#[test]
fn a_free_standing_field_whose_value_is_cancel_is_confirmed_for_every_action_kind() {
    confirmed_for_every_kind("TextField", "Cancel");
}

#[test]
fn an_untitled_button_whose_value_is_cancel_is_confirmed_for_every_action_kind() {
    confirmed_for_every_kind("Button", "Cancel");
}

#[test]
fn a_free_standing_field_whose_value_is_delete_all_keeps_the_risk_reason() {
    for d in confirmed_for_every_kind("TextField", "Delete all") {
        assert!(
            d.reasons.iter().any(|r| r.contains("delete")),
            "the risk word is a reason: {:?}",
            d.reasons
        );
    }
}

#[test]
fn an_untitled_button_whose_value_is_delete_all_keeps_the_risk_reason() {
    for d in confirmed_for_every_kind("Button", "Delete all") {
        assert!(
            d.reasons.iter().any(|r| r.contains("delete")),
            "{:?}",
            d.reasons
        );
    }
}

#[test]
fn a_drop_target_whose_value_is_cancel_is_confirmed() {
    let t = tree(vec![
        titled("Button", "Report"),
        with_value("TextField", "Cancel"),
    ]);
    let rig = Rig::new(Scripted::new(move |_| t.clone()));
    let drag = StepAction::Drag {
        from: by_name("Button", "Report"),
        to: by_name("TextField", "Cancel"),
        from_at: None,
        to_at: None,
        hold_ms: 0,
    };
    let out = run(&rig.exec(ExecMode::DryRun, false), drag, None);
    assert_eq!(out.record.gate.unwrap().verdict, Verdict::Confirm);
    let inputs = rig.spy.0.lock().unwrap().clone();
    assert!(inputs.iter().any(|i| matches!(&i.action,
        StepAction::Drag { to, .. } if to.title.is_none() && to.title_contains.is_none())));
}

// ----- 2. The judged name is part of the identity -----

/// A row whose name reads `first` on the gate's read (snapshot 0) and
/// `then` on every read after it, pressed by `title_contains: "Bench"`.
fn renamed_row(first: &'static str, then: &'static str) -> (Rig, StepOutcome) {
    let rig = Rig::new(Scripted::new(move |n| {
        tree(vec![row(if n == 0 { first } else { then })])
    }));
    let sel = Selector {
        title_contains: Some("Bench".into()),
        ..Selector::role("TextField")
    };
    let out = run(
        &rig.exec(ExecMode::Background, false),
        StepAction::AxPress(sel),
        None,
    );
    (rig, out)
}

#[test]
fn a_name_that_changes_between_the_gate_and_delivery_is_gated_again() {
    let (rig, out) = renamed_row("Bench box", "Bench box to delete");
    assert_eq!(out.regates, 1, "{:?}", out.notes);
    assert!(out.notes.iter().any(|n| n.contains("the gate ran again")));
    // The new name holds a risk word: asked, refused, nothing sent.
    assert_eq!(out.status, StepStatus::NotConfirmed);
    assert_eq!(rig.confirmer.calls(), 1);
    assert!(rig.sent().is_empty());
}

#[test]
fn a_harmless_new_name_is_still_gated_again_before_delivery() {
    let (rig, out) = renamed_row("Bench box", "Bench box 2");
    assert_eq!(out.regates, 1, "{:?}", out.notes);
    assert_eq!(rig.sent().len(), 1);
}

#[test]
fn an_unchanged_name_is_delivered_without_gating_again() {
    let (rig, out) = renamed_row("Bench box", "Bench box");
    assert_eq!(out.regates, 0, "{:?}", out.notes);
    assert_eq!(out.deliveries, 1);
    assert_eq!(rig.sent().len(), 1);
}

// ----- 3. Pixel frames: an explicit reader answer, else a hit test -----

const BUTTON_FRAME: NodeFrame = NodeFrame {
    x: 4100,
    y: 5100,
    w: 80,
    h: 20,
};

/// A window with a "Bench tab" button whose frame the tree read.
fn framed_button() -> Rig {
    let mut b = titled("Button", "Bench tab");
    b.frame = Some(BUTTON_FRAME);
    let t = tree(vec![b]);
    Rig::new(Scripted::new(move |_| t.clone()))
}

fn click_tab() -> StepAction {
    StepAction::PointerClick {
        target: by_name("Button", "Bench tab"),
        button: MouseButton::Left,
        count: 1,
        hold_ms: 0,
    }
}

/// The hit test answers `role` titled `title` under every point.
fn under_every_point(rig: &Rig, role: &'static str, title: &'static str) {
    rig.pointer.set_elements_at(Some(Arc::new(move |_| {
        Some(vec![HitElement {
            role: format!("AX{role}"),
            title: Some(title.into()),
            ..HitElement::default()
        }])
    })));
}

/// A button went down and up.
fn clicked(rig: &Rig) -> bool {
    let posted = rig.pointer.posted();
    posted
        .iter()
        .any(|e| matches!(e, reflex_act::PointerEvent::Down { .. }))
        && posted
            .iter()
            .any(|e| matches!(e, reflex_act::PointerEvent::Up { .. }))
}

fn frames(rig: &mut Rig) -> Arc<FakeFrames> {
    let f = Arc::new(FakeFrames::new());
    rig.frames = Some(f.clone());
    f
}

/// The button's path in [`framed_button`]'s tree.
const BUTTON_PATH: [usize; 2] = [0, 0];

fn refused(rig: &Rig, out: &StepOutcome, why: &str) {
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?} {:?}",
        out.status,
        out.notes
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains(why) && n.contains("nothing posted")),
        "{:?}",
        out.notes
    );
    assert!(rig.pointer.posted().is_empty());
}

#[test]
fn a_frame_read_now_is_used_without_a_hit_test() {
    let mut rig = framed_button();
    let f = frames(&mut rig);
    f.set_path(
        &BUTTON_PATH,
        Frame {
            x: 4100.0,
            y: 5100.0,
            w: 80.0,
            h: 20.0,
        },
    );
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert!(clicked(&rig));
    assert_eq!(rig.pointer.hit_reads(), 0);
}

#[test]
fn a_missing_frame_from_the_reader_is_refused() {
    let mut rig = framed_button();
    frames(&mut rig);
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "the target has no frame now");
}

#[test]
fn an_empty_frame_from_the_reader_is_refused() {
    let mut rig = framed_button();
    let f = frames(&mut rig);
    f.set_path(
        &BUTTON_PATH,
        Frame {
            x: 4100.0,
            y: 5100.0,
            w: 0.0,
            h: 20.0,
        },
    );
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "the target's frame read now is empty");
}

#[test]
fn a_changed_app_reported_by_the_reader_is_refused() {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(FrameError::Unreachable(
        reflex_ax::Refusal::Changed { depth: 1 }.to_string(),
    )));
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "could not be found again");
}

#[test]
fn an_unreadable_frame_is_refused() {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(FrameError::Unreadable("timeout".into())));
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "the target's frame could not be read");
}

fn look_alikes() -> FrameError {
    FrameError::Unreachable(
        reflex_ax::Refusal::Ambiguous {
            depth: 2,
            candidates: 2,
        }
        .to_string(),
    )
}

#[test]
fn look_alikes_fall_back_to_the_tree_frame_once_the_hit_test_agrees() {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(look_alikes()));
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rig.pointer.hit_reads(), 1);
    assert!(clicked(&rig));
}

#[test]
fn look_alikes_are_refused_when_another_element_is_under_the_point() {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(look_alikes()));
    under_every_point(&rig, "Button", "Delete");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "not the one the gate judged");
}

#[test]
fn look_alikes_are_refused_when_the_role_under_the_point_differs() {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(look_alikes()));
    under_every_point(&rig, "StaticText", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "not the one the gate judged");
}

#[test]
fn without_a_reader_the_tree_frame_needs_a_hit_test_answer() {
    let rig = framed_button();
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    refused(&rig, &out, "the element under the point could not be read");

    let rig = framed_button();
    under_every_point(&rig, "Button", "Bench tab");
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rig.pointer.hit_reads(), 1);
}

#[test]
fn a_pixel_click_for_a_press_from_the_tree_frame_is_hit_tested_too() {
    let mut b = titled("Button", "Bench tab");
    b.frame = Some(BUTTON_FRAME);
    let t = tree(vec![b]);
    let mut rig = Rig::new(Scripted::new(move |_| t.clone()));
    // No accessibility press: the pixel route is the last fallback.
    rig.sink = Arc::new(Sink {
        refuse: true,
        ..Sink::default()
    });
    under_every_point(&rig, "Button", "Other tab");
    let out = run(
        &rig.exec(ExecMode::Drive, true),
        StepAction::AxPress(by_name("Button", "Bench tab")),
        None,
    );
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("not the one the gate judged") && n.contains("not clicked")),
        "{:?}",
        out.notes
    );
    assert_eq!(rig.pointer.clicks(), 0);

    under_every_point(&rig, "Button", "Bench tab");
    let out = run(
        &rig.exec(ExecMode::Drive, true),
        StepAction::AxPress(by_name("Button", "Bench tab")),
        None,
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rig.pointer.clicks(), 1);
}

// ----- 4. Records: the trees before and after delivery -----

#[test]
fn a_check_naming_an_element_by_a_value_that_appears_after_delivery_is_not_recorded() {
    // Before: a "Create" button. After: a new row named "Bench new".
    let rig = Rig::new(Scripted::new(|n| {
        let mut children = vec![titled("Button", "Create")];
        if n > 1 {
            children.push(row("Bench new"));
        }
        tree(children)
    }));
    let out = run(
        &rig.exec(ExecMode::Background, false),
        StepAction::AxPress(by_name("Button", "Create")),
        Some(r#"exists(role=TextField, title="Bench new")"#),
    );
    assert_eq!(out.deliveries, 1, "{:?}", out.notes);
    let check = out.record.check.as_ref().expect("checked");
    assert!(
        !check.predicate.contains("Bench new"),
        "{}",
        check.predicate
    );
    assert!(
        check.predicate.contains("<redacted>"),
        "{}",
        check.predicate
    );
    let stored = rig.recorder.records();
    assert!(!format!("{stored:?}").contains("Bench new"));
    // The titled button keeps its title.
    assert!(format!("{:?}", out.record.action).contains("Create"));
}

#[test]
fn a_check_naming_an_element_found_in_no_tree_is_not_recorded() {
    let rig = Rig::new(Scripted::new(|_| tree(vec![titled("Button", "Create")])));
    let out = run(
        &rig.exec(ExecMode::Background, false),
        StepAction::AxPress(by_name("Button", "Create")),
        Some(r#"exists(role=TextField, title="Bench ghost")"#),
    );
    let check = out.record.check.as_ref().expect("checked");
    assert!(
        !check.predicate.contains("Bench ghost"),
        "{}",
        check.predicate
    );
}

// ----- The hit test, innermost first -----

fn el(role: &str, title: Option<&str>) -> HitElement {
    HitElement {
        role: format!("AX{role}"),
        title: title.map(str::to_owned),
        ..HitElement::default()
    }
}

/// The hit test answers `chain` (innermost first) under every point; the
/// frame reader reports look-alikes, so the tree's frame is used.
fn click_over(chain: Vec<HitElement>) -> (Rig, StepOutcome) {
    let mut rig = framed_button();
    frames(&mut rig).set_failure(Some(look_alikes()));
    rig.pointer
        .set_elements_at(Some(Arc::new(move |_| Some(chain.clone()))));
    let out = run(&rig.exec(ExecMode::Drive, true), click_tab(), None);
    (rig, out)
}

#[test]
fn a_passive_text_over_the_judged_button_is_accepted() {
    let (rig, out) = click_over(vec![
        el("StaticText", Some("Bench tab")),
        el("Button", Some("Bench tab")),
    ]);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert!(clicked(&rig));
}

#[test]
fn an_interactive_element_over_the_judged_button_is_refused() {
    let (rig, out) = click_over(vec![
        el("StaticText", None),
        el("Link", Some("Bench tab")),
        el("Button", Some("Bench tab")),
    ]);
    refused(
        &rig,
        &out,
        "another element sits over the one the gate judged",
    );
}

#[test]
fn a_secure_element_over_the_judged_button_is_refused() {
    let mut secure = el("StaticText", None);
    secure.secure = true;
    let (rig, out) = click_over(vec![secure, el("Button", Some("Bench tab"))]);
    refused(&rig, &out, "not the one the gate judged");
}

#[test]
fn a_titled_group_over_the_judged_button_is_refused() {
    let (rig, out) = click_over(vec![
        el("Group", Some("Overlay")),
        el("Button", Some("Bench tab")),
    ]);
    refused(&rig, &out, "not the one the gate judged");
}

#[test]
fn a_button_whose_title_could_not_be_read_is_refused() {
    let mut unread = el("Button", None);
    unread.title_unread = true;
    let (rig, out) = click_over(vec![unread]);
    refused(&rig, &out, "not the one the gate judged");
}
