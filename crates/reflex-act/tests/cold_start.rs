//! A cold-started app is in front before its accessibility answers. A
//! source error while a step is checked ("did not answer", not registered
//! yet) is unknown, not a failed check: the check is tried again until the
//! step's own timeout. `frontmost(app)` is judged from the front process,
//! which needs no tree. Only an error that waiting cannot heal (no
//! permission) ends the step at once. In memory: no real app is touched.

use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext, RunOutcome,
    RunStatus, StepStatus,
};
use reflex_ax::{EventChecker, QuickCheck};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "obsidian";
const NO_ANSWER: &str = "obsidian did not answer (error -25204)";

/// An app whose accessibility does not answer for its first `failing`
/// reads (`usize::MAX`: never), whose front state the sink sets on launch.
struct Cold {
    failing: AtomicUsize,
    /// Every read is refused for want of permission.
    revoked: bool,
    front: Mutex<Option<AppId>>,
    /// Launching brings the app to the front.
    comes_front: bool,
    launches: AtomicUsize,
    senders: Mutex<Vec<Sender<AxEvent>>>,
    reads: AtomicUsize,
}

impl Cold {
    fn new(failing: usize, comes_front: bool) -> Arc<Self> {
        Arc::new(Cold {
            failing: AtomicUsize::new(failing),
            revoked: false,
            front: Mutex::new(Some(AppId::from("finder"))),
            comes_front,
            launches: AtomicUsize::new(0),
            senders: Mutex::new(Vec::new()),
            reads: AtomicUsize::new(0),
        })
    }

    fn revoked() -> Arc<Self> {
        Arc::new(Cold {
            revoked: true,
            ..Arc::into_inner(Cold::new(0, true)).unwrap()
        })
    }

    fn is_front(&self) -> bool {
        self.front.lock().unwrap().as_ref().map(AppId::as_str) == Some(APP)
    }

    /// One read: refused, unanswered, or the app's small tree.
    fn read(&self) -> Result<(), AxError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.revoked {
            return Err(AxError::NotTrusted);
        }
        let left = self.failing.load(Ordering::SeqCst);
        if left > 0 {
            if left != usize::MAX {
                self.failing.store(left - 1, Ordering::SeqCst);
            }
            return Err(AxError::Platform(NO_ANSWER.into()));
        }
        Ok(())
    }
}

impl AxSource for Cold {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        // From the system's front process: needs no answer from the app.
        self.front
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| AxError::Platform("no front app".into()))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.read()?;
        Ok(AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(4242),
            frontmost: self.is_front(),
            window_title: Some("Vault".into()),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                ..AxNode::default()
            },
        })
    }
    fn subscribe(&self, _app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.read()?;
        let (tx, rx) = channel();
        self.senders.lock().unwrap().push(tx);
        Ok(rx)
    }
}

/// Launches by bringing the app forward (when it does); nothing else.
struct Sink(Arc<Cold>);

impl InputSink for Sink {
    fn perform(
        &self,
        _app: Option<&AppId>,
        action: &StepAction,
        _background: bool,
    ) -> Result<(), ActError> {
        match action {
            StepAction::Launch(a) => {
                self.0.launches.fetch_add(1, Ordering::SeqCst);
                if self.0.comes_front {
                    *self.0.front.lock().unwrap() = Some(AppId::from(a.as_str()));
                }
                Ok(())
            }
            other => Err(ActError::Unsupported(format!("{other:?}"))),
        }
    }
}

/// The system's front process against the app's: no tree, no answer
/// needed from the app. Counts its calls.
struct FrontPid(Arc<Cold>, AtomicBool);

impl QuickCheck for FrontPid {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        self.1.store(true, Ordering::SeqCst);
        match p {
            Predicate::Frontmost(x) => Some(Ok(
                x.as_str().eq_ignore_ascii_case(app.as_str()) && self.0.is_front()
            )),
            _ => None,
        }
    }
}

fn exec(cold: &Arc<Cold>, quick: Option<Arc<dyn QuickCheck>>) -> Executor {
    let source: Arc<dyn AxSource> = cold.clone();
    let mut b = Executor::builder(
        Arc::new(Sink(cold.clone())),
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
        check_timeout: Duration::from_millis(300),
        ..ExecConfig::default()
    });
    if let Some(q) = quick {
        b = b.quick(q);
    }
    b.build()
}

