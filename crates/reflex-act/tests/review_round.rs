//! Tests for the review round on the executor: the dialog context handed
//! to the gate (no truncation, a ceiling, empty dialogs, more text roles,
//! web dialog subroles, the standard-window rule), the label of `return`,
//! no skipping before a risky step, the risky confirmation naming its
//! recipient, the goal rendered with the slots, no escalation after a
//! risky delivery, and secure slots.
//!
//! Everything runs on the in-memory fixture world.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn context() -> RunContext {
    RunContext::new("r1", "review round", Tier::Reflex).with_app("fixture")
}

#[derive(Default)]
struct RecordingGate {
    inner: WordGate,
    inputs: Mutex<Vec<GateInput>>,
}

impl SafetyGate for RecordingGate {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.inputs.lock().unwrap().push(input.clone());
        self.inner.assess(input)
    }
}

/// The world's snapshot after `edit`.
struct EditedSource {
    world: Arc<FixtureWorld>,
    edit: fn(&mut AxTree),
}

impl AxSource for EditedSource {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.world.snapshot(app)?;
        (self.edit)(&mut tree);
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

fn build(
    world: &Arc<FixtureWorld>,
    source: Arc<dyn AxSource>,
    gate: Arc<dyn SafetyGate>,
    mode: ExecMode,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
) -> Executor {
    Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        gate,
        confirmer,
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build()
}

/// The gate's input and decision for one dry-run step on the edited tree.
fn gate_for(edit: fn(&mut AxTree), action: StepAction) -> (GateInput, GateDecision) {
    let world = Arc::new(FixtureWorld::new());
    let gate = Arc::new(RecordingGate::default());
    let source = Arc::new(EditedSource {
        world: world.clone(),
        edit,
    });
    let exec = build(
        &world,
        source,
        gate.clone(),
        ExecMode::DryRun,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(MemoryRecorder::new()),
    );
    let out = exec.run_step(
        &Step::new(action),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    let input = gate.inputs.lock().unwrap()[0].clone();
    (input, out.record.gate.unwrap())
}

fn press_mute(edit: fn(&mut AxTree)) -> (GateInput, GateDecision) {
    gate_for(edit, StepAction::AxPress(Selector::id(ids::MUTE)))
}

fn window(tree: &mut AxTree) -> &mut AxNode {
    &mut tree.root.children[0]
}

fn mute_titled_ok(tree: &mut AxTree) {
    fn go(n: &mut AxNode) {
        if n.identifier.as_deref() == Some(ids::MUTE) {
            n.title = Some("OK".into());
        }
        n.children.iter_mut().for_each(go);
    }
    go(&mut tree.root);
}

fn text(role: &str, value: &str) -> AxNode {
    let mut n = AxNode::new(role);
    n.value = Some(value.into());
    n
}

/// A dialog whose title is empty and whose only text is `words`, appended
/// last so the target's path does not move.
fn dialog_with(tree: &mut AxTree, subrole: &str, words: Vec<AxNode>) {
    mute_titled_ok(tree);
    let w = window(tree);
    w.subrole = Some(subrole.into());
    w.title = None;
    w.children.extend(words);
}

// ----- Dialog context -----

#[test]
fn a_risk_word_far_past_the_old_cap_still_confirms() {
    fn edit(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXSystemDialog",
            vec![
                text("StaticText", &"x ".repeat(1_000)),
                text("StaticText", "Delete all messages permanently?"),
            ],
        );
    }
    let (input, decision) = press_mute(edit);
    assert!(input.context.unwrap().contains("Delete all messages"));
    assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
    assert!(decision.reasons.iter().any(|r| r.starts_with("context:")));
}

#[test]
fn a_dialog_over_the_ceiling_is_unknown_and_confirms() {
    fn edit(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXSystemDialog",
            vec![text("StaticText", &"x".repeat(25_000))],
        );
    }
    let (input, decision) = press_mute(edit);
    assert_eq!(input.context, None);
    assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
}

