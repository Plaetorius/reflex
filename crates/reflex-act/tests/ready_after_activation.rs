//! After the engine brings an app forward, its first key waits until the
//! app takes input (in front, with a main window), polled with a cap; an
//! app already in front is not waited for. A key press that was the first
//! after such an activation and whose check timed out is sent once more,
//! only for a press (never typed text), a reversible routine and a step
//! not marked `always`. Scripted desk: no real app, no real input.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunOutcome, StepStatus,
};
use reflex_ax::{EventChecker, QuickCheck};
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "calendar";

struct Desk {
    front: Mutex<String>,
    /// The app has a main window (takes input) from then on.
    ready_at: Mutex<Option<Instant>>,
    /// How long after coming forward the app is ready.
    warmup: Duration,
    /// The app drops the next key it gets even when ready.
    drop_next: AtomicBool,
    /// Keys the app acted on.
    weeks: AtomicUsize,
    keys_sent: AtomicUsize,
    readiness_reads: AtomicUsize,
    reads: AtomicUsize,
    senders: Mutex<Vec<Sender<AxEvent>>>,
    /// The menu item reads disabled (and ignores a press) until then: the
    /// stale menu state an app keeps for a while after a background read.
    menu_enabled_at: Mutex<Option<Instant>>,
}

impl Desk {
    fn new(in_front: bool, warmup: Duration) -> Arc<Self> {
        Arc::new(Desk {
            front: Mutex::new(if in_front { APP } else { "finder" }.into()),
            ready_at: Mutex::new(in_front.then(Instant::now)),
            warmup,
            drop_next: AtomicBool::new(false),
            weeks: AtomicUsize::new(0),
            keys_sent: AtomicUsize::new(0),
            readiness_reads: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            senders: Mutex::new(Vec::new()),
            menu_enabled_at: Mutex::new(None),
        })
    }
    fn menu_enabled(&self) -> bool {
        self.menu_enabled_at
            .lock()
            .unwrap()
            .is_none_or(|t| Instant::now() >= t)
    }
    fn ready(&self) -> bool {
        self.ready_at
            .lock()
            .unwrap()
            .is_some_and(|t| Instant::now() >= t)
    }
    fn come_forward(&self) {
        *self.front.lock().unwrap() = APP.into();
        let mut r = self.ready_at.lock().unwrap();
        if r.is_none() {
            *r = Some(Instant::now() + self.warmup);
        }
    }
}

struct Reader(Arc<Desk>);

