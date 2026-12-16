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
const BODY: &str = "Body";
const DELETE: &str = "Delete note";

/// The desktop: which app is in front, what was sent to whom.
struct Desk {
    front: Mutex<String>,
    /// The app's window title: none before the launch, `Vault` after it,
    /// `Untitled` after a press that reached it.
    title: Mutex<Option<String>>,
    /// The app shows a window on this Space.
    window: AtomicBool,
    /// The title of the element with keyboard focus.
    focus: Mutex<&'static str>,
    /// Where focus lands when the app is activated again, if it moves.
    focus_on_activation: Mutex<Option<&'static str>>,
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
            window: AtomicBool::new(true),
            focus: Mutex::new(BODY),
            focus_on_activation: Mutex::new(None),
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
                children: if self.0.window.load(Ordering::SeqCst) {
                    vec![window(*self.0.focus.lock().unwrap())]
                } else {
                    vec![]
                },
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

/// A note window: a text area and a button, one of them focused.
fn window(focus: &str) -> AxNode {
    let el = |role: &str, title: &str| AxNode {
        role: role.into(),
        title: Some(title.into()),
        enabled: true,
        focused: focus == title,
        ..AxNode::default()
    };
    AxNode {
        role: "Window".into(),
        subrole: Some("AXStandardWindow".into()),
        title: Some("Vault".into()),
        enabled: true,
        children: vec![el("TextArea", BODY), el("Button", DELETE)],
        ..AxNode::default()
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
            if let Some(f) = *self.0.focus_on_activation.lock().unwrap() {
                *self.0.focus.lock().unwrap() = f;
            }
            Ok(())
        } else {
            Err(ActError::Platform("it stayed in the back".into()))
        }
    }
}

fn exec(desk: &Arc<Desk>) -> Executor {
    exec_with(desk, Arc::new(AutoConfirmer::yes()))
}