#[test]
fn a_dialog_with_no_readable_text_is_unknown_and_confirms() {
    fn edit(tree: &mut AxTree) {
        // The fixture window holds a status line and a counter: blank
        // every text node so the dialog has nothing readable left.
        fn blank(n: &mut AxNode) {
            if n.role != "Button" {
                n.title = None;
                n.value = None;
            }
            n.children.iter_mut().for_each(blank);
        }
        blank(&mut tree.root);
        let mut secure = text("TextField", "zq-hidden-1");
        secure.secure = true;
        dialog_with(tree, "AXSystemDialog", vec![secure]);
    }
    let (input, decision) = press_mute(edit);
    assert_eq!(input.context, None);
    assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
}

#[test]
fn heading_text_area_and_group_text_count_and_secure_and_buttons_do_not() {
    fn edit(tree: &mut AxTree) {
        let mut heading = AxNode::new("AXHeading");
        heading.title = Some("zq-heading".into());
        let mut group = AxNode::new("Group");
        group.title = Some("zq-group".into());
        let mut secure = text("TextArea", "zq-secret");
        secure.secure = true;
        let mut button = AxNode::new("Button");
        button.title = Some("zq-button".into());
        dialog_with(
            tree,
            "AXSystemDialog",
            vec![heading, text("TextArea", "zq-area"), group, secure, button],
        );
    }
    let (input, _) = press_mute(edit);
    let context = input.context.unwrap();
    for word in ["zq-heading", "zq-area", "zq-group"] {
        assert!(context.contains(word), "{word} missing from {context}");
    }
    assert!(!context.contains("zq-secret"));
    assert!(!context.contains("zq-button"));
}

#[test]
fn web_dialog_subroles_and_sheets_are_dialogs() {
    fn app_dialog(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXApplicationDialog",
            vec![text("StaticText", "Delete this repository?")],
        );
    }
    fn app_alert(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXApplicationAlertDialog",
            vec![text("StaticText", "Delete this repository?")],
        );
    }
    fn sheet(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXStandardWindow",
            vec![text("StaticText", "Delete this repository?")],
        );
        window(tree).role = "AXSheet".into();
    }
    for edit in [app_dialog as fn(&mut AxTree), app_alert, sheet] {
        let (input, decision) = press_mute(edit);
        assert!(input.context.unwrap().contains("Delete this repository?"));
        assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
    }
}

#[test]
fn only_a_standard_window_gives_an_empty_context() {
    fn standard(tree: &mut AxTree) {
        mute_titled_ok(tree);
        window(tree).subrole = Some("AXStandardWindow".into());
    }
    fn unlabelled(tree: &mut AxTree) {
        mute_titled_ok(tree);
        window(tree).subrole = None;
    }
    fn other(tree: &mut AxTree) {
        mute_titled_ok(tree);
        window(tree).subrole = Some("AXUnknown".into());
    }
    let (input, decision) = press_mute(standard);
    assert_eq!(input.context.as_deref(), Some(""));
    assert_eq!(decision.verdict, Verdict::Allow, "{:?}", decision.reasons);
    for edit in [unlabelled as fn(&mut AxTree), other] {
        let (input, decision) = press_mute(edit);
        assert_eq!(input.context, None);
        assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
    }
}

// ----- The label of `return` -----

fn mute_focused(tree: &mut AxTree) {
    fn go(n: &mut AxNode) {
        n.focused = n.identifier.as_deref() == Some(ids::MUTE);
        n.children.iter_mut().for_each(go);
    }
    mute_titled_ok(tree);
    window(tree).subrole = Some("AXStandardWindow".into());
    go(&mut tree.root);
}

#[test]
fn return_has_no_label_even_on_a_focused_button_but_space_does() {
    // `return` presses the window's default button, not the focused one;
    // the tree does not say which that is, so the label is unknown.
    let (input, decision) = gate_for(mute_focused, StepAction::Press("return".into()));
    assert_eq!(input.target_label, None);
    assert_eq!(decision.verdict, Verdict::Confirm);
    assert!(
        decision
            .reasons
            .iter()
            .any(|r| r.contains("submit:unknown-effect")),
        "{:?}",
        decision.reasons
    );
    let (input, _) = gate_for(mute_focused, StepAction::Press("space".into()));
    assert_eq!(input.target_label.as_deref(), Some("OK"));
}

