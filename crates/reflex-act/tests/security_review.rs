//! Tests for the security review findings: input reaching the wrong app,
//! control characters in text, the truth handed to the gate for a key
//! press, unresolved targets, the state changing between gate and delivery,
//! redaction of key presses and predicates, and confirmations across routes.
//!
//! Every test drives the in-memory fixture world. Nothing is posted to the
//! system.

use fixture_app::{ids, titles, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunStatus, StepOutcome, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn context() -> RunContext {
    RunContext::new("r1", "security review", Tier::Reflex).with_app("fixture")
}

/// Records every action and delivers it to the world, unless `deliver` is
/// off.
struct Sink {
    world: Arc<FixtureWorld>,
    deliver: bool,
    seen: Mutex<Vec<StepAction>>,
}

impl Sink {
    fn new(world: &Arc<FixtureWorld>, deliver: bool) -> Arc<Sink> {
        Arc::new(Sink {
            world: world.clone(),
            deliver,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<StepAction> {
        self.seen.lock().unwrap().clone()
    }
}

impl InputSink for Sink {
    fn perform(&self, app: Option<&AppId>, a: &StepAction, bg: bool) -> Result<(), ActError> {
        self.seen.lock().unwrap().push(a.clone());
        if self.deliver {
            self.world.perform(app, a, bg)
        } else {
            Ok(())
        }
    }
}

type Edit = dyn Fn(&mut AxTree, usize) + Send + Sync;

/// The world's snapshot, edited by `edit` with the number of the snapshot
/// (0 for the first). `None` for `edit` means no snapshot can be read.
struct EditedSource {
    world: Arc<FixtureWorld>,
    edit: Option<Box<Edit>>,
    count: AtomicUsize,
}

impl EditedSource {
    fn new(world: &Arc<FixtureWorld>, edit: Option<Box<Edit>>) -> Arc<EditedSource> {
        Arc::new(EditedSource {
            world: world.clone(),
            edit,
            count: AtomicUsize::new(0),
        })
    }
}

impl AxSource for EditedSource {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        let edit = self
            .edit
            .as_ref()
            .ok_or_else(|| AxError::Platform("snapshot unavailable".into()))?;
        let mut tree = self.world.snapshot(app)?;
        edit(&mut tree, n);
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

/// `WordGate`, keeping every input it was given.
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

struct Rig {
    sink: Arc<dyn InputSink>,
    source: Arc<dyn AxSource>,
    gate: Arc<dyn SafetyGate>,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
    mode: ExecMode,
    config: ExecConfig,
}

impl Rig {
    fn new(world: &Arc<FixtureWorld>, mode: ExecMode, confirmer: AutoConfirmer) -> Rig {
        Rig {
            sink: world.clone(),
            source: world.clone(),
            gate: Arc::new(WordGate::new()),
            confirmer: Arc::new(confirmer),
            recorder: Arc::new(MemoryRecorder::new()),
            mode,
            config: ExecConfig {
                check_timeout: Duration::from_millis(150),
                ..ExecConfig::default()
            },
        }
    }

    fn build(&self) -> Executor {
        Executor::builder(
            self.sink.clone(),
            self.source.clone(),
            Arc::new(EventChecker::new(self.source.clone())),
            self.gate.clone(),
            self.confirmer.clone(),
            Arc::new(ManualKillSwitch::new()),
        )
        .mode(self.mode)
        .speed(SpeedMode::Fast)
        .recorder(self.recorder.clone())
        .config(self.config)
        .build()
    }
}

fn run(exec: &Executor, step: Step) -> StepOutcome {
    run_with(exec, step, &SlotValues::new())
}

fn run_with(exec: &Executor, step: Step, slots: &SlotValues) -> StepOutcome {
    exec.run_step(&step, slots, &context(), 0, &CancelToken::new())
}

fn press(key: &str) -> Step {
    Step::new(StepAction::Press(key.into()))
}

fn retitle(tree: &mut AxTree, id: &str, title: &str) {
    fn go(n: &mut AxNode, id: &str, title: &str) {
        if n.identifier.as_deref() == Some(id) {
            n.title = Some(title.to_owned());
        }
        n.children.iter_mut().for_each(|c| go(c, id, title));
    }
    go(&mut tree.root, id, title);
}

fn unfocus(tree: &mut AxTree) {
    fn go(n: &mut AxNode) {
        n.focused = false;
        n.children.iter_mut().for_each(go);
    }
    go(&mut tree.root);
}

// ----- 1. Input delivered to the wrong app -----

#[test]
fn drive_mode_refuses_keyboard_input_when_the_target_is_not_frontmost() {
    let world = Arc::new(FixtureWorld::new());
    world.set_frontmost(false);
    let rig = Rig::new(&world, ExecMode::Drive, AutoConfirmer::yes());
    let exec = rig.build();

    for step in [
        press("tab"),
        Step::new(StepAction::Type("hello".into())),
        Step::new(StepAction::Scroll {
            direction: Direction::Down,
            amount: 3,
        }),
    ] {
        let out = run(&exec, step);
        assert!(
            matches!(out.status, StepStatus::Failed(ExecError::NotFrontmost(_))),
            "{:?}",
            out.status
        );
        assert_eq!(out.deliveries, 0);
        assert!(out.record.gate.is_none(), "refused before the gate");
    }
    assert!(world.action_log().is_empty(), "nothing was delivered");
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn drive_mode_refuses_keyboard_input_without_a_snapshot() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Drive, AutoConfirmer::yes());
    rig.source = EditedSource::new(&world, None);
    let out = run(&rig.build(), press("tab"));
    assert!(
        matches!(out.status, StepStatus::Failed(ExecError::NotFrontmost(_))),
        "{:?}",
        out.status
    );
    assert!(world.action_log().is_empty());
}

#[test]
fn background_mode_still_delivers_to_a_target_that_is_not_frontmost() {
    let world = Arc::new(FixtureWorld::new());
    world.set_frontmost(false);
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let out = run(&rig.build(), press("tab"));
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(world.action_log().len(), 1);
}

// ----- 2. Control characters in typed text -----

#[test]
fn typed_text_with_a_control_character_is_refused_before_the_gate() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    for text in ["hello\n", "a\rb", "tab\there", "esc\u{1b}"] {
        let out = run(&exec, Step::new(StepAction::Type(text.into())));
        assert!(
            matches!(
                out.status,
                StepStatus::Failed(ExecError::Act(ActError::Invalid(_)))
            ),
            "{text:?}: {:?}",
            out.status
        );
        assert!(out.record.gate.is_none());
        let shown = match &out.status {
            StepStatus::Failed(e) => e.to_string(),
            _ => String::new(),
        };
        assert!(shown.contains("control character"), "{shown}");
        assert!(!shown.contains(text), "the text itself is not quoted");
        // The record keeps the kind only.
        assert_eq!(out.record.error.as_deref(), Some("failed: invalid"));
    }
    assert!(world.action_log().is_empty());
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn a_control_character_from_a_slot_is_refused_after_rendering() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let slots = BTreeMap::from([("text".into(), SlotValue::Text("hi\nthere".into()))]);
    let out = run_with(
        &rig.build(),
        Step::new(StepAction::Type("{text}".into())),
        &slots,
    );
    assert!(matches!(
        out.status,
        StepStatus::Failed(ExecError::Act(ActError::Invalid(_)))
    ));
    assert!(world.action_log().is_empty());
}

#[test]
fn a_set_value_with_a_control_character_into_a_single_line_field_is_refused() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    for value in ["a\tb", "line\nbreak"] {
        let out = run(
            &exec,
            Step::new(StepAction::AxSet {
                target: Selector::id(ids::SEARCH),
                value: value.into(),
            }),
        );
        assert!(
            matches!(
                out.status,
                StepStatus::Failed(ExecError::Act(ActError::Invalid(_)))
            ),
            "{value:?}: {:?}",
            out.status
        );
    }
    assert!(world.action_log().is_empty());
}

#[test]
fn a_newline_into_a_multiline_text_area_is_allowed() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    // The fixture has no text area: present the search field as one.
    rig.source = EditedSource::new(
        &world,
        Some(Box::new(|tree: &mut AxTree, _| {
            fn go(n: &mut AxNode) {
                if n.identifier.as_deref() == Some(ids::SEARCH) {
                    n.role = "TextArea".into();
                }
                n.children.iter_mut().for_each(go);
            }
            go(&mut tree.root);
        })),
    );
    let sink = Sink::new(&world, false);
    rig.sink = sink.clone();
    let exec = rig.build();
    let set = |value: &str| {
        Step::new(StepAction::AxSet {
            target: Selector::id(ids::SEARCH),
            value: value.into(),
        })
    };

    let out = run(&exec, set("two\nlines"));
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.status);
    assert_eq!(sink.seen().len(), 1);

    let out = run(&exec, set("tab\there"));
    assert!(matches!(
        out.status,
        StepStatus::Failed(ExecError::Act(ActError::Invalid(_)))
    ));
    assert_eq!(sink.seen().len(), 1, "a tab is still refused");
}

