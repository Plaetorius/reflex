//! Keys never reach an app other than the step's target. In drive mode the
//! target must be proven in front right before every key delivery and
//! every retry, whatever an earlier launch check proved; otherwise it is
//! activated once and, still not in front (or unknown), nothing is sent:
//! `ExecError::WrongAppInFront`. In memory: no real app, no posted event.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder,
    RunContext, RunOutcome, RunStatus, StepStatus,
};
use reflex_ax::{EventChecker, QuickCheck};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: &str = "obsidian";
const OTHER: &str = "t3code";

/// The desktop: which app is in front, what was sent to whom.
struct Desk {
    front: Mutex<String>,
    /// The app's window title: none before the launch, `Vault` after it,
    /// `Untitled` after a press that reached it.
    title: Mutex<Option<String>>,
    /// The front cannot be read (the quick check errs).
    front_unknown: AtomicBool,
    /// Another app takes the front right after the app comes forward
    /// (after the launch), or right after the first key press.
    steal_after_launch: AtomicBool,
    steal_after_press: AtomicBool,
    /// Activation brings the app back.
    activation_works: AtomicBool,
    activations: AtomicUsize,
    /// Every action the sink performed, with the app in front then.
    sent: Mutex<Vec<(StepAction, String)>>,
    senders: Mutex<Vec<Sender<AxEvent>>>,
}

impl Desk {
    fn new() -> Arc<Self> {
        Arc::new(Desk {
            front: Mutex::new(OTHER.into()),
            title: Mutex::new(None),
            front_unknown: AtomicBool::new(false),
            steal_after_launch: AtomicBool::new(false),
            steal_after_press: AtomicBool::new(false),
            activation_works: AtomicBool::new(false),
            activations: AtomicUsize::new(0),
            sent: Mutex::new(Vec::new()),
            senders: Mutex::new(Vec::new()),
        })
    }
    fn front(&self) -> String {
        self.front.lock().unwrap().clone()
    }
    fn set_front(&self, app: &str) {
        *self.front.lock().unwrap() = app.into();
    }
    fn keys_sent(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, _)| matches!(a, StepAction::Press(_) | StepAction::Type(_)))
            .map(|(_, front)| front.clone())
            .collect()
    }
}

/// Reads the app. Its tree claims the app is in front: a stale read (the
/// launch check's), so only the check at delivery can tell.
struct Reader(Arc<Desk>);

impl AxSource for Reader {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from(self.0.front().as_str()))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        Ok(AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(4242),
            frontmost: true,
            window_title: self.0.title.lock().unwrap().clone(),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                ..AxNode::default()
            },
        })
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        let (tx, rx) = channel();
        self.0.senders.lock().unwrap().push(tx);
        Ok(rx)
    }
}

/// The system's front process against the app's: the executor's check.
struct Front(Arc<Desk>);

impl QuickCheck for Front {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        match p {
            Predicate::Frontmost(x) => Some(if self.0.front_unknown.load(Ordering::SeqCst) {
                Err(AxError::Platform(
                    "the front process could not be read".into(),
                ))
            } else {
                Ok(x.as_str() == app.as_str() && self.0.front() == app.as_str())
            }),
            _ => None,
        }
    }
}

struct Sink(Arc<Desk>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        let d = &self.0;
        d.sent.lock().unwrap().push((action.clone(), d.front()));
        match action {
            StepAction::Launch(a) => {
                d.set_front(a);
                *d.title.lock().unwrap() = Some("Vault".into());
                if d.steal_after_launch.load(Ordering::SeqCst) {
                    // The launch check below still sees the app forward
                    // (the source's tree), then another app is in front.
                    d.set_front(OTHER);
                }
            }
            StepAction::Press(_) if d.steal_after_press.load(Ordering::SeqCst) => {
                d.set_front(OTHER);
            }
            StepAction::Press(_) => *d.title.lock().unwrap() = Some("Untitled".into()),
            _ => {}
        }
        Ok(())
    }
}

struct Apps(Arc<Desk>);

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
    fn activate(&self, app: &AppId) -> Result<(), ActError> {
        self.0.activations.fetch_add(1, Ordering::SeqCst);
        if self.0.activation_works.load(Ordering::SeqCst) {
            self.0.set_front(app.as_str());
            Ok(())
        } else {
            Err(ActError::Platform("it stayed in the back".into()))
        }
    }
}