// ----- Routines -----

struct Rig {
    world: Arc<FixtureWorld>,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
    exec: Executor,
}

fn rig() -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let confirmer = Arc::new(AutoConfirmer::yes());
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = build(
        &world,
        world.clone(),
        Arc::new(WordGate::new()),
        ExecMode::Background,
        confirmer.clone(),
        recorder.clone(),
    );
    Rig {
        world,
        confirmer,
        recorder,
        exec,
    }
}

fn routine(steps: Vec<Step>, goal: Option<&str>, slots: Vec<(&str, SlotSpec)>) -> Routine {
    let reversible = !steps.iter().any(|s| s.risk.is_some());
    Routine {
        id: "fixture.review".into(),
        triggers: vec!["do the review test".into()],
        negatives: vec![],
        opposites: vec![],
        slots: slots
            .into_iter()
            .map(|(n, s)| (n.to_owned(), s))
            .collect::<BTreeMap<_, _>>(),
        goal: goal.map(str::to_owned),
        verb: None,
        reversible,
        routes: vec![Route::Ui { steps }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

fn values(pairs: &[(&str, &str)]) -> SlotValues {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), SlotValue::Text((*v).to_owned())))
        .collect()
}

fn run(rig: &Rig, r: &Routine, slots: &SlotValues) -> reflex_act::RunOutcome {
    rig.exec
        .run_routine(r, slots, &context(), &CancelToken::new())
}

fn press(key: &str, expect: &str) -> Step {
    Step::new(StepAction::Press(key.into())).expecting(expect)
}

fn contact() -> SlotSpec {
    SlotSpec {
        app: Some(APP_ID.into()),
        ..SlotSpec::new(SlotType::Contact)
    }
}

