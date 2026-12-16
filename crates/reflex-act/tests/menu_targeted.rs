//! A menu item pressed through accessibility in a live routine run is gated
//! on a targeted read of the menu bar (`QuickCheck::target_tree`), not on a
//! full window read, and waits for the item to be enabled the same way. The
//! gate still sees the item (role, title, enabled state) and refuses a
//! risky one; a dry run keeps its full read; a targeted read that does not
//! answer falls back to the full tree. Scripted fake: no real app, no real
//! input.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunOutcome,
    RunStatus, StepStatus,
};
use reflex_ax::{EventChecker, QuickCheck};
use reflex_gate::WordGate;
use reflex_types::Source as Source_;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: &str = "calendar";

#[derive(Default)]
struct Cal {
    week: AtomicBool,
    full_reads: AtomicUsize,
    targeted_reads: AtomicUsize,
    presses: Mutex<Vec<String>>,
    /// The menu item reads disabled for this many reads (full or targeted).
    disabled_reads: AtomicUsize,
    /// `target_tree` answers "could not read".
    targeted_fails: AtomicBool,
}

impl Cal {
    fn item(&self, title: &str, id: &str) -> AxNode {
        // Reads happen on one thread at a time here.
        let left = self.disabled_reads.load(Ordering::SeqCst);
        if left > 0 {
            self.disabled_reads.store(left - 1, Ordering::SeqCst);
        }
        let enabled = left == 0;
        AxNode {
            role: "MenuItem".into(),
            title: Some(title.into()),
            identifier: Some(id.into()),
            enabled,
            ..AxNode::default()
        }
    }

    fn menu_bar(&self) -> AxNode {
        AxNode {
            role: "MenuBar".into(),
            enabled: true,
            children: vec![AxNode {
                role: "MenuBarItem".into(),
                title: Some("View".into()),
                enabled: true,
                children: vec![AxNode {
                    role: "Menu".into(),
                    enabled: true,
                    children: vec![
                        self.item("Week", "week-view-menu-item"),
                        self.item("Delete All Events", "delete-all-menu-item"),
                    ],
                    ..AxNode::default()
                }],
                ..AxNode::default()
            }],
            ..AxNode::default()
        }
    }

    fn window(&self, full: bool) -> AxNode {
        AxNode {
            role: "Window".into(),
            subrole: Some("AXStandardWindow".into()),
            title: Some("Calendar".into()),
            enabled: true,
            children: if full {
                vec![AxNode {
                    role: "RadioButton".into(),
                    identifier: Some("week-button".into()),
                    value: Some(
                        if self.week.load(Ordering::SeqCst) {
                            "1"
                        } else {
                            "0"
                        }
                        .into(),
                    ),
                    enabled: true,
                    ..AxNode::default()
                }]
            } else {
                vec![]
            },
            ..AxNode::default()
        }
    }

    /// The full tree, or the targeted one: the window cut, the menu bar in.
    fn tree(&self, app: &AppId, full: bool) -> AxTree {
        AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: !full,
            cuts: if full { vec![] } else { vec![vec![0]] },
            pid: Some(700),
            frontmost: true,
            window_title: Some("Calendar".into()),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                children: vec![self.window(full), self.menu_bar()],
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
        Ok(AppId::from(APP))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.0.full_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.0.tree(app, true))
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Ok(channel().1)
    }
}

/// The quick path: the front and the view button's value without a full
/// read, and the menu item by a targeted read of the menu bar.
struct Quick(Arc<Cal>);

impl QuickCheck for Quick {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        if !matches!(p, Predicate::Frontmost(_) | Predicate::Value { .. }) {
            return None;
        }
        let mut tree = self.0.tree(app, true);
        tree.root.children.retain(|c| c.role != "MenuBar");
        Some(match reflex_ax::judge(p, &tree) {
            reflex_ax::Truth::True => Ok(true),
            reflex_ax::Truth::False => Ok(false),
            reflex_ax::Truth::Unknown => Err(AxError::Platform("no verdict".into())),
        })
    }

    fn target_tree(&self, app: &AppId, target: &Selector) -> Option<Result<AxTree, AxError>> {
        if target.role.as_deref() != Some("MenuItem") {
            return None;
        }
        self.0.targeted_reads.fetch_add(1, Ordering::SeqCst);
        if self.0.targeted_fails.load(Ordering::SeqCst) {
            return Some(Err(AxError::Platform("could not read".into())));
        }
        Some(Ok(self.0.tree(app, false)))
    }
}

struct Sink(Arc<Cal>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        if let StepAction::AxPress(sel) = action {
            self.0.presses.lock().unwrap().push(sel.to_string());
            self.0.week.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

struct Apps;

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
        Ok(())
    }
    fn has_main_window(&self, _: &AppId) -> Result<Option<bool>, ActError> {
        Ok(Some(true))
    }
    fn pid(&self, _: &AppId) -> Option<Result<Option<i32>, ActError>> {
        Some(Ok(Some(700)))
    }
}

