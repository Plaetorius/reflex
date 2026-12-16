//! `running(app)` is read from the process list, asked fresh at every
//! read, never from a tree: a quit routine's goal `!running(app)` holds
//! once the process is gone, although the app then has no tree to read.
//! Unknown (the source cannot tell) never passes, negated or not. With a
//! scripted source and sink: no real app.

use reflex_act::{
    outcome, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunOutcome, RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "md.obsidian";

/// The process list as scripted: running until `gone_at`, unknown when
/// `answers` is false. The app's tree exists only while it runs.
struct Procs {
    answers: AtomicBool,
    running: AtomicBool,
    gone_at: Mutex<Option<Instant>>,
    asked: AtomicUsize,
    quits: AtomicUsize,
    senders: Mutex<Vec<Sender<AxEvent>>>,
}

impl Procs {
    fn new(running: bool, answers: bool) -> Arc<Self> {
        Arc::new(Procs {
            answers: AtomicBool::new(answers),
            running: AtomicBool::new(running),
            gone_at: Mutex::new(None),
            asked: AtomicUsize::new(0),
            quits: AtomicUsize::new(0),
            senders: Mutex::new(Vec::new()),
        })
    }
    fn alive(&self) -> bool {
        if let Some(t) = *self.gone_at.lock().unwrap() {
            if Instant::now() >= t {
                self.running.store(false, Ordering::SeqCst);
            }
        }
        self.running.load(Ordering::SeqCst)
    }
}

struct List(Arc<Procs>);

impl AxSource for List {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from("finder"))
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.0.asked.fetch_add(1, Ordering::SeqCst);
        if !self.0.answers.load(Ordering::SeqCst) {
            return Err(AxError::Platform("the process list did not answer".into()));
        }
        Ok(app.as_str() == APP && self.0.alive())
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        if !self.0.alive() {
            return Err(AxError::AppNotFound(app.clone()));
        }
        Ok(AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(77),
            frontmost: false,
            window_title: Some("Vault".into()),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                ..AxNode::default()
            },
        })
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        if !self.0.alive() {
            return Err(AxError::AppNotFound(app.clone()));
        }
        let (tx, rx) = channel();
        self.0.senders.lock().unwrap().push(tx);
        Ok(rx)
    }
}

/// Quitting ends the process a little later, without any AX event.
struct Sink(Arc<Procs>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        match action {
            StepAction::Quit(_) => {
                self.0.quits.fetch_add(1, Ordering::SeqCst);
                *self.0.gone_at.lock().unwrap() = Some(Instant::now() + Duration::from_millis(80));
                Ok(())
            }
            other => Err(ActError::Unsupported(format!("{other:?}"))),
        }
    }
}

fn run(procs: &Arc<Procs>, step: Step) -> RunOutcome {
    let source: Arc<dyn AxSource> = Arc::new(List(procs.clone()));
    let exec = Executor::builder(
        Arc::new(Sink(procs.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .recorder(Arc::new(MemoryRecorder::new()))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(400),
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "quit.md.obsidian".into(),
        triggers: vec!["quit obsidian".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some(format!("!running({APP:?})")),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps: vec![step] }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let ctx = RunContext::new("q1", "quit obsidian", Tier::Reflex).with_app(APP);
    exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
}

fn quit() -> Step {
    Step::new(StepAction::Quit(APP.into()))
}

fn kind(out: &RunOutcome) -> &str {
    out.request
        .as_ref()
        .and_then(|r| r.outcome.as_deref())
        .unwrap()
}

#[test]
fn the_goal_holds_once_the_process_is_gone() {
    let procs = Procs::new(true, true);
    let out = run(&procs, quit());
    assert_eq!(
        out.status,
        RunStatus::Done,
        "{:?} {:?}",
        out.notes,
        out.steps
    );
    assert_eq!(kind(&out), outcome::DONE);
    assert_eq!(procs.quits.load(Ordering::SeqCst), 1);
    assert!(!procs.alive());
}

#[test]
fn a_step_check_on_running_needs_no_tree() {
    // The app has no tree once it quit: the check still passes.
    let procs = Procs::new(true, true);
    let out = run(&procs, quit().expecting(&format!("!running({APP:?})")));
    assert_eq!(
        out.steps[0].status,
        StepStatus::Done,
        "{:?}",
        out.steps[0].notes
    );
    assert_eq!(out.status, RunStatus::Done);
}

#[test]
fn a_process_list_that_never_answers_is_not_success() {
    let procs = Procs::new(true, false);
    let out = run(&procs, quit());
    assert!(
        matches!(out.status, RunStatus::GoalNotReached { .. }),
        "{:?}",
        out.status
    );
    assert_eq!(kind(&out), outcome::CHECK_FAILED);
    assert!(
        procs.asked.load(Ordering::SeqCst) > 2,
        "asked again while waiting"
    );
}

#[test]
fn a_process_list_that_never_answers_fails_a_step_check() {
    let procs = Procs::new(true, false);
    let out = run(&procs, quit().expecting(&format!("!running({APP:?})")));
    assert!(
        matches!(out.steps[0].status, StepStatus::CheckFailed { .. }),
        "{:?}",
        out.steps[0].status
    );
    assert_eq!(kind(&out), outcome::CHECK_FAILED);
}

#[test]
fn an_app_that_is_not_running_is_a_goal_already_true() {
    let procs = Procs::new(false, true);
    let out = run(&procs, quit());
    assert_eq!(out.status, RunStatus::Done);
    assert_eq!(kind(&out), outcome::GOAL_ALREADY_TRUE);
    assert_eq!(procs.quits.load(Ordering::SeqCst), 0, "nothing sent");
    assert!(out.steps.iter().all(|s| s.status == StepStatus::Skipped));
}