// ----- 3. The truth about a key press, handed to the gate -----

fn recording_rig(world: &Arc<FixtureWorld>) -> (Rig, Arc<RecordingGate>) {
    let mut rig = Rig::new(world, ExecMode::Background, AutoConfirmer::no());
    let gate = Arc::new(RecordingGate::default());
    rig.gate = gate.clone();
    (rig, gate)
}

#[test]
fn a_press_without_a_snapshot_reaches_the_gate_with_no_role() {
    let world = Arc::new(FixtureWorld::new());
    let (mut rig, gate) = recording_rig(&world);
    rig.source = EditedSource::new(&world, None);
    // A shortcut: without a window an unmodified key is refused before the
    // gate (`no_window`), a `cmd` chord still reaches it.
    let out = run(&rig.build(), press("cmd+return"));
    let input = gate.inputs.lock().unwrap()[0].clone();
    assert_eq!(input.target_role, None);
    assert_eq!(input.target_label, None);
    assert_eq!(input.target_secure, None);
    assert_eq!(out.status, StepStatus::NotConfirmed);
    assert!(world.action_log().is_empty());
}

#[test]
fn an_unmodified_press_without_a_snapshot_is_refused_before_the_gate() {
    let world = Arc::new(FixtureWorld::new());
    let (mut rig, gate) = recording_rig(&world);
    rig.source = EditedSource::new(&world, None);
    let out = run(&rig.build(), press("return"));
    assert!(gate.inputs.lock().unwrap().is_empty());
    assert!(
        matches!(out.status, StepStatus::Failed(ExecError::NoWindow(_))),
        "{:?}",
        out.status
    );
    assert!(world.action_log().is_empty());
}