fn exec(desk: &Arc<Desk>) -> Executor {
    let source: Arc<dyn AxSource> = Arc::new(Reader(desk.clone()));
    Executor::builder(
        Arc::new(Sink(desk.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Drive)
    .speed(SpeedMode::Fast)
    .recorder(Arc::new(MemoryRecorder::new()))
    .apps(Arc::new(Apps(desk.clone())))
    .quick(Arc::new(Front(desk.clone())))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(150),
        ..ExecConfig::default()
    })
    .build()
}

fn routine(steps: Vec<Step>) -> Routine {
    Routine {
        id: "new.note".into(),
        triggers: vec!["new note".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps }],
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

/// Launch, then cmd+n, whose check is `press_check`.
fn launch_then_press(desk: &Arc<Desk>, press_check: &str) -> RunOutcome {
    let steps = vec![
        Step::new(StepAction::Launch(APP.into())).expecting("window.title == Vault"),
        Step::new(StepAction::Press("cmd+n".into())).expecting(press_check),
    ];
    let ctx = RunContext::new("k1", "new note", Tier::Reflex).with_app(APP);
    exec(desk).run_routine(
        &routine(steps),
        &SlotValues::new(),
        &ctx,
        &CancelToken::new(),
    )
}

fn wrong_app(out: &RunOutcome) {
    let press = out.steps.last().unwrap();
    assert!(
        matches!(&press.status, StepStatus::Failed(ExecError::WrongAppInFront(a)) if a.as_str() == APP),
        "{:?} {:?}",
        press.status,
        press.notes
    );
    assert!(matches!(
        out.status,
        RunStatus::Failed(ExecError::WrongAppInFront(_))
    ));
    assert_eq!(reflex_act::outcome::of_step(press), "wrong_app_in_front");
    assert_eq!(
        out.request.as_ref().and_then(|r| r.outcome.as_deref()),
        Some(reflex_act::outcome::WRONG_APP_IN_FRONT)
    );
}

#[test]
fn another_app_in_front_after_the_launch_gets_no_keys() {
    let desk = Desk::new();
    desk.steal_after_launch.store(true, Ordering::SeqCst);
    let out = launch_then_press(&desk, "window.title == Untitled");
    wrong_app(&out);
    assert!(
        desk.keys_sent().is_empty(),
        "keys sent: {:?}",
        desk.keys_sent()
    );
    assert_eq!(desk.activations.load(Ordering::SeqCst), 1, "activated once");
    assert_eq!(out.steps[1].deliveries, 0);
}

#[test]
fn the_retry_sends_no_keys_once_another_app_is_in_front() {
    let desk = Desk::new();
    desk.steal_after_press.store(true, Ordering::SeqCst);
    // Never true: the check times out, the state is unchanged, the step
    // is retried once; by then another app is in front.
    let out = launch_then_press(&desk, "window.title == Never");
    wrong_app(&out);
    assert_eq!(
        desk.keys_sent(),
        vec![APP.to_owned()],
        "only the first press, to the app"
    );
    assert_eq!(out.steps[1].deliveries, 1);
    assert_eq!(desk.activations.load(Ordering::SeqCst), 1);
}

#[test]
fn an_unknown_front_gets_no_keys() {
    let desk = Desk::new();
    desk.front_unknown.store(true, Ordering::SeqCst);
    desk.activation_works.store(true, Ordering::SeqCst);
    let out = launch_then_press(&desk, "window.title == Untitled");
    wrong_app(&out);
    assert!(desk.keys_sent().is_empty());
}

#[test]
fn one_activation_that_brings_the_app_back_lets_the_keys_go_to_it() {
    let desk = Desk::new();
    desk.steal_after_launch.store(true, Ordering::SeqCst);
    desk.activation_works.store(true, Ordering::SeqCst);
    let out = launch_then_press(&desk, "window.title == Untitled");
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.steps[1].notes);
    assert_eq!(desk.keys_sent(), vec![APP.to_owned()]);
    assert_eq!(desk.activations.load(Ordering::SeqCst), 1);
}

#[test]
fn the_normal_path_is_unchanged() {
    let desk = Desk::new();
    let out = launch_then_press(&desk, "window.title == Untitled");
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.steps[1].notes);
    assert_eq!(
        desk.keys_sent(),
        vec![APP.to_owned()],
        "one press, to the app"
    );
    assert_eq!(desk.activations.load(Ordering::SeqCst), 0);
    assert_eq!(
        out.request.as_ref().and_then(|r| r.outcome.as_deref()),
        Some(reflex_act::outcome::DONE)
    );
}
