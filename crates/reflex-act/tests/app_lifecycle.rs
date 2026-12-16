//! Hidden launches that land late, and quits (a real-use bug: "quit chrome"
//! reported done, and Chrome came back seconds later). Event-driven: a
//! prepared launch lands only when the test calls [`Apps::land`], and a
//! user opens the app only when the test (or a scripted read) says so; no
//! wall clock decides an order.
//!
//! - nothing is launched in advance for a quit, close or hide;
//! - a prepared launch that is not used is undone when it lands, also after
//!   its launch call returned an error; only that process, never one the
//!   user opened or showed;
//! - a quit neutralizes Reflex's own launch still in flight, and the app
//!   must stay gone for a settle; a skipped quit never quits directly: a
//!   running app goes through the gate;
//! - the kill switch stops the settle and the watcher at once;
//! - an app quit moments ago is not prepared again; a launch step of the
//!   app cancels the undo;
//! - `chrome` and `com.google.Chrome` are one app.
//!
//! Nothing here starts or quits a real app.

use reflex_act::{
    AppControl, AppProcess, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, Preparation,
    PrepareFor, Prepared, RunContext, RunStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUNDLE: &str = "com.google.Chrome";

#[derive(Debug, Clone, Copy)]
struct Proc {
    pid: i32,
    launched_ms: u64,
    active: bool,
    hidden: bool,
}

/// One app's processes. Prepared (hidden) launches wait in `pending` until
/// [`Apps::land`]; a launch step's launch lands at once, visible.
struct Apps {
    procs: Mutex<Vec<Proc>>,
    pending: Mutex<usize>,
    fail_launch: bool,
    next_pid: AtomicI32,
    launches: AtomicUsize,
    quits: AtomicUsize,
    /// After the next quit, the app is running again (not Reflex's) at
    /// the first look through the app control (the settle's: the step's
    /// check reads the process list through the source).
    reappear: AtomicBool,
    reappear_armed: AtomicBool,
    /// Pressed when the app reappears.
    stop_on_reappear: Mutex<Option<Arc<ManualKillSwitch>>>,
}

impl Apps {
    fn new(fail_launch: bool) -> Arc<Self> {
        Arc::new(Apps {
            procs: Mutex::new(Vec::new()),
            pending: Mutex::new(0),
            fail_launch,
            next_pid: AtomicI32::new(100),
            launches: AtomicUsize::new(0),
            quits: AtomicUsize::new(0),
            reappear: AtomicBool::new(false),
            reappear_armed: AtomicBool::new(false),
            stop_on_reappear: Mutex::new(None),
        })
    }
    fn chrome(app: &AppId) -> bool {
        matches!(
            app.as_str().to_lowercase().as_str(),
            "chrome" | "google chrome" | "com.google.chrome"
        )
    }
    fn spawn(&self, active: bool, hidden: bool) -> i32 {
        let pid = self.next_pid.fetch_add(1, Ordering::SeqCst);
        self.procs.lock().unwrap().push(Proc {
            pid,
            launched_ms: now_unix_ms(),
            active,
            hidden,
        });
        pid
    }
    /// Every prepared launch lands now: hidden, not active.
    fn land(&self) -> Vec<i32> {
        let n = std::mem::take(&mut *self.pending.lock().unwrap());
        (0..n).map(|_| self.spawn(false, true)).collect()
    }
    /// The user opens the app: active, shown.
    fn user_opens(&self) -> i32 {
        self.spawn(true, false)
    }
    fn up(&self) -> bool {
        !self.procs.lock().unwrap().is_empty()
    }
    fn pids(&self) -> Vec<i32> {
        self.procs.lock().unwrap().iter().map(|p| p.pid).collect()
    }
}

/// The control the executor holds.
struct Control(Arc<Apps>);

impl AppControl for Control {
    fn is_running(&self, app: &AppId) -> Result<bool, ActError> {
        if self.0.reappear_armed.swap(false, Ordering::SeqCst) {
            self.0.spawn(false, false);
            if let Some(k) = self.0.stop_on_reappear.lock().unwrap().as_ref() {
                k.request_stop();
            }
        }
        Ok(Apps::chrome(app) && self.0.up())
    }
    fn launch_hidden(&self, _: &AppId) -> Result<(), ActError> {
        self.0.launches.fetch_add(1, Ordering::SeqCst);
        *self.0.pending.lock().unwrap() += 1;
        if self.0.fail_launch {
            return Err(ActError::Platform(
                "LaunchServices did not answer in time".into(),
            ));
        }
        Ok(())
    }
    fn quit(&self, _: &AppId) -> Result<(), ActError> {
        self.0.quits.fetch_add(1, Ordering::SeqCst);
        self.0.procs.lock().unwrap().clear();
        if self.0.reappear.swap(false, Ordering::SeqCst) {
            self.0.reappear_armed.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
    fn bundle_id(&self, app: &AppId) -> Option<String> {
        Some(if Apps::chrome(app) {
            BUNDLE.to_owned()
        } else {
            app.as_str().to_owned()
        })
    }
    fn processes(&self, _: &AppId) -> Option<Vec<AppProcess>> {
        Some(
            self.0
                .procs
                .lock()
                .unwrap()
                .iter()
                .map(|p| AppProcess {
                    pid: p.pid,
                    launched_unix_ms: Some(p.launched_ms),
                    active: p.active,
                    hidden: Some(p.hidden),
                })
                .collect(),
        )
    }
    fn quit_process(&self, _: &AppId, pid: i32) -> Result<(), ActError> {
        self.0.quits.fetch_add(1, Ordering::SeqCst);
        self.0.procs.lock().unwrap().retain(|p| p.pid != pid);
        Ok(())
    }
}

/// Launch and quit steps through the same fake.
struct Sink(Arc<Apps>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        match action {
            StepAction::Launch(_) => {
                if !self.0.up() {
                    self.0.spawn(true, false);
                }
                Ok(())
            }
            StepAction::Quit(a) => Control(self.0.clone()).quit(&a.as_str().into()),
            _ => Ok(()),
        }
    }
}

/// Knows only which apps run. With `user_after_first_read`, the user opens
/// the app right after the first read of the process list.
struct Procs {
    apps: Arc<Apps>,
    user_after_first_read: AtomicBool,
}

impl AxSource for Procs {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Err(AxError::Platform("no front app".into()))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        Err(AxError::AppNotFound(app.clone()))
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::AppNotFound(app.clone()))
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        let up = Apps::chrome(app) && self.apps.up();
        if self.user_after_first_read.swap(false, Ordering::SeqCst) {
            self.apps.user_opens();
        }
        Ok(up)
    }
}