#[test]
fn a_press_with_no_focused_node_reaches_the_gate_with_no_role() {
    let world = Arc::new(FixtureWorld::new());
    let (mut rig, gate) = recording_rig(&world);
    rig.source = EditedSource::new(&world, Some(Box::new(|t: &mut AxTree, _| unfocus(t))));
    run(&rig.build(), press("return"));
    let input = gate.inputs.lock().unwrap()[0].clone();
    assert_eq!(input.target_role, None);
    assert_eq!(input.target_label, None);
}

#[test]
fn a_press_in_a_text_field_reaches_the_gate_with_its_role_and_no_label() {
    let world = Arc::new(FixtureWorld::new());
    let (rig, gate) = recording_rig(&world);
    // The fixture starts with the search field focused.
    run(&rig.build(), press("return"));
    let input = gate.inputs.lock().unwrap()[0].clone();
    assert_eq!(input.target_role.as_deref(), Some("TextField"));
    assert_eq!(input.target_secure, Some(false));
    assert_eq!(input.target_label, None, "the effect of return is unknown");
}

#[test]
fn word_gate_confirms_return_in_a_text_field_and_nothing_is_sent_on_no() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::no());
    let out = run(&rig.build(), press("return"));
    let gate = out.record.gate.clone().expect("gated");
    assert_eq!(gate.verdict, Verdict::Confirm);
    assert!(
        gate.reasons.iter().any(|r| r == "submit:unknown-effect"),
        "{:?}",
        gate.reasons
    );
    assert_eq!(out.status, StepStatus::NotConfirmed);
    assert_eq!(rig.confirmer.calls(), 1);
    assert!(world.action_log().is_empty());
}

