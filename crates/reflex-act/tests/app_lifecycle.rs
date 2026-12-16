//! Hidden launches that land late, and quits (a real-use bug: "quit chrome"
//! reported done, and Chrome came back seconds later). With a fake app
//! control whose launches complete after a delay, as a cold start does:
//!
//! - nothing is launched in advance for a quit, close or hide;
//! - a prepared launch that is not used is undone, also when it lands
//!   after the request ended or after its launch call returned an error;
//! - a quit neutralizes a launch of the app still in flight, and the app
//!   must stay gone for a settle before the step is done;
//! - an app quit moments ago is not prepared again; a launch step of the
//!   app cancels the undo;
//! - `chrome` and `com.google.Chrome` are one app.
//!
//! Nothing here starts or quits a real app.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, Preparation, PrepareFor,
    Prepared, RunContext, RunStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BUNDLE: &str = "com.google.Chrome";

/// Apps by bundle id. A launch lands `delay` after it is asked for; with
/// `fail_launch` the call itself reports an error (LaunchServices did not
/// answer in time) but the launch still lands.
struct Apps {
    running: Mutex<HashSet<String>>,
    delay: Duration,
    fail_launch: bool,
    launches: AtomicUsize,
    quits: AtomicUsize,
}

impl Apps {
    fn new(delay: Duration, fail_launch: bool) -> Arc<Self> {
        Arc::new(Apps {
            running: Mutex::new(HashSet::new()),
            delay,
            fail_launch,
            launches: AtomicUsize::new(0),
            quits: AtomicUsize::new(0),
        })
    }
    fn key(app: &AppId) -> String {
        match app.as_str().to_lowercase().as_str() {
            "chrome" | "google chrome" => BUNDLE.to_lowercase(),
            other => other.to_owned(),
        }
    }
    fn up(&self) -> bool {
        self.running
            .lock()
            .unwrap()
            .contains(&BUNDLE.to_lowercase())
    }
    fn start(self: &Arc<Self>, app: &AppId) {
        self.launches.fetch_add(1, Ordering::SeqCst);
        let me = self.clone();
        let key = Self::key(app);
        let delay = self.delay;
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            me.running.lock().unwrap().insert(key);
        });
    }
}

/// The control the executor holds.
struct Control(Arc<Apps>);

impl AppControl for Control {
    fn is_running(&self, app: &AppId) -> Result<bool, ActError> {
        Ok(self.0.running.lock().unwrap().contains(&Apps::key(app)))
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.0.start(app);
        if self.0.fail_launch {
            return Err(ActError::Platform(
                "LaunchServices did not answer in time".into(),
            ));
        }
        Ok(())
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        self.0.quits.fetch_add(1, Ordering::SeqCst);
        self.0.running.lock().unwrap().remove(&Apps::key(app));
        Ok(())
    }
    fn bundle_id(&self, app: &AppId) -> Option<String> {
        Some(match Apps::key(app).as_str() {
            "com.google.chrome" => BUNDLE.to_owned(),
            other => other.to_owned(),
        })
    }
}

/// Launch and quit steps through the same fake.
struct Sink(Arc<Apps>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        match action {
            StepAction::Launch(a) => {
                if !self
                    .0
                    .running
                    .lock()
                    .unwrap()
                    .contains(&Apps::key(&a.as_str().into()))
                {
                    self.0.start(&a.as_str().into());
                }
                Ok(())
            }
            StepAction::Quit(a) => Control(self.0.clone()).quit(&a.as_str().into()),
            _ => Ok(()),
        }
    }
}

/// Knows only which apps run.
struct Procs(Arc<Apps>);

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
        Ok(self.0.running.lock().unwrap().contains(&Apps::key(app)))
    }
}