impl AxSource for Reader {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(AppId::from(self.0.front.lock().unwrap().as_str()))
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        // A clock on screen: every read differs a little.
        let tick = self.0.reads.fetch_add(1, Ordering::SeqCst);
        let field = AxNode {
            role: "TextField".into(),
            title: Some("Search".into()),
            focused: true,
            enabled: true,
            ..AxNode::default()
        };
        let clock = AxNode {
            role: "StaticText".into(),
            value: Some(format!("{tick}")),
            enabled: true,
            ..AxNode::default()
        };
        // The menu item the menu route presses.
        let tomorrow = AxNode {
            role: "MenuItem".into(),
            title: Some("Tomorrow".into()),
            identifier: Some("tomorrow".into()),
            enabled: self.0.menu_enabled(),
            ..AxNode::default()
        };
        Ok(AxTree {
            app: app.clone(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(500),
            frontmost: *self.0.front.lock().unwrap() == APP,
            window_title: Some(format!("Week {}", self.0.weeks.load(Ordering::SeqCst))),
            root: AxNode {
                role: "Application".into(),
                enabled: true,
                children: vec![AxNode {
                    role: "Window".into(),
                    subrole: Some("AXStandardWindow".into()),
                    title: Some("Calendar".into()),
                    enabled: true,
                    children: vec![field, clock, tomorrow],
                    ..AxNode::default()
                }],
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

struct Front(Arc<Desk>);

impl QuickCheck for Front {
    fn quick_check(&self, app: &AppId, p: &Predicate) -> Option<Result<bool, AxError>> {
        match p {
            Predicate::Frontmost(x) => Some(Ok(
                x.as_str() == app.as_str() && *self.0.front.lock().unwrap() == app.as_str()
            )),
            _ => None,
        }
    }
}

/// The app drops a key while it has no main window, or when told to.
struct Sink(Arc<Desk>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        let d = &self.0;
        match action {
            StepAction::Launch(_) => d.come_forward(),
            StepAction::Press(_)
            | StepAction::Type(_)
            | StepAction::AxPress(_)
            | StepAction::Choose(_) => {
                d.keys_sent.fetch_add(1, Ordering::SeqCst);
                let stale = matches!(action, StepAction::AxPress(_)) && !d.menu_enabled();
                let dropped = !d.ready() || stale || d.drop_next.swap(false, Ordering::SeqCst);
                if !dropped {
                    d.weeks.fetch_add(1, Ordering::SeqCst);
                }
            }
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
    fn activate(&self, _: &AppId) -> Result<(), ActError> {
        self.0.come_forward();
        Ok(())
    }
    fn has_main_window(&self, _: &AppId) -> Result<Option<bool>, ActError> {
        self.0.readiness_reads.fetch_add(1, Ordering::SeqCst);
        Ok(Some(self.0.ready()))
    }
}

fn run(desk: &Arc<Desk>, steps: Vec<Step>, reversible: bool) -> (RunOutcome, Duration) {
    let source: Arc<dyn AxSource> = Arc::new(Reader(desk.clone()));
    let exec = Executor::builder(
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
        check_timeout: Duration::from_millis(250),
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "calendar.next.week".into(),
        triggers: vec!["next week".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
        verb: None,
        reversible,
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
    };
    let ctx = RunContext::new("r1", "next week", Tier::Reflex).with_app(APP);
    let t = Instant::now();
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    (out, t.elapsed())
}

fn launch() -> Step {
    Step::new(StepAction::Launch(APP.into())).expecting(&format!("frontmost({APP})"))
}

fn next_week() -> Step {
    Step::new(StepAction::Press("right".into())).expecting("window.title == \"Week 1\"")
}

fn resent(out: &RunOutcome) -> bool {
    out.steps
        .iter()
        .flat_map(|s| &s.notes)
        .any(|n| n.contains("sending it once more"))
}

#[test]
fn the_first_key_after_an_activation_waits_until_the_app_takes_input() {
    let desk = Desk::new(false, Duration::from_millis(120));
    let (out, took) = run(&desk, vec![launch(), next_week()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(desk.keys_sent.load(Ordering::SeqCst), 1, "no key was lost");
    assert_eq!(press.deliveries, 1);
    assert!(desk.readiness_reads.load(Ordering::SeqCst) > 1, "polled");
    assert!(
        press.notes.iter().any(|n| n.contains("waited for the app")),
        "{:?}",
        press.notes
    );
    assert!(took >= Duration::from_millis(120), "{took:?}");
    assert!(took < Duration::from_millis(1000), "{took:?}");
}

#[test]
fn an_app_already_in_front_is_not_waited_for() {
    let desk = Desk::new(true, Duration::ZERO);
    let (out, _) = run(&desk, vec![next_week()], true);
    assert_eq!(
        out.steps[0].status,
        StepStatus::Done,
        "{:?}",
        out.steps[0].notes
    );
    // One read at the start of every run (its main-window check), none
    // before the key.
    assert_eq!(
        desk.readiness_reads.load(Ordering::SeqCst),
        1,
        "no readiness wait"
    );
    assert!(!out.steps[0]
        .notes
        .iter()
        .any(|n| n.contains("waited for the app")));
}

#[test]
fn an_app_never_seen_ready_is_waited_for_at_most_the_cap() {
    let desk = Desk::new(false, Duration::from_secs(30));
    let (out, took) = run(&desk, vec![launch(), next_week()], true);
    assert!(out.steps[1]
        .notes
        .iter()
        .any(|n| n.contains("not seen ready")));
    assert!(took < Duration::from_millis(2500), "{took:?}");
}

#[test]
fn a_first_key_lost_after_an_activation_is_sent_once_more() {
    let desk = Desk::new(false, Duration::ZERO);
    desk.drop_next.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, vec![launch(), next_week()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.deliveries, 2);
    assert_eq!(press.record.retries, 1);
    assert!(resent(&out));
}

/// The first key after the launch is dropped; the step is not resent.
fn not_resent(steps: Vec<Step>, reversible: bool) {
    let desk = Desk::new(false, Duration::ZERO);
    desk.drop_next.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, steps, reversible);
    let last = out.steps.last().unwrap();
    assert!(
        matches!(last.status, StepStatus::CheckFailed { .. }),
        "{:?} {:?}",
        last.status,
        last.notes
    );
    assert_eq!(last.deliveries, 1, "{:?}", last.notes);
    assert!(!resent(&out));
}

#[test]
fn typed_text_is_never_sent_twice() {
    let typing = Step::new(StepAction::Type("x".into())).expecting("window.title == \"Week 1\"");
    not_resent(vec![launch(), typing], true);
}

#[test]
fn an_irreversible_routine_is_not_resent() {
    not_resent(vec![launch(), next_week()], false);
}

#[test]
fn an_always_step_is_not_resent() {
    not_resent(vec![launch(), next_week().always()], true);
}

#[test]
fn a_key_with_no_activation_before_it_is_not_resent_for_this_reason() {
    let desk = Desk::new(true, Duration::ZERO);
    desk.drop_next.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, vec![next_week()], true);
    assert!(matches!(
        out.steps[0].status,
        StepStatus::CheckFailed { .. }
    ));
    assert_eq!(out.steps[0].deliveries, 1);
    assert!(!resent(&out));
}

fn menu_tomorrow() -> Step {
    Step::new(StepAction::AxPress(Selector::id("tomorrow"))).expecting("window.title == \"Week 1\"")
}

#[test]
fn a_menu_press_after_an_activation_waits_until_the_app_takes_input() {
    let desk = Desk::new(false, Duration::from_millis(120));
    let (out, _) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.deliveries, 1, "not lost");
    assert!(
        press.notes.iter().any(|n| n.contains("waited for the app")),
        "{:?}",
        press.notes
    );
}

#[test]
fn a_first_menu_press_lost_after_an_activation_is_sent_once_more() {
    let desk = Desk::new(false, Duration::ZERO);
    desk.drop_next.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.deliveries, 2);
    assert!(resent(&out));
}

#[test]
fn a_menu_press_is_not_resent_for_an_irreversible_routine_or_an_always_step() {
    not_resent(vec![launch(), menu_tomorrow()], false);
    not_resent(vec![launch(), menu_tomorrow().always()], true);
}

#[test]
fn a_menu_press_with_no_activation_before_it_is_not_resent_for_this_reason() {
    let desk = Desk::new(true, Duration::ZERO);
    desk.drop_next.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, vec![menu_tomorrow()], true);
    assert!(matches!(
        out.steps[0].status,
        StepStatus::CheckFailed { .. }
    ));
    assert_eq!(out.steps[0].deliveries, 1);
    assert!(!resent(&out));
}

#[test]
fn a_menu_item_still_disabled_after_an_activation_is_pressed_once_it_is_enabled() {
    let desk = Desk::new(false, Duration::ZERO);
    *desk.menu_enabled_at.lock().unwrap() = Some(Instant::now() + Duration::from_millis(300));
    let (out, took) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.deliveries, 1, "pressed once, when enabled");
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 1);
    assert!(
        press
            .notes
            .iter()
            .any(|n| n.contains("for the target to be enabled")),
        "{:?}",
        press.notes
    );
    assert!(took >= Duration::from_millis(300), "{took:?}");
    assert!(took < Duration::from_millis(1000), "{took:?}");
}

#[test]
fn a_menu_item_that_stays_disabled_is_waited_for_at_most_the_cap() {
    let desk = Desk::new(false, Duration::ZERO);
    *desk.menu_enabled_at.lock().unwrap() = Some(Instant::now() + Duration::from_secs(30));
    let (out, took) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert!(
        press.notes.iter().any(|n| n.contains("stayed disabled")),
        "{:?}",
        press.notes
    );
    assert_ne!(press.status, StepStatus::Done);
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 0);
    assert!(took < Duration::from_millis(2500), "{took:?}");
}

#[test]
fn an_enabled_menu_item_is_not_waited_for() {
    let desk = Desk::new(true, Duration::ZERO);
    let (out, _) = run(&desk, vec![menu_tomorrow()], true);
    assert_eq!(out.steps[0].status, StepStatus::Done);
    assert!(!out.steps[0]
        .notes
        .iter()
        .any(|n| n.contains("enabled") || n.contains("disabled")));
}