/// Confirms every action, so a test sees whether the gate was reached.
struct AskAll;

impl SafetyGate for AskAll {
    fn assess(&self, _: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["test: always".into()],
            countdown_ms: 1000,
        }
    }
}

struct Rig {
    apps: Arc<Apps>,
    kill: Arc<ManualKillSwitch>,
    confirmer: Arc<AutoConfirmer>,
    exec: Executor,
}

fn rig_with(
    apps: Arc<Apps>,
    gate: Arc<dyn SafetyGate>,
    yes: bool,
    user_after_first_read: bool,
) -> Rig {
    let source = Arc::new(Procs {
        apps: apps.clone(),
        user_after_first_read: AtomicBool::new(user_after_first_read),
    });
    let kill = Arc::new(ManualKillSwitch::new());
    let confirmer = Arc::new(AutoConfirmer::answering(yes));
    let exec = Executor::builder(
        Arc::new(Sink(apps.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        gate,
        confirmer.clone(),
        kill.clone(),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .apps(Arc::new(Control(apps.clone())))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(150),
        ..ExecConfig::default()
    })
    .build();
    Rig {
        apps,
        kill,
        confirmer,
        exec,
    }
}

fn rig(apps: Arc<Apps>) -> Rig {
    rig_with(apps, Arc::new(WordGate::new()), true, false)
}

fn routine(id: &str, steps: Vec<Step>, goal: &str) -> Routine {
    Routine {
        id: id.into(),
        triggers: vec![id.into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some(goal.into()),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: BUNDLE.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

const GONE: &str = r#"!running("com.google.Chrome")"#;
const UP: &str = r#"running("com.google.Chrome")"#;

fn quit_routine() -> Routine {
    routine(
        "chrome.quit",
        vec![Step::new(StepAction::Quit(BUNDLE.into())).expecting(GONE)],
        GONE,
    )
}

fn open_routine() -> Routine {
    routine(
        "chrome.open",
        vec![Step::new(StepAction::Launch(BUNDLE.into())).expecting(UP)],
        UP,
    )
}

fn ctx(id: &str) -> RunContext {
    RunContext::new(id, id, Tier::Reflex).with_app(BUNDLE)
}

fn run(r: &Rig, routine: &Routine) -> reflex_act::RunOutcome {
    r.exec.run_routine(
        routine,
        &SlotValues::new(),
        &ctx(routine.id.as_str()),
        &CancelToken::new(),
    )
}

fn prepare(
    e: &Executor,
    prep: &mut Preparation,
    app: &str,
    routine: Option<&Routine>,
) -> Result<Prepared, reflex_act::ExecError> {
    e.prepare(
        prep,
        PrepareFor {
            app: &AppId::from(app),
            routine,
            frame: None,
        },
    )
}

fn frame(verb: &str) -> VerbFrame {
    VerbFrame {
        verb: verb.into(),
        aliases: vec![],
        objects: vec![],
        required_slots: vec![],
        risk: RiskClass::Reversible,
    }
}

/// Waits for `cond`, at most 5 s: the watcher runs on its own thread.
fn eventually(cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cond()
}

/// Enough watcher rounds (it looks every 100 ms) for it to have acted had
/// it been going to. Used only to show that something did NOT happen.
fn several_watcher_rounds() {
    std::thread::sleep(Duration::from_millis(400));
}

#[test]
fn nothing_is_launched_in_advance_for_a_quit_close_or_hide() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("p"));
    let quit = quit_routine();
    assert!(matches!(
        prepare(&r.exec, &mut prep, "chrome", Some(&quit)),
        Err(reflex_act::ExecError::PrepareRefused(_))
    ));
    for verb in ["quit", "close", "hide", "close window"] {
        let f = frame(verb);
        let res = r.exec.prepare(
            &mut prep,
            PrepareFor {
                app: &AppId::from("chrome"),
                routine: None,
                frame: Some(&f),
            },
        );
        assert!(
            matches!(res, Err(reflex_act::ExecError::PrepareRefused(_))),
            "{verb}: {res:?}"
        );
        assert!(reflex_act::no_launch_reason(None, Some(&f)).is_some());
    }
    assert_eq!(r.apps.launches.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unused_launch_that_lands_after_release_is_undone() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("p"));
    assert_eq!(
        prepare(&r.exec, &mut prep, "chrome", None).unwrap(),
        Prepared::Launched
    );
    assert_eq!(r.exec.release(prep), vec![AppId::from("chrome")]);
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0, "nothing there yet");
    r.apps.land();
    assert!(eventually(|| !r.apps.up()), "quit when it landed");
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 1);
}