fn run(cal: &Arc<Cal>, mode: ExecMode, step: Step, confirm: bool) -> RunOutcome {
    let source: Arc<dyn AxSource> = Arc::new(Source(cal.clone()));
    let quick: Arc<dyn QuickCheck> = Arc::new(Quick(cal.clone()));
    let exec = Executor::builder(
        Arc::new(Sink(cal.clone())),
        source.clone(),
        Arc::new(
            EventChecker::new(source)
                .with_quick(quick.clone())
                .with_rereads(vec![]),
        ),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::answering(confirm)),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .apps(Arc::new(Apps))
    .quick(quick)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(300),
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "calendar.view_week".into(),
        triggers: vec!["week view".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps: vec![step] }],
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
    let ctx = RunContext::new("r1", "week view", Tier::Reflex).with_app(APP);
    exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
}

fn menu_item(id: &str) -> Selector {
    Selector {
        role: Some("MenuItem".into()),
        identifier: Some(id.into()),
        ..Selector::default()
    }
}

fn week_step() -> Step {
    Step::new(StepAction::AxPress(menu_item("week-view-menu-item")))
        .expecting("value(role=RadioButton, id=week-button) == \"1\"")
}

#[test]
fn a_menu_item_press_takes_no_full_read_when_the_targeted_read_answers() {
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::Drive, week_step(), true);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(cal.presses.lock().unwrap().len(), 1, "pressed once");
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "no full read");
    // The gate's read and the read again right before delivery.
    assert_eq!(cal.targeted_reads.load(Ordering::SeqCst), 2);
    let step = &out.steps[0];
    let gate = step.record.gate.as_ref().expect("gated");
    assert_eq!(gate.verdict, Verdict::Allow, "{:?}", gate.reasons);
    // The gate judged the menu item itself, as a full read gives it.
    let before = step.before.as_ref().expect("the targeted tree");
    let item = before
        .root
        .find(&menu_item("week-view-menu-item"))
        .expect("the item");
    assert_eq!(item.title.as_deref(), Some("Week"));
    assert!(item.enabled);
}

#[test]
fn waiting_for_a_disabled_menu_item_uses_targeted_reads() {
    let cal = Arc::new(Cal::default());
    // Both items are read per tree: disabled for the gate's read and the
    // first poll, enabled from the second poll on.
    cal.disabled_reads.store(4, Ordering::SeqCst);
    let out = run(&cal, ExecMode::Drive, week_step(), true);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(
        out.steps[0]
            .notes
            .iter()
            .any(|n| n.contains("to be enabled")),
        "{:?}",
        out.steps[0].notes
    );
    assert_eq!(cal.presses.lock().unwrap().len(), 1);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "no full read");
    assert!(cal.targeted_reads.load(Ordering::SeqCst) >= 4);
}

#[test]
fn the_gate_still_refuses_a_risky_menu_item_read_without_the_window() {
    let cal = Arc::new(Cal::default());
    let step = Step::new(StepAction::AxPress(menu_item("delete-all-menu-item")));
    let out = run(&cal, ExecMode::Drive, step.clone(), false);
    let s = &out.steps[0];
    assert_eq!(s.status, StepStatus::NotConfirmed, "{:?}", s.status);
    let gate = s.record.gate.clone().expect("gated");
    assert_eq!(gate.verdict, Verdict::Confirm, "{:?}", gate.reasons);
    assert!(s.record.confirmation.is_some(), "asked");
    assert!(cal.presses.lock().unwrap().is_empty(), "nothing pressed");
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0, "no full read");
    assert!(cal.targeted_reads.load(Ordering::SeqCst) >= 1);
    // The same decision a full read gives (a dry run reads the full tree).
    let dry_cal = Arc::new(Cal::default());
    let dry = run(&dry_cal, ExecMode::DryRun, step, false);
    let full_gate = dry.steps[0].record.gate.clone().expect("gated");
    assert_eq!(dry_cal.full_reads.load(Ordering::SeqCst), 1);
    assert_eq!(full_gate.verdict, gate.verdict);
    assert_eq!(full_gate.reasons, gate.reasons);
}

#[test]
fn a_dry_run_keeps_its_full_read() {
    let cal = Arc::new(Cal::default());
    let out = run(&cal, ExecMode::DryRun, week_step(), true);
    assert!(matches!(out.status, RunStatus::DryRun), "{:?}", out.status);
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 1);
    assert_eq!(cal.targeted_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_targeted_read_that_fails_falls_back_to_the_full_tree() {
    let cal = Arc::new(Cal::default());
    cal.targeted_fails.store(true, Ordering::SeqCst);
    let out = run(&cal, ExecMode::Drive, week_step(), true);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(cal.presses.lock().unwrap().len(), 1);
    assert!(cal.full_reads.load(Ordering::SeqCst) >= 1);
}

#[test]
fn a_check_already_true_still_skips_without_a_full_read() {
    let cal = Arc::new(Cal::default());
    cal.week.store(true, Ordering::SeqCst);
    let out = run(&cal, ExecMode::Drive, week_step(), true);
    assert_eq!(out.steps[0].status, StepStatus::Skipped);
    assert!(cal.presses.lock().unwrap().is_empty());
    assert_eq!(cal.full_reads.load(Ordering::SeqCst), 0);
}