// ----- 4. Unresolved targets -----

#[test]
fn an_unresolved_target_fails_as_not_found_before_the_gate() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    for action in [
        StepAction::AxPress(Selector::id("no-such-button")),
        StepAction::AxFocus(Selector::id("no-such-field")),
        StepAction::AxSet {
            target: Selector::id("no-such-field"),
            value: "x".into(),
        },
        StepAction::Choose("Nobody At All".into()),
    ] {
        let out = run(&exec, Step::new(action.clone()));
        assert!(
            matches!(
                out.status,
                StepStatus::Failed(ExecError::Act(ActError::NotFound(_)))
            ),
            "{action:?}: {:?}",
            out.status
        );
        assert!(out.record.gate.is_none(), "{action:?} reached the gate");
    }
    assert!(world.action_log().is_empty());
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn an_element_action_without_a_snapshot_fails_as_not_found() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    rig.source = EditedSource::new(&world, None);
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::id(ids::CANCEL))),
    );
    assert!(matches!(
        out.status,
        StepStatus::Failed(ExecError::Act(ActError::NotFound(_)))
    ));
    assert!(world.action_log().is_empty());
}

#[test]
fn dry_run_reports_an_unresolved_target_and_marks_it() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::DryRun, AutoConfirmer::yes());
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::id("no-such-button"))),
    );
    assert_eq!(out.status, StepStatus::DryRun);
    assert!(out.unresolved);
    assert!(out.notes.iter().any(|n| n.starts_with("unresolved")));
}

#[test]
fn the_sink_receives_a_selector_pinned_to_the_gated_node() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let sink = Sink::new(&world, false);
    rig.sink = sink.clone();
    // "The first Button" in document order is the Send button.
    run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::role("Button"))),
    );
    let seen = sink.seen();
    let StepAction::AxPress(sel) = &seen[0] else {
        panic!("{seen:?}")
    };
    assert_eq!(sel.identifier.as_deref(), Some(ids::SEND));
    assert_eq!(sel.title.as_deref(), Some(titles::SEND));
    assert_eq!(sel.role.as_deref(), Some("Button"));
}

// ----- 5. The state changes between the gate and delivery -----

fn cancel_becomes_delete(world: &Arc<FixtureWorld>) -> Arc<EditedSource> {
    // The first snapshot shows Cancel; every later one shows Delete.
    EditedSource::new(
        world,
        Some(Box::new(|t: &mut AxTree, n| {
            if n > 0 {
                retitle(t, ids::CANCEL, titles::DELETE)
            }
        })),
    )
}

#[test]
fn a_button_retitled_from_cancel_to_delete_before_delivery_is_gated_again() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    rig.source = cancel_becomes_delete(&world);
    let sink = Sink::new(&world, false);
    rig.sink = sink.clone();
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::id(ids::CANCEL))),
    );

    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.regates, 1);
    assert_eq!(
        rig.confirmer.calls(),
        1,
        "Cancel was allowed, Delete is asked"
    );
    assert!(
        rig.confirmer.descriptions()[0].contains("Delete"),
        "{:?}",
        rig.confirmer.descriptions()
    );
    assert_eq!(out.record.gate.as_ref().unwrap().verdict, Verdict::Confirm);
    let seen = sink.seen();
    assert_eq!(seen.len(), 1);
    let StepAction::AxPress(sel) = &seen[0] else {
        panic!("{seen:?}")
    };
    assert_eq!(
        sel.title.as_deref(),
        Some(titles::DELETE),
        "acts on what was confirmed"
    );
}