#[test]
fn a_launch_whose_call_failed_but_landed_is_undone() {
    let r = rig(Apps::new(true));
    let mut prep = Preparation::new(ctx("p"));
    assert!(prepare(&r.exec, &mut prep, "chrome", None).is_err());
    assert_eq!(r.exec.release(prep), vec![AppId::from("chrome")]);
    r.apps.land();
    assert!(eventually(|| !r.apps.up()));
}

/// The reported sequence: a launch prepared on a partial transcript is in
/// flight when the request commits to "quit chrome" (marked used, as the
/// app marked the routine's app). The quit finds nothing running and is
/// skipped; the launch lands after the run. It is quit when it lands.
#[test]
fn a_quit_neutralizes_a_launch_still_in_flight() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("q"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    prep.mark_used(&AppId::from(BUNDLE));
    let out = run(&r, &quit_routine());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(r.exec.release(prep).is_empty(), "used: release keeps it");
    r.apps.land();
    assert!(eventually(|| !r.apps.up()), "the in-flight launch was quit");
}

#[test]
fn an_app_that_comes_back_after_a_delivered_quit_is_quit_again() {
    let apps = Apps::new(false);
    apps.spawn(false, false);
    apps.reappear.store(true, Ordering::SeqCst);
    let r = rig(apps);
    let out = run(&r, &quit_routine());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    let step = &out.steps[0];
    assert_eq!(step.deliveries, 1);
    assert!(
        step.notes.iter().any(|n| n.contains("came back")),
        "{:?}",
        step.notes
    );
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 2);
    assert!(!r.apps.up());
}

