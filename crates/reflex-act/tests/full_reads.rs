//! Full tree reads per request, and what the reads that were dropped must
//! not cost in safety. A routine whose checks the quick path answers
//! (`frontmost`, `value(..)` of an element found by a targeted search) and
//! whose steps land on no element (a launch) takes no full snapshot, in a
//! real run or a dry run: Calendar's full tree costs ~0.75 s. A key press
//! still reads the tree (the gate needs the focused element's secure state
//! and role), as does a step that must resolve an element. A step that
//! read no tree is bound to its process, read without the tree, and its
//! record hides every identifier it cannot vouch for. Scripted fake: no
//! real app, no real input.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunOutcome,
    RunStatus, StepStatus,
};
use reflex_ax::{EventChecker, QuickCheck};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: &str = "calendar";

#[derive(Default)]
struct Cal {
    front: AtomicBool,
    month: AtomicBool,
    full_reads: AtomicUsize,
    quick_reads: AtomicUsize,
    keys: Mutex<Vec<String>>,
    launches: AtomicUsize,
    /// A secure text field has focus.
    secure_focus: AtomicBool,
    /// The window title of each full read, in order; the last repeats.
    titles: Mutex<Vec<String>>,
    /// `AppControl::pid` answers 700 for this many calls, then 701.
    pid_changes_after: Mutex<Option<usize>>,
    pid_calls: AtomicUsize,
}

impl Cal {
    fn title(&self, read: usize) -> String {
        let t = self.titles.lock().unwrap();
        t.get(read)
            .or(t.last())
            .cloned()
            .unwrap_or_else(|| "Calendar".into())
    }
    fn tree(&self, app: &AppId) -> AxTree {
        let read = self.full_reads.load(Ordering::SeqCst).saturating_sub(1);
        let field = AxNode {
            role: "TextField".into(),
            subrole: Some("AXSecureTextField".into()),
            title: Some("Password".into()),
            secure: true,
            focused: true,
            enabled: true,
            ..AxNode::default()
        };
        let button = AxNode {
            role: "RadioButton".into(),
            identifier: Some("month-button".into()),
            value: Some(
                if self.month.load(Ordering::SeqCst) {
                    "1"
                } else {
                    "0"
                }
                .into(),
            ),
            enabled: true,
            ..AxNode::default()
        };
        let item = AxNode {
            role: "MenuItem".into(),
            title: Some("Month".into()),
            identifier: Some("month-view-menu-item".into()),
            enabled: true,
            ..AxNode::default()
        };
        AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(700),
            frontmost: self.front.load(Ordering::SeqCst),
            window_title: Some(self.title(read)),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                children: vec![
                    AxNode {
                        role: "Window".into(),
                        subrole: Some("AXStandardWindow".into()),
                        title: Some("Calendar".into()),
                        enabled: true,
                        children: if self.secure_focus.load(Ordering::SeqCst) {
                            vec![button, field]
                        } else {
                            vec![button]
                        },
                        ..AxNode::default()
                    },
                    AxNode {
                        role: "MenuBar".into(),
                        enabled: true,
                        children: vec![item],
                        ..AxNode::default()
                    },
                ],
                ..AxNode::default()
            },
        }
    }
}

struct Source(Arc<Cal>);

impl AxSource for Source {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from(if self.0.front.load(Ordering::SeqCst) {
            APP
        } else {
            "finder"
        }))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.0.full_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.0.tree(app))
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Ok(channel().1)
    }
}

/// The quick path: the front, and predicates over elements outside the
/// menu bar, judged from the same state without a full read.
struct Quick(Arc<Cal>);

impl QuickCheck for Quick {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        fn supported(p: &Predicate) -> bool {
            match p {
                Predicate::Frontmost(_) | Predicate::Value { .. } | Predicate::Exists(_) => true,
                Predicate::All(ps) | Predicate::Any(ps) => ps.iter().all(supported),
                Predicate::Not(p) => supported(p),
                _ => false,
            }
        }
        if !supported(p) {
            return None;
        }
        self.0.quick_reads.fetch_add(1, Ordering::SeqCst);
        let mut tree = self.0.tree(app);
        tree.root.children.retain(|c| c.role != "MenuBar");
        match reflex_ax::judge(p, &tree) {
            reflex_ax::Truth::True => Some(Ok(true)),
            reflex_ax::Truth::False => Some(Ok(false)),
            reflex_ax::Truth::Unknown => Some(Err(AxError::Platform("no verdict".into()))),
        }
    }
}

struct Sink(Arc<Cal>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        match action {
            StepAction::Launch(_) => {
                self.0.launches.fetch_add(1, Ordering::SeqCst);
                self.0.front.store(true, Ordering::SeqCst)
            }
            StepAction::Press(k) => {
                self.0.keys.lock().unwrap().push(k.clone());
                if k == "cmd+3" {
                    self.0.month.store(true, Ordering::SeqCst);
                }
            }
            StepAction::AxPress(_) => self.0.month.store(true, Ordering::SeqCst),
            _ => {}
        }
        Ok(())
    }
}