#[test]
fn a_retitled_button_is_not_pressed_when_the_new_confirmation_is_refused() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::no());
    rig.source = cancel_becomes_delete(&world);
    let sink = Sink::new(&world, false);
    rig.sink = sink.clone();
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::id(ids::CANCEL))),
    );
    assert_eq!(out.status, StepStatus::NotConfirmed);
    assert!(sink.seen().is_empty());
}

#[test]
fn a_target_that_keeps_changing_stops_after_the_bounded_rounds() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    rig.source = EditedSource::new(
        &world,
        Some(Box::new(|t: &mut AxTree, n| {
            retitle(t, ids::CANCEL, &format!("Cancel {n}"))
        })),
    );
    let sink = Sink::new(&world, false);
    rig.sink = sink.clone();
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxPress(Selector::id(ids::CANCEL))),
    );
    assert_eq!(out.status, StepStatus::Stopped);
    assert_eq!(out.regates, reflex_act::DEFAULT_MAX_REGATES);
    assert!(sink.seen().is_empty());
}

#[test]
fn the_reobservation_before_delivery_counts_as_observation_time() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    rig.source = EditedSource::new(
        &world,
        Some(Box::new(|_: &mut AxTree, n| {
            if n > 0 {
                std::thread::sleep(Duration::from_millis(30));
            }
        })),
    );
    let out = run(
        &rig.build(),
        Step::new(StepAction::AxFocus(Selector::id(ids::SEARCH))),
    );
    assert_eq!(out.status, StepStatus::Done);
    assert!(out.record.clocks.observation_us.unwrap() >= 30_000);
}

// ----- 6. Key presses and predicates in secure fields -----

fn focus_password(exec: &Executor) {
    let out = run(
        exec,
        Step::new(StepAction::AxFocus(Selector::id(ids::PASSWORD))),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.status);
}

#[test]
fn a_key_press_into_a_password_field_is_redacted_everywhere() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    focus_password(&exec);
    rig.recorder.clear();

    let plan = PlanStep {
        action: StepAction::Press("q".into()),
        slots: BTreeMap::new(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    };
    let (out, _) = exec.run_plan_step(&plan, &context(), 0, &CancelToken::new());
    let hidden = StepAction::Press("<redacted>".into());
    assert!(out.redacted);
    assert_eq!(out.record.action, hidden);
    let records = rig.recorder.records();
    assert!(!records.is_empty());
    assert!(records.iter().all(|r| r.action == hidden));
    for d in rig.confirmer.descriptions() {
        assert!(!d.contains("\"q\"") && !d.contains(" q "), "{d}");
    }
    assert_eq!(out.to_trace_step(&plan).step.action, hidden);
}

#[test]
fn a_secret_with_quotes_and_backslashes_never_reaches_the_record() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    focus_password(&exec);
    rig.recorder.clear();

    // Made up for the test; not a credential.
    let secret = r#"qz"jx\vk"#;
    let quoted = format!("{secret:?}");
    let escaped = quoted.trim_matches('"');
    let slots = BTreeMap::from([("pw".into(), SlotValue::Text(secret.into()))]);
    let step = Step::new(StepAction::Type("{pw}".into())).expecting(r#"focused.value == "{pw}""#);
    let out = run_with(&exec, step, &slots);

    let record = rig.recorder.records().pop().expect("recorded");
    let printed = format!(
        "{:?} {:?} {:?} {:?} {:?}",
        record.action, record.check, record.error, out.status, out.notes
    );
    for form in [secret, escaped, "qz", "jx", "vk"] {
        assert!(!printed.contains(form), "{form} leaked: {printed}");
    }
    let check = record.check.expect("checked");
    assert!(
        check.predicate.contains("<redacted>"),
        "{}",
        check.predicate
    );
}