#[test]
fn no_step_is_skipped_before_a_risky_step_and_its_confirmation_names_the_recipient() {
    let rig = rig();
    // `cmd+k` already holds (the search field starts focused); in a route
    // that ends in a risky step it still runs.
    let r = routine(
        vec![
            press("cmd+k", "focused(id=search)"),
            press("tab", "!(focused(id=search))").with_risk("send"),
        ],
        None,
        vec![
            ("person", contact()),
            ("text", SlotSpec::new(SlotType::String)),
        ],
    );
    let out = run(&rig, &r, &values(&[("person", "Maria"), ("text", "hello")]));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.steps[0].status, StepStatus::Done);
    assert!(!out.steps[0].record.skipped);
    assert_eq!(rig.world.action_log().len(), 2);
    let asked = rig.confirmer.descriptions();
    let risky = asked.last().expect("the risky step was confirmed");
    assert!(risky.contains(r#"person: "Maria""#), "{risky}");
    assert!(
        !risky.contains("hello"),
        "free text is not a recipient: {risky}"
    );
}

#[test]
fn the_goal_is_rendered_with_the_slot_values() {
    let rig = rig();
    let r = routine(
        vec![Step::new(StepAction::Type("{name}".into()))
            .expecting(r#"value(id=search) == "{name}""#)],
        Some(r#"value(id=search) == "{name}""#),
        vec![("name", SlotSpec::new(SlotType::String))],
    );
    let out = run(&rig, &r, &values(&[("name", "Maria")]));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
}

#[test]
fn a_goal_that_cannot_be_rendered_is_refused_before_anything_is_delivered() {
    let rig = rig();
    let r = routine(
        vec![Step::new(StepAction::Type("{name}".into()))
            .expecting(r#"value(id=search) == "{name}""#)],
        Some(r#"value(id=search) == "{other}""#),
        vec![
            ("name", SlotSpec::new(SlotType::String)),
            ("other", SlotSpec::new(SlotType::String)),
        ],
    );
    let out = run(&rig, &r, &values(&[("name", "Maria")]));
    assert!(
        matches!(out.status, RunStatus::Failed(ExecError::Render(_))),
        "{:?}",
        out.status
    );
    assert!(out.steps.is_empty());
    assert!(rig.world.action_log().is_empty());
}

#[test]
fn a_risky_delivery_whose_goal_is_unseen_is_not_escalated() {
    let rig = rig();
    let r = routine(
        vec![press("tab", "!(focused(id=search))").with_risk("send")],
        Some(r#"window.title contains "Nobody""#),
        vec![],
    );
    let out = run(&rig, &r, &SlotValues::new());
    assert!(
        matches!(out.status, RunStatus::DeliveredGoalUnverified { .. }),
        "{:?}",
        out.status
    );
    assert!(!out.escalate, "a fallback could send it again");
    assert_eq!(rig.world.action_log().len(), 1);
}

#[test]
fn a_goal_already_true_is_reported_as_nothing_sent_even_when_irreversible() {
    let rig = rig();
    let r = routine(
        vec![press("cmd+k", "focused(id=search)").with_risk("send")],
        Some("focused(id=search)"),
        vec![],
    );
    let out = run(&rig, &r, &SlotValues::new());
    assert_eq!(out.status, RunStatus::Done);
    assert!(rig.world.action_log().is_empty());
    assert!(
        out.notes
            .iter()
            .any(|n| n == "goal already true, nothing sent"),
        "{:?}",
        out.notes
    );
}

// ----- Secure slots -----

fn secure() -> SlotSpec {
    SlotSpec {
        secure: true,
        ..SlotSpec::new(SlotType::String)
    }
}

#[test]
fn a_secure_slot_typed_into_a_plain_field_is_redacted_everywhere() {
    let rig = rig();
    let r = routine(
        vec![Step::new(StepAction::Type("{code}".into()))
            .expecting(r#"value(id=search) == "{code}""#)],
        None,
        vec![("code", secure())],
    );
    let out = run(&rig, &r, &values(&[("code", "zq-code-77")]));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert!(out.steps[0].redacted);
    let seen = format!(
        "{:?} {:?} {:?} {:?}",
        rig.recorder.records(),
        rig.recorder.requests(),
        rig.confirmer.descriptions(),
        out.steps.iter().map(|s| &s.record).collect::<Vec<_>>()
    );
    assert!(!seen.contains("zq-code-77"), "{seen}");
}

#[test]
fn the_goal_explanation_hides_a_secure_slot_value() {
    let rig = rig();
    let r = routine(
        vec![Step::new(StepAction::Type("{code}".into()))
            .expecting(r#"value(id=search) == "{code}""#)],
        Some(r#"window.title contains "{code}""#),
        vec![("code", secure())],
    );
    let out = run(&rig, &r, &values(&[("code", "zq-code-77")]));
    let RunStatus::GoalNotReached { explanation } = &out.status else {
        panic!("{:?}", out.status);
    };
    assert!(!explanation.contains("zq-code-77"), "{explanation}");
}

#[test]
fn a_main_window_with_subrole_dialog_is_unknown_and_its_content_stays_out() {
    // Notes and Calendar give their main window subrole `Dialog`: its text
    // is the user's content, not a question about a button.
    fn notes_like(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXDialog",
            vec![text("TextArea", "zq-private-note: delete the old plan")],
        );
    }
    fn floating(tree: &mut AxTree) {
        dialog_with(
            tree,
            "AXFloatingWindow",
            vec![text("StaticText", "zq-panel")],
        );
    }
    for edit in [notes_like as fn(&mut AxTree), floating] {
        let (input, _) = press_mute(edit);
        assert_eq!(input.context, None, "unknown, never the window's text");
    }
    // A sheet inside such a window is still a dialog with its text.
    fn sheet_in_main(tree: &mut AxTree) {
        dialog_with(tree, "AXDialog", vec![]);
        fn wrap(n: &mut AxNode) {
            if n.children
                .iter()
                .any(|c| c.identifier.as_deref() == Some(ids::MUTE))
            {
                n.role = "Sheet".into();
                n.children.push(text("StaticText", "Delete this note?"));
                return;
            }
            n.children.iter_mut().for_each(wrap);
        }
        wrap(window(tree));
    }
    let (input, decision) = press_mute(sheet_in_main);
    assert!(input.context.unwrap().contains("Delete this note?"));
    assert_eq!(decision.verdict, Verdict::Confirm);
}