struct Apps(Arc<Cal>);

impl AppControl for Apps {
    fn is_running(&self, _: &AppId) -> Result<bool, ActError> {
        Ok(true)
    }
    fn launch_hidden(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn quit(&self, _: &AppId) -> Result<(), ActError> {
        Ok(())
    }
    fn activate(&self, _: &AppId) -> Result<(), ActError> {
        self.0.front.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn has_main_window(&self, _: &AppId) -> Result<Option<bool>, ActError> {
        Ok(Some(true))
    }
    fn pid(&self, _: &AppId) -> Option<Result<Option<i32>, ActError>> {
        let n = self.0.pid_calls.fetch_add(1, Ordering::SeqCst);
        let changed = self
            .0
            .pid_changes_after
            .lock()
            .unwrap()
            .is_some_and(|k| n >= k);
        Some(Ok(Some(if changed { 701 } else { 700 })))
    }
}

fn run(cal: &Arc<Cal>, mode: ExecMode, steps: Vec<Step>) -> RunOutcome {
    run_with(
        cal,
        mode,
        steps,
        Some("value(role=RadioButton, id=month-button) == \"1\""),
        Default::default(),
        SlotValues::new(),
    )
}

fn run_with(
    cal: &Arc<Cal>,
    mode: ExecMode,
    steps: Vec<Step>,
    goal: Option<&str>,
    slots: std::collections::BTreeMap<String, SlotSpec>,
    values: SlotValues,
) -> RunOutcome {
    let source: Arc<dyn AxSource> = Arc::new(Source(cal.clone()));
    let quick: Arc<dyn QuickCheck> = Arc::new(Quick(cal.clone()));
    let exec = Executor::builder(
        Arc::new(Sink(cal.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source).with_quick(quick.clone())),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .apps(Arc::new(Apps(cal.clone())))
    .quick(quick)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(300),
        launch_check_timeout: Duration::from_millis(300),
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "calendar.view_month".into(),
        triggers: vec!["month view".into()],
        negatives: vec![],
        opposites: vec![],
        slots,
        goal: goal.map(str::to_owned),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP.into(),
            versions: None,
        }),
        source: Source_::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let ctx = RunContext::new("r1", "month view", Tier::Reflex).with_app(APP);
    exec.run_routine(&routine, &values, &ctx, &CancelToken::new())
}

use reflex_types::Source as Source_;

fn keyboard_route() -> Vec<Step> {
    vec![
        Step::new(StepAction::Launch("com.apple.iCal".into()))
            .expecting(&format!("frontmost({APP})")),
        Step::new(StepAction::Press("cmd+3".into()))
            .expecting("value(role=RadioButton, id=month-button) == \"1\""),
    ]
}

fn launch_only() -> Vec<Step> {
    vec![Step::new(StepAction::Launch("com.apple.iCal".into()))
        .expecting(&format!("frontmost({APP})"))]
}

#[test]
fn a_launch_whose_check_the_quick_path_answers_reads_no_full_tree() {
    for mode in [ExecMode::Drive, ExecMode::DryRun] {
        let cal = Arc::new(Cal::default());
        let out = run_with(
            &cal,
            mode,
            launch_only(),
            None,
            Default::default(),
            SlotValues::new(),
        );
        assert!(
            matches!(out.status, RunStatus::Done | RunStatus::DryRun),
            "{:?}",
            out.status
        );
        assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "{mode:?}");
    }
}

#[test]
fn a_key_press_still_reads_the_tree_for_the_gate() {
    // Real run: the gate's read and the re-read before delivery; the goal,
    // the launch and the checks are answered without one.
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::Drive, keyboard_route());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(*cal.keys.lock().unwrap(), vec!["cmd+3".to_owned()]);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 2);
    assert!(cal.quick_reads.load(Ordering::SeqCst) > 0);
    // Dry run: one read, shared.
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::DryRun, keyboard_route());
    assert!(matches!(out.status, RunStatus::DryRun), "{:?}", out.status);
    assert!(out.steps.iter().all(|s| s.status == StepStatus::DryRun));
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 1);
    assert!(cal.keys.lock().unwrap().is_empty());
}

#[test]
fn a_goal_already_true_is_found_without_a_full_tree() {
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    cal.month.store(true, Ordering::SeqCst);
    let out = run(&cal, ExecMode::Drive, keyboard_route());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(out.notes.iter().any(|n| n.contains("goal already true")));
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0);
    assert!(cal.keys.lock().unwrap().is_empty());
}

