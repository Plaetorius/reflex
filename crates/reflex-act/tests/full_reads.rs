//! Full tree reads per request. A routine whose checks the quick path
//! answers (`frontmost`, `value(..)` of an element found by a targeted
//! search) and whose steps need no tree (a launch, a `cmd` shortcut) takes
//! no full snapshot, in a real run or a dry run: Calendar's full tree costs
//! ~0.75 s. A step that must resolve an element still reads one. Scripted
//! fake: no real app, no real input.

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
}

impl Cal {
    fn tree(&self, app: &AppId) -> AxTree {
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
            window_title: Some("Calendar".into()),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                children: vec![
                    AxNode {
                        role: "Window".into(),
                        subrole: Some("AXStandardWindow".into()),
                        title: Some("Calendar".into()),
                        enabled: true,
                        children: vec![button],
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
            StepAction::Launch(_) => self.0.front.store(true, Ordering::SeqCst),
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
}

fn run(cal: &Arc<Cal>, mode: ExecMode, steps: Vec<Step>) -> RunOutcome {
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
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "calendar.view_month".into(),
        triggers: vec!["month view".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some("value(role=RadioButton, id=month-button) == \"1\"".into()),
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
    exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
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

#[test]
fn a_real_run_whose_checks_the_quick_path_answers_reads_no_full_tree() {
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::Drive, keyboard_route());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(*cal.keys.lock().unwrap(), vec!["cmd+3".to_owned()]);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "full snapshots");
    assert!(cal.quick_reads.load(Ordering::SeqCst) > 0);
    assert!(out
        .steps
        .iter()
        .all(|s| s.before.is_none() && s.after.is_none()));
}

#[test]
fn a_dry_run_whose_checks_the_quick_path_answers_reads_no_full_tree() {
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::DryRun, keyboard_route());
    assert!(matches!(out.status, RunStatus::DryRun), "{:?}", out.status);
    assert!(out.steps.iter().all(|s| s.status == StepStatus::DryRun));
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "full snapshots");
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
    // `return` commits whatever the focused dialog proposes: the gate needs
    // the window, so the step reads it.
    let cal = Arc::new(Cal::default());
    cal.front.store(true, Ordering::SeqCst);
    let steps = vec![Step::new(StepAction::Press("return".into()))];
    let _ = run(&cal, ExecMode::DryRun, steps);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 1);
}