fn exec_with(desk: &Arc<Desk>, confirmer: Arc<AutoConfirmer>) -> Executor {
    let source: Arc<dyn AxSource> = Arc::new(Reader(desk.clone()));
    Executor::builder(
        Arc::new(Sink(desk.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        confirmer,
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
    launch_then(&exec(desk), StepAction::Press("cmd+n".into()), press_check)
}

/// Launch, then `action`, whose check is `check`.
fn launch_then(exec: &Executor, action: StepAction, check: &str) -> RunOutcome {
    let steps = vec![
        Step::new(StepAction::Launch(APP.into())).expecting("window.title == Vault"),
        Step::new(action).expecting(check),
    ];
    let ctx = RunContext::new("k1", "new note", Tier::Reflex).with_app(APP);
    exec.run_routine(
        &routine(steps),
        &SlotValues::new(),
        &ctx,
        &CancelToken::new(),
    )
}

fn wrong_app(out: &RunOutcome) {
    let press = out.steps.last().unwrap();
    assert!(
        // Refused before any key: at the gate (the front, judged without
        // the tree, is another app) or right before delivery.
        matches!(&press.status, StepStatus::Failed(ExecError::WrongAppInFront(a) | ExecError::NotFrontmost(a)) if a.as_str() == APP),
        "{:?} {:?}",
        press.status,
        press.notes
    );
    assert!(matches!(
        out.status,
        RunStatus::Failed(ExecError::WrongAppInFront(_) | ExecError::NotFrontmost(_))
    ));
    assert!(!out.escalate, "a wrong-app failure never escalates");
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
    // Never true: the check times out with the state unchanged. A key
    // press is never sent twice (D17 amended: a late press would apply
    // twice), so no second key goes anywhere, to the app or another.
    let out = launch_then_press(&desk, "window.title == Never");
    let press = &out.steps[1];
    assert!(
        matches!(press.status, StepStatus::CheckFailed { .. }),
        "{:?} {:?}",
        press.status,
        press.notes
    );
    assert!(
        press.notes.iter().any(|n| n.contains("not sent twice")),
        "{:?}",
        press.notes
    );
    assert_eq!(
        desk.keys_sent(),
        vec![APP.to_owned()],
        "only the first press, to the app"
    );
    assert_eq!(press.deliveries, 1);
    assert_eq!(
        desk.activations.load(Ordering::SeqCst),
        0,
        "no retry, so no activation for one"
    );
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

#[test]
fn an_activation_that_moves_focus_runs_the_gate_again_and_a_refusal_sends_nothing() {
    let desk = Desk::new();
    desk.steal_after_launch.store(true, Ordering::SeqCst);
    desk.activation_works.store(true, Ordering::SeqCst);
    *desk.focus_on_activation.lock().unwrap() = Some(DELETE);
    let confirmer = Arc::new(AutoConfirmer::no());
    let e = exec_with(&desk, confirmer.clone());
    let out = launch_then(
        &e,
        StepAction::Press("space".into()),
        "window.title == Untitled",
    );
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::NotConfirmed, "{:?}", press.notes);
    assert_eq!(press.regates, 1, "the gate ran again on the new focus");
    assert_eq!(confirmer.calls(), 1, "asked about the new target");
    assert!(desk.keys_sent().is_empty(), "nothing under the old verdict");
}

#[test]
fn an_activation_that_moves_focus_sends_only_after_the_new_confirmation() {
    let desk = Desk::new();
    desk.steal_after_launch.store(true, Ordering::SeqCst);
    desk.activation_works.store(true, Ordering::SeqCst);
    *desk.focus_on_activation.lock().unwrap() = Some(DELETE);
    let confirmer = Arc::new(AutoConfirmer::yes());
    let e = exec_with(&desk, confirmer.clone());
    let out = launch_then(
        &e,
        StepAction::Press("space".into()),
        "window.title == Untitled",
    );
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.regates, 1);
    assert_eq!(confirmer.calls(), 1);
    assert!(press.record.confirmation.is_some());
    assert_eq!(desk.keys_sent(), vec![APP.to_owned()]);
}

#[test]
fn a_retry_after_an_activation_that_moved_focus_is_not_sent() {
    let desk = Desk::new();
    desk.steal_after_press.store(true, Ordering::SeqCst);
    desk.activation_works.store(true, Ordering::SeqCst);
    *desk.focus_on_activation.lock().unwrap() = Some(DELETE);
    let out = launch_then_press(&desk, "window.title == Never");
    let press = &out.steps[1];
    assert!(
        matches!(press.status, StepStatus::CheckFailed { .. }),
        "{:?} {:?}",
        press.status,
        press.notes
    );
    assert_eq!(
        desk.keys_sent(),
        vec![APP.to_owned()],
        "the first press only"
    );
    assert_eq!(press.deliveries, 1);
    assert!(
        press.notes.iter().any(|n| n.contains("not sent twice")),
        "{:?}",
        press.notes
    );
}

/// Launch, then `action`, with no window on this Space.
fn windowless(action: StepAction) -> (Arc<Desk>, RunOutcome) {
    let desk = Desk::new();
    desk.window.store(false, Ordering::SeqCst);
    let out = launch_then(&exec(&desk), action, "window.title == Untitled");
    (desk, out)
}

#[test]
fn typing_with_no_window_sends_nothing() {
    let (desk, out) = windowless(StepAction::Type("hello".into()));
    assert_eq!(
        out.steps[1].status,
        StepStatus::Failed(ExecError::NoWindow(AppId::from(APP)))
    );
    assert!(desk.keys_sent().is_empty());
    assert_eq!(
        out.request.as_ref().and_then(|r| r.outcome.as_deref()),
        Some(reflex_act::outcome::NO_WINDOW)
    );
    assert!(!out.escalate);
}

#[test]
fn an_unmodified_key_with_no_window_sends_nothing() {
    let (desk, out) = windowless(StepAction::Press("return".into()));
    assert_eq!(
        out.steps[1].status,
        StepStatus::Failed(ExecError::NoWindow(AppId::from(APP)))
    );
    assert!(desk.keys_sent().is_empty());
}

#[test]
fn a_shortcut_needs_no_window() {
    let (desk, out) = windowless(StepAction::Press("cmd+n".into()));
    assert_eq!(
        out.steps[1].status,
        StepStatus::Done,
        "{:?}",
        out.steps[1].notes
    );
    assert_eq!(desk.keys_sent(), vec![APP.to_owned()]);
}