#[test]
fn the_kill_switch_stops_the_settle_at_once() {
    let apps = Apps::new(false);
    apps.spawn(false, false);
    apps.reappear.store(true, Ordering::SeqCst);
    let r = rig(apps);
    *r.apps.stop_on_reappear.lock().unwrap() = Some(r.kill.clone());
    let out = run(&r, &quit_routine());
    assert!(matches!(out.status, RunStatus::Stopped), "{:?}", out.status);
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 1, "no second quit");
    assert!(r.apps.up());
}

#[test]
fn the_kill_switch_stops_the_watcher() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("p"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    let _ = r.exec.release(prep);
    r.kill.request_stop();
    r.apps.land();
    several_watcher_rounds();
    assert!(r.apps.up());
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0);
}

#[test]
fn a_user_opened_instance_during_the_watch_is_never_quit() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("p"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    let _ = r.exec.release(prep);
    let users = r.apps.user_opens();
    several_watcher_rounds();
    assert_eq!(r.apps.pids(), vec![users]);
    // Reflex's own launch lands next to it: only that one is quit.
    let ours = r.apps.land();
    assert!(eventually(|| r.apps.pids() == vec![users]), "{ours:?}");
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 1);
}

#[test]
fn a_launch_the_user_showed_is_theirs() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("p"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    // It lands before release, and the user shows it at once.
    let pid = r.apps.land()[0];
    r.apps
        .procs
        .lock()
        .unwrap()
        .iter_mut()
        .for_each(|p| p.hidden = false);
    let _ = r.exec.release(prep);
    several_watcher_rounds();
    assert_eq!(r.apps.pids(), vec![pid]);
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0);
}

/// A quit skipped because the app was not running; the user opens the app
/// right after the read. Nothing quits it directly: the quit goes through
/// the gate, which asks, and the user says no.
#[test]
fn a_skipped_quit_never_quits_a_user_launched_app_ungated() {
    let r = rig_with(Apps::new(false), Arc::new(AskAll), false, true);
    let out = run(&r, &quit_routine());
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0);
    assert!(r.apps.up(), "the user's app stays");
    assert!(r.confirmer.calls() >= 1, "the quit was gated");
    assert!(
        matches!(out.status, RunStatus::NotConfirmed),
        "{:?}",
        out.status
    );
}

#[test]
fn an_app_quit_moments_ago_is_not_prepared_again() {
    let apps = Apps::new(false);
    apps.spawn(false, false);
    let r = rig(apps);
    let out = run(&r, &quit_routine());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    let mut prep = Preparation::new(ctx("next"));
    assert!(matches!(
        prepare(&r.exec, &mut prep, "chrome", None),
        Err(reflex_act::ExecError::PrepareRefused(_))
    ));
    assert_eq!(r.apps.launches.load(Ordering::SeqCst), 0);
}

#[test]
fn a_launch_step_after_a_quit_cancels_the_undo() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("q"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    run(&r, &quit_routine());
    let _ = r.exec.release(prep);
    // The user asks for Chrome again: nothing undoes it.
    let out = run(&r, &open_routine());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    r.apps.land();
    several_watcher_rounds();
    assert_eq!(r.apps.pids().len(), 2);
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0);
}

#[test]
fn chrome_and_its_bundle_id_are_one_app() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("o"));
    assert_eq!(
        prepare(&r.exec, &mut prep, "chrome", None).unwrap(),
        Prepared::Launched
    );
    assert_eq!(
        prepare(&r.exec, &mut prep, BUNDLE, None).unwrap(),
        Prepared::AlreadyPrepared
    );
    assert_eq!(r.apps.launches.load(Ordering::SeqCst), 1);
    prep.mark_used(&AppId::from(BUNDLE));
    r.apps.land();
    assert!(r.exec.release(prep).is_empty(), "used under its bundle id");
    assert!(r.apps.up());
}

/// The request launched the app on purpose (an open routine whose app is
/// a slot, so nothing marked it used): its own preparation is not undone.
#[test]
fn a_launch_step_in_the_request_keeps_its_preparation() {
    let r = rig(Apps::new(false));
    let mut prep = Preparation::new(ctx("o"));
    prepare(&r.exec, &mut prep, "chrome", None).unwrap();
    let out = run(&r, &open_routine());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(r.exec.release(prep).is_empty());
    r.apps.land();
    several_watcher_rounds();
    assert_eq!(r.apps.quits.load(Ordering::SeqCst), 0);
}