fn exec(apps: &Arc<Apps>, check_timeout: Duration) -> Executor {
    let source: Arc<Procs> = Arc::new(Procs(apps.clone()));
    Executor::builder(
        Arc::new(Sink(apps.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .apps(Arc::new(Control(apps.clone())))
    .config(ExecConfig {
        check_timeout,
        ..ExecConfig::default()
    })
    .build()
}

fn routine(id: &str, steps: Vec<Step>, goal: Option<&str>) -> Routine {
    Routine {
        id: id.into(),
        triggers: vec![id.into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: goal.map(str::to_owned),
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

fn quit_routine() -> Routine {
    routine(
        "chrome.quit",
        vec![Step::new(StepAction::Quit(BUNDLE.into()))
            .expecting(r#"!running("com.google.Chrome")"#)],
        Some(r#"!running("com.google.Chrome")"#),
    )
}

fn open_routine() -> Routine {
    routine(
        "chrome.open",
        vec![Step::new(StepAction::Launch(BUNDLE.into()))
            .expecting(r#"running("com.google.Chrome")"#)],
        Some(r#"running("com.google.Chrome")"#),
    )
}

fn ctx(id: &str) -> RunContext {
    RunContext::new(id, id, Tier::Reflex).with_app(BUNDLE)
}

fn prepare(
    e: &Executor,
    prep: &mut Preparation,
    app: &str,
    r: Option<&Routine>,
) -> Result<Prepared, reflex_act::ExecError> {
    e.prepare(
        prep,
        PrepareFor {
            app: &AppId::from(app),
            routine: r,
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

fn settle(d: u64) {
    std::thread::sleep(Duration::from_millis(d));
}

#[test]
fn nothing_is_launched_in_advance_for_a_quit_close_or_hide() {
    let apps = Apps::new(Duration::ZERO, false);
    let e = exec(&apps, Duration::from_millis(200));
    let mut prep = Preparation::new(ctx("p"));
    let quit = quit_routine();
    assert!(matches!(
        prepare(&e, &mut prep, "chrome", Some(&quit)),
        Err(reflex_act::ExecError::PrepareRefused(_))
    ));
    for verb in ["quit", "close", "hide", "close window"] {
        let f = frame(verb);
        let r = e.prepare(
            &mut prep,
            PrepareFor {
                app: &AppId::from("chrome"),
                routine: None,
                frame: Some(&f),
            },
        );
        assert!(
            matches!(r, Err(reflex_act::ExecError::PrepareRefused(_))),
            "{verb}: {r:?}"
        );
    }
    assert_eq!(apps.launches.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unused_launch_that_lands_after_release_is_undone() {
    let apps = Apps::new(Duration::from_millis(300), false);
    let e = exec(&apps, Duration::from_millis(200));
    let mut prep = Preparation::new(ctx("p"));
    assert_eq!(
        prepare(&e, &mut prep, "chrome", None).unwrap(),
        Prepared::Launched
    );
    assert!(!apps.up(), "still in flight");
    assert_eq!(e.release(prep), vec![AppId::from("chrome")]);
    settle(700);
    assert!(!apps.up(), "the late launch was quit when it landed");
    assert!(apps.quits.load(Ordering::SeqCst) >= 1);
}

#[test]
fn a_launch_whose_call_failed_but_landed_is_undone() {
    let apps = Apps::new(Duration::from_millis(200), true);
    let e = exec(&apps, Duration::from_millis(200));
    let mut prep = Preparation::new(ctx("p"));
    assert!(prepare(&e, &mut prep, "chrome", None).is_err());
    assert_eq!(e.release(prep), vec![AppId::from("chrome")]);
    settle(600);
    assert!(!apps.up());
}

/// The reported sequence: a launch prepared on a partial transcript is in
/// flight when the request commits to "quit chrome" (marked used, as the
/// app marks the routine's app). The quit finds nothing running; the
/// launch lands after the run. It must be quit when it lands.
#[test]
fn a_quit_neutralizes_a_launch_still_in_flight() {
    let apps = Apps::new(Duration::from_millis(500), false);
    let e = exec(&apps, Duration::from_millis(200));
    let mut prep = Preparation::new(ctx("q"));
    assert_eq!(
        prepare(&e, &mut prep, "chrome", None).unwrap(),
        Prepared::Launched
    );
    prep.mark_used(&AppId::from(BUNDLE));
    let out = e.run_routine(
        &quit_routine(),
        &SlotValues::new(),
        &ctx("q"),
        &CancelToken::new(),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(e.release(prep).is_empty(), "used: release keeps it");
    settle(900);
    assert!(!apps.up(), "the in-flight launch was quit when it landed");
}

#[test]
fn an_app_that_comes_back_within_the_settle_is_quit_again() {
    let apps = Apps::new(Duration::from_millis(80), false);
    let e = exec(&apps, Duration::from_millis(400));
    let mut prep = Preparation::new(ctx("q"));
    prepare(&e, &mut prep, "chrome", None).unwrap();
    let out = e.run_routine(
        &quit_routine(),
        &SlotValues::new(),
        &ctx("q"),
        &CancelToken::new(),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    // Whichever sees the landing first quits it: the settle or the
    // watcher of the in-flight launch.
    assert!(
        out.steps[0]
            .notes
            .iter()
            .any(|n| n.contains("came back") || n.contains("in flight")),
        "{:?}",
        out.steps[0].notes
    );
    assert!(apps.quits.load(Ordering::SeqCst) >= 1);
    assert!(!apps.up());
}

#[test]
fn an_app_quit_moments_ago_is_not_prepared_again() {
    let apps = Apps::new(Duration::ZERO, false);
    apps.running.lock().unwrap().insert(BUNDLE.to_lowercase());
    let e = exec(&apps, Duration::from_millis(100));
    let out = e.run_routine(
        &quit_routine(),
        &SlotValues::new(),
        &ctx("q"),
        &CancelToken::new(),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    let mut prep = Preparation::new(ctx("next"));
    assert!(matches!(
        prepare(&e, &mut prep, "chrome", None),
        Err(reflex_act::ExecError::PrepareRefused(_))
    ));
    assert_eq!(apps.launches.load(Ordering::SeqCst), 0);
}

#[test]
fn a_launch_step_after_a_quit_cancels_the_undo() {
    let apps = Apps::new(Duration::from_millis(300), false);
    let e = exec(&apps, Duration::from_millis(500));
    let mut prep = Preparation::new(ctx("q"));
    prepare(&e, &mut prep, "chrome", None).unwrap();
    e.run_routine(
        &quit_routine(),
        &SlotValues::new(),
        &ctx("q"),
        &CancelToken::new(),
    );
    let _ = e.release(prep);
    // The user asks for Chrome again: it must stay.
    let out = e.run_routine(
        &open_routine(),
        &SlotValues::new(),
        &ctx("o"),
        &CancelToken::new(),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    settle(600);
    assert!(apps.up(), "the wanted launch stays");
}

#[test]
fn chrome_and_its_bundle_id_are_one_app() {
    let apps = Apps::new(Duration::from_millis(50), false);
    let e = exec(&apps, Duration::from_millis(200));
    let mut prep = Preparation::new(ctx("o"));
    assert_eq!(
        prepare(&e, &mut prep, "chrome", None).unwrap(),
        Prepared::Launched
    );
    assert_eq!(
        prepare(&e, &mut prep, BUNDLE, None).unwrap(),
        Prepared::AlreadyPrepared
    );
    assert_eq!(apps.launches.load(Ordering::SeqCst), 1);
    prep.mark_used(&AppId::from(BUNDLE));
    settle(100);
    assert!(e.release(prep).is_empty(), "used under its bundle id");
    assert!(apps.up());
}

/// The request launched the app on purpose (an open routine whose app is
/// a slot, so nothing marked it used): its own preparation is not undone.
#[test]
fn a_launch_step_in_the_request_keeps_its_preparation() {
    let apps = Apps::new(Duration::from_millis(20), false);
    let e = exec(&apps, Duration::from_millis(300));
    let mut prep = Preparation::new(ctx("o"));
    prepare(&e, &mut prep, "chrome", None).unwrap();
    let out = e.run_routine(
        &open_routine(),
        &SlotValues::new(),
        &ctx("o"),
        &CancelToken::new(),
    );
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert!(e.release(prep).is_empty());
    settle(200);
    assert!(apps.up());
}