#[test]
fn a_menu_item_press_still_reads_the_tree_it_must_resolve() {
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    let menu = vec![
        Step::new(StepAction::AxPress(Selector::id("month-view-menu-item")))
            .expecting("value(role=RadioButton, id=month-button) == \"1\""),
    ];
    let out = run(&cal, ExecMode::Drive, menu);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    let reads = cal.full_reads.load(Ordering::SeqCst);
    assert!(
        (1..=2).contains(&reads),
        "the gate's read and the re-read before delivery: {reads}"
    );
}

#[test]
fn a_return_key_is_gated_on_the_tree() {
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    let steps = vec![Step::new(StepAction::Press("return".into()))];
    let _ = run(&cal, ExecMode::DryRun, steps);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 1);
}

// ----- Security review of the fast path -----

#[test]
fn a_paste_into_a_focused_secure_field_still_confirms_in_a_routine() {
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    cal.secure_focus.store(true, Ordering::SeqCst);
    let steps = vec![Step::new(StepAction::Press("cmd+v".into()))];
    let out = run_with(
        &cal,
        ExecMode::Drive,
        steps,
        None,
        Default::default(),
        SlotValues::new(),
    );
    let paste = &out.steps[0];
    let gate = paste.record.gate.as_ref().expect("gated");
    assert_eq!(gate.verdict, Verdict::Confirm, "{:?}", gate.reasons);
    assert!(
        gate.reasons.iter().any(|r| r == "secure-field"),
        "{:?}",
        gate.reasons
    );
    assert!(paste.record.confirmation.is_some(), "asked");
}

#[test]
fn a_skip_decision_in_a_real_run_reads_fresh_state() {
    // The goal check reads the tree (the quick path does not answer a
    // window title): the launch's check holds there. By the launch step
    // it no longer does. A tree kept from before must not skip the step.
    let cal = Arc::new(Cal::default());
    *cal.titles.lock().unwrap() = vec!["Ready".into(), "Calendar".into()];
    let steps =
        vec![Step::new(StepAction::Launch("com.apple.iCal".into()))
            .expecting("window.title == Ready")];
    let out = run_with(
        &cal,
        ExecMode::Drive,
        steps,
        Some("window.title == Never"),
        Default::default(),
        SlotValues::new(),
    );
    assert_ne!(
        out.steps[0].status,
        StepStatus::Skipped,
        "{:?}",
        out.steps[0].notes
    );
    assert_eq!(
        cal.launches.load(Ordering::SeqCst),
        1,
        "the launch was sent"
    );
    assert!(
        cal.full_reads.load(Ordering::SeqCst) >= 2,
        "read again for the step"
    );
}

#[test]
fn a_process_change_between_the_gate_and_delivery_stops_a_step_read_without_a_tree() {
    let cal = Arc::new(Cal::default());
    // The gate's lookup sees 700; the one right before delivery sees 701.
    *cal.pid_changes_after.lock().unwrap() = Some(1);
    let out = run_with(
        &cal,
        ExecMode::Drive,
        launch_only(),
        None,
        Default::default(),
        SlotValues::new(),
    );
    let step = &out.steps[0];
    assert!(
        matches!(
            &step.status,
            StepStatus::Failed(reflex_act::ExecError::Unlocated(
                reflex_act::Unlocated::ProcessChanged {
                    tree: Some(700),
                    now: 701
                }
            ))
        ),
        "{:?}",
        step.status
    );
    assert_eq!(step.deliveries, 0);
    assert_eq!(cal.launches.load(Ordering::SeqCst), 0, "nothing sent");
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_record_of_a_step_that_read_no_tree_hides_identifiers_it_cannot_vouch_for() {
    // The launch's check names an element by an identifier filled from a
    // slot (user text), next to one written in the routine.
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    let mut values = SlotValues::new();
    values.insert("name".into(), SlotValue::Text("acme-roadmap".into()));
    let slots =
        std::collections::BTreeMap::from([("name".to_owned(), SlotSpec::new(SlotType::String))]);
    let steps = vec![Step::new(StepAction::Launch("com.apple.iCal".into()))
        .expecting("exists(id=\"{name}\") || exists(role=RadioButton, id=month-button)")];
    let out = run_with(&cal, ExecMode::DryRun, steps, None, slots, values);
    let step = &out.steps[0];
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "read no tree");
    let check = step.record.check.as_ref().expect("check recorded");
    assert!(!check.predicate.contains("acme"), "{}", check.predicate);
    assert!(
        check.predicate.contains(reflex_ax::HIDDEN_IDENTIFIER),
        "{}",
        check.predicate
    );
    assert!(
        check.predicate.contains("month-button"),
        "a literal is kept: {}",
        check.predicate
    );
    let action = format!("{:?}", step.record.action);
    assert!(!action.contains("acme"), "{action}");
}