fn routine(step: Step) -> Routine {
    Routine {
        id: "open.obsidian".into(),
        triggers: vec!["open obsidian".into()],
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
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

fn launch(timeout_ms: u64, expect: &str) -> Step {
    let mut s = Step::new(StepAction::Launch(APP.into())).expecting(expect);
    s.timeout_ms = Some(timeout_ms);
    s
}

fn run(exec: &Executor, step: Step) -> (RunOutcome, Duration) {
    let ctx = RunContext::new("c1", "open obsidian", Tier::Reflex).with_app(APP);
    let t = Instant::now();
    let out = exec.run_routine(
        &routine(step),
        &SlotValues::new(),
        &ctx,
        &CancelToken::new(),
    );
    (out, t.elapsed())
}

/// The step's text when it failed its check.
fn check_failed(out: &RunOutcome) -> &str {
    match &out.steps[0].status {
        StepStatus::CheckFailed { explanation } => explanation,
        other => panic!("{other:?} {:?}", out.steps[0].notes),
    }
}

#[test]
fn reads_that_do_not_answer_then_answer_pass_the_launch_step() {
    // The app is never seen in front by name (its front entry is a
    // different name), so only a read tree can pass the check.
    let cold = Cold::new(6, true);
    let e = exec(&cold, None);
    let step = launch(3000, &format!("frontmost({APP}) && window.title == Vault"));
    let (out, took) = run(&e, step);
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.steps[0].notes);
    assert_eq!(out.steps[0].status, StepStatus::Done);
    assert_eq!(cold.launches.load(Ordering::SeqCst), 1, "launched once");
    assert_eq!(
        cold.failing.load(Ordering::SeqCst),
        0,
        "every failing read was used"
    );
    assert!(took < Duration::from_millis(3000), "{took:?}");
}

#[test]
fn a_front_app_that_never_answers_passes_frontmost_from_the_front_process() {
    let cold = Cold::new(usize::MAX, true);
    let quick = Arc::new(FrontPid(cold.clone(), AtomicBool::new(false)));
    let e = exec(&cold, Some(quick.clone()));
    let (out, took) = run(&e, launch(15_000, &format!("frontmost({APP})")));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.steps[0].notes);
    assert!(
        quick.1.load(Ordering::SeqCst),
        "judged by the front process"
    );
    // As soon as the front is proven: no wait for the tree.
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn without_a_quick_reader_the_source_front_name_proves_frontmost() {
    let cold = Cold::new(usize::MAX, true);
    let e = exec(&cold, None);
    let (out, took) = run(&e, launch(15_000, &format!("frontmost({APP})")));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.steps[0].notes);
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn a_front_app_that_never_answers_never_passes_a_check_that_needs_its_tree() {
    // Unknown is never a pass: the front is proven, the title is not read.
    let cold = Cold::new(usize::MAX, true);
    let quick = Arc::new(FrontPid(cold.clone(), AtomicBool::new(false)));
    let e = exec(&cold, Some(quick));
    let (out, took) = run(
        &e,
        launch(500, &format!("frontmost({APP}) && window.title == Vault")),
    );
    let text = check_failed(&out);
    assert!(text.contains(NO_ANSWER), "{text}");
    assert!(took >= Duration::from_millis(500), "{took:?}");
}

#[test]
fn never_answering_and_not_in_front_fails_only_at_the_timeout_with_the_reason() {
    let cold = Cold::new(usize::MAX, false);
    let quick = Arc::new(FrontPid(cold.clone(), AtomicBool::new(false)));
    let e = exec(&cold, Some(quick));
    let (out, took) = run(&e, launch(600, &format!("frontmost({APP})")));
    let text = check_failed(&out);
    assert!(took >= Duration::from_millis(600), "ended early: {took:?}");
    assert!(took < Duration::from_millis(3000), "{took:?}");
    assert!(text.contains("could not be read within 600 ms"), "{text}");
    assert!(text.contains(NO_ANSWER), "{text}");
    assert!(
        cold.reads.load(Ordering::SeqCst) > 2,
        "read again while waiting"
    );
    assert!(matches!(out.status, RunStatus::CheckFailed { .. }));
}

#[test]
fn no_permission_fails_at_once() {
    let cold = Cold::revoked();
    let quick = Arc::new(FrontPid(cold.clone(), AtomicBool::new(false)));
    let e = exec(&cold, Some(quick));
    // Not in front: only a read could pass it, and reads are refused.
    *cold.front.lock().unwrap() = None;
    let mut step = launch(10_000, &format!("frontmost({APP})"));
    step.action = StepAction::Launch("elsewhere".into());
    let (out, took) = run(&e, step);
    let text = check_failed(&out);
    assert!(text.contains("permission"), "{text}");
    assert!(took < Duration::from_secs(1), "waited: {took:?}");
}