#[test]
fn a_secret_named_in_a_title_window_title_or_value_selector_is_hidden() {
    // Made up for the test; not a credential.
    let secret = r#"wq"yx\zv"#;
    let quoted = format!("{secret:?}");
    let escaped = quoted.trim_matches('"').to_owned();
    for expect in [
        r#"exists(title="{pw}")"#,
        r#"window.title contains "{pw}""#,
        r#"value(title="{pw}") == "x""#,
    ] {
        let world = Arc::new(FixtureWorld::new());
        let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
        let exec = rig.build();
        focus_password(&exec);
        rig.recorder.clear();
        let slots = BTreeMap::from([("pw".into(), SlotValue::Text(secret.into()))]);
        let step = Step::new(StepAction::Type("{pw}".into())).expecting(expect);
        let out = run_with(&exec, step, &slots);

        let record = rig.recorder.records().pop().expect("recorded");
        let printed = format!(
            "{:?} {:?} {:?} {:?} {:?}",
            record.action, record.check, record.error, out.status, out.notes
        );
        for form in [secret, escaped.as_str(), "wq", "yx", "zv"] {
            assert!(
                !printed.contains(form),
                "{expect}: {form} leaked: {printed}"
            );
        }
        let check = record.check.expect("checked");
        assert!(
            check.predicate.contains("<redacted>"),
            "{}",
            check.predicate
        );
    }
}

#[test]
fn a_secret_in_a_plan_steps_expectation_is_hidden_in_the_trace() {
    let world = Arc::new(FixtureWorld::new());
    let rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let exec = rig.build();
    focus_password(&exec);
    let plan = PlanStep {
        action: StepAction::Type("{pw}".into()),
        slots: BTreeMap::from([("pw".into(), "made-up-pass".into())]),
        expect: Some(r#"exists(title="made-up-pass")"#.into()),
        risk: None,
        via: None,
        check: None,
    };
    let (out, _) = exec.run_plan_step(&plan, &context(), 0, &CancelToken::new());
    let trace = out.to_trace_step(&plan);
    let printed = format!("{:?}", trace.step);
    assert!(!printed.contains("made-up-pass"), "{printed}");
}

// ----- 7. A confirmation is not carried to another route -----

#[test]
fn a_route_confirmed_then_found_missing_does_not_lend_its_approval_to_the_next() {
    let world = Arc::new(FixtureWorld::new());
    let mut rig = Rig::new(&world, ExecMode::Background, AutoConfirmer::yes());
    let sink = Sink::new(&world, true);
    rig.sink = sink.clone();
    let routine = Routine {
        id: "fixture.archive".into(),
        triggers: vec!["archive the conversation".into()],
        negatives: vec![],
        opposites: vec![],
        slots: BTreeMap::new(),
        reversible: false,
        goal: None,
        verb: None,
        routes: vec![
            // The fixture has no such call: confirmed, then Unsupported.
            Route::Api {
                call: "fixture.archive".into(),
                args: BTreeMap::new(),
                expect: None,
                risk: Some("archive".into()),
            },
            Route::Ui {
                steps: vec![
                    Step::new(StepAction::AxPress(Selector::id(ids::DELETE))).with_risk("delete")
                ],
            },
        ],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let out = rig.build().run_routine(
        &routine,
        &SlotValues::new(),
        &context(),
        &CancelToken::new(),
    );

    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    let asked = rig.confirmer.descriptions();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_ne!(asked[0], asked[1]);
    assert!(
        out.skipped[0].confirmation.is_some(),
        "route A was confirmed"
    );
    assert!(
        out.steps[0].record.confirmation.is_some(),
        "route B asked again"
    );
    assert_eq!(sink.seen().len(), 2);
}
