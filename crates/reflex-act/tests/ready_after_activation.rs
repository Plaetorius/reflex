//! After the engine brings an app forward, its first key waits until the
//! app takes input (in front, with a main window), polled with a cap; an
//! app already in front is not waited for. A key press that was the first
//! after such an activation and whose check timed out is sent once more,
//! only for a press (never typed text), a reversible routine and a step
//! not marked `always`. Scripted desk: no real app, no real input.

use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder,
    RouteSkip, RunContext, RunOutcome, RunStatus, SkipReason, StepStatus,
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
    /// Reads of the menu item, made with the app in front, that still show
    /// it disabled (the stale menu state an app keeps after a read made in
    /// the background). Counted in reads, not time, so a loaded machine
    /// sees the same sequence.
    stale_reads: Mutex<usize>,
    /// The item read disabled at the last read: a press on it is ignored.
    disabled_now: AtomicBool,
    /// Like the real app: a read made in the background leaves the menu
    /// items disabled for this long after it (zero: never).
    stale_after_background_read: Duration,
    stale_until: Mutex<Option<Instant>>,
    /// The menu item is not in the tree at all.
    menu_missing: AtomicBool,
    /// In the background the app shows its main window (it is running with
    /// a window open); in front it is ready `warmup` after activation.
    window_in_background: bool,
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
            stale_reads: Mutex::new(0),
            disabled_now: AtomicBool::new(false),
            stale_after_background_read: Duration::ZERO,
            stale_until: Mutex::new(None),
            menu_missing: AtomicBool::new(false),
            window_in_background: false,
        })
    }
    /// The app as measured live: its window takes input `warmup` after it
    /// comes forward, and a background read of its menus leaves them
    /// disabled for `stale` after the read.
    fn measured(warmup: Duration, stale: Duration) -> Arc<Self> {
        let mut d = Arc::into_inner(Desk::new(false, warmup)).unwrap();
        d.stale_after_background_read = stale;
        d.window_in_background = true;
        Arc::new(d)
    }
    fn in_front(&self) -> bool {
        *self.front.lock().unwrap() == APP
    }
    /// Reads the menu item's enabled state (one read).
    fn read_menu(&self) -> bool {
        let now = Instant::now();
        let mut until = self.stale_until.lock().unwrap();
        if !self.in_front() && !self.stale_after_background_read.is_zero() {
            *until = Some(now + self.stale_after_background_read);
        }
        let time_stale = until.is_some_and(|t| now < t);
        let count_stale = self.in_front() && {
            let mut n = self.stale_reads.lock().unwrap();
            let stale = *n > 0;
            *n = n.saturating_sub(1);
            stale
        };
        let disabled = time_stale || count_stale;
        self.disabled_now.store(disabled, Ordering::SeqCst);
        !disabled
    }
    /// A press on the item now is ignored.
    fn menu_ignores_press(&self) -> bool {
        self.disabled_now.load(Ordering::SeqCst)
            || self
                .stale_until
                .lock()
                .unwrap()
                .is_some_and(|t| Instant::now() < t)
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
            enabled: self.0.read_menu(),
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
                    children: if self.0.menu_missing.load(Ordering::SeqCst) {
                        vec![field, clock]
                    } else {
                        vec![field, clock, tomorrow]
                    },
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
                let stale = matches!(action, StepAction::AxPress(_)) && d.menu_ignores_press();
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
        let d = &self.0;
        Ok(Some(d.ready() || (d.window_in_background && !d.in_front())))
    }
}

fn run(desk: &Arc<Desk>, steps: Vec<Step>, reversible: bool) -> (RunOutcome, Duration) {
    run_routes(desk, vec![steps], None, reversible)
}

fn run_routes(
    desk: &Arc<Desk>,
    routes: Vec<Vec<Step>>,
    order: Option<Vec<usize>>,
    reversible: bool,
) -> (RunOutcome, Duration) {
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
        routes: routes
            .into_iter()
            .map(|steps| Route::Ui { steps })
            .collect(),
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
    let mut ctx = RunContext::new("r1", "next week", Tier::Reflex).with_app(APP);
    if let Some(order) = order {
        ctx = ctx.with_route_order(order);
    }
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
    // Disabled at the gate's read and the next few, then enabled.
    *desk.stale_reads.lock().unwrap() = STALE_READS;
    let (out, _) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert_eq!(press.status, StepStatus::Done, "{:?}", press.notes);
    assert_eq!(press.deliveries, 1, "pressed once, when enabled");
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 1);
    assert_eq!(*desk.stale_reads.lock().unwrap(), 0, "all read");
    assert!(
        press
            .notes
            .iter()
            .any(|n| n.contains("for the target to be enabled")),
        "{:?}",
        press.notes
    );
}

/// Reads that show the item disabled: more than the launch step makes, so
/// the press step's gate sees it disabled.
const STALE_READS: usize = 6;

#[test]
fn a_menu_item_that_stays_disabled_is_not_pressed() {
    let desk = Desk::new(false, Duration::ZERO);
    *desk.stale_reads.lock().unwrap() = usize::MAX;
    let (out, _) = run(&desk, vec![launch(), menu_tomorrow()], true);
    let press = &out.steps[1];
    assert!(
        press.notes.iter().any(|n| n.contains("stayed disabled")),
        "{:?}",
        press.notes
    );
    assert!(
        matches!(
            &press.status,
            StepStatus::Failed(ExecError::Act(ActError::Unsupported(_)))
        ),
        "{:?}",
        press.status
    );
    assert_eq!(press.deliveries, 0);
    assert_eq!(desk.keys_sent.load(Ordering::SeqCst), 0);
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

// ----- Route choice from the background, and falling back -----

fn shortcut() -> Step {
    Step::new(StepAction::Press("cmd+2".into())).expecting("window.title == \"Week 1\"")
}

/// Route 0: bring forward and press the shortcut. Route 1: bring forward
/// and press the menu item. The caller puts the menu route first, as the
/// matcher does today (an AX press sits on a faster rung than a key).
fn both_routes(desk: &Arc<Desk>) -> (RunOutcome, Duration) {
    run_routes(
        desk,
        vec![vec![launch(), shortcut()], vec![launch(), menu_tomorrow()]],
        Some(vec![1, 0]),
        true,
    )
}

fn route_used(out: &RunOutcome) -> usize {
    out.route.as_ref().map(|r| r.index).expect("a route ran")
}

#[test]
fn from_the_background_the_shortcut_route_goes_first_and_is_fast() {
    // As measured on Calendar: input 100 ms after activation, menu items
    // disabled for 1 s after a background read.
    let desk = Desk::measured(Duration::from_millis(100), Duration::from_millis(1000));
    let (out, took) = both_routes(&desk);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(route_used(&out), 0, "{:?}", out.notes);
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 1);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    eprintln!("background request with the shortcut route: {took:?}");
    assert!(took < Duration::from_millis(600), "{took:?}");
}

#[test]
fn in_front_the_given_order_is_kept() {
    let desk = Desk::new(true, Duration::ZERO);
    let (out, _) = both_routes(&desk);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(route_used(&out), 1);
}

#[test]
fn a_proven_route_keeps_its_place_from_the_background() {
    let desk = Desk::new(false, Duration::ZERO);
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
    .apps(Arc::new(Apps(desk.clone())))
    .quick(Arc::new(Front(desk.clone())))
    .config(ExecConfig {
        check_timeout: Duration::from_millis(250),
        ..ExecConfig::default()
    })
    .build();
    let mut routine = Routine {
        id: "calendar.next.week".into(),
        triggers: vec!["next week".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
        verb: None,
        reversible: true,
        routes: vec![
            Route::Ui {
                steps: vec![launch(), shortcut()],
            },
            Route::Ui {
                steps: vec![launch(), menu_tomorrow()],
            },
        ],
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
    routine.stats.routes.insert(
        "ui#1".into(),
        RouteStats {
            runs: 5,
            ok: 5,
            done_p50_ms: Some(150),
        },
    );
    let ctx = RunContext::new("r1", "next week", Tier::Reflex).with_app(APP);
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(route_used(&out), 1, "evidence beats the tie-break");
}

#[test]
fn a_menu_item_that_stays_disabled_falls_back_to_the_next_route() {
    let desk = Desk::new(true, Duration::ZERO);
    *desk.stale_reads.lock().unwrap() = usize::MAX;
    let (out, _) = both_routes(&desk);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(route_used(&out), 0);
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 1);
    assert_eq!(
        desk.keys_sent.load(Ordering::SeqCst),
        1,
        "the item was never pressed"
    );
    assert!(
        matches!(
            &out.skipped[..],
            [RouteSkip {
                index: 1,
                reason: SkipReason::Unusable(_),
                ..
            }]
        ),
        "{:?}",
        out.skipped
    );
}

#[test]
fn a_missing_menu_item_falls_back_to_the_next_route() {
    let desk = Desk::new(true, Duration::ZERO);
    desk.menu_missing.store(true, Ordering::SeqCst);
    let (out, _) = both_routes(&desk);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(route_used(&out), 0);
    assert_eq!(desk.weeks.load(Ordering::SeqCst), 1);
    assert!(
        matches!(
            &out.skipped[..],
            [RouteSkip {
                index: 1,
                reason: SkipReason::Unusable(_),
                ..
            }]
        ),
        "{:?}",
        out.skipped
    );
}

#[test]
fn a_missing_menu_item_on_the_last_route_still_fails_as_not_found() {
    let desk = Desk::new(true, Duration::ZERO);
    desk.menu_missing.store(true, Ordering::SeqCst);
    let (out, _) = run(&desk, vec![menu_tomorrow()], true);
    assert!(
        matches!(
            out.status,
            RunStatus::Failed(ExecError::Act(ActError::NotFound(_)))
        ),
        "{:?}",
        out.status
    );
}

#[test]
fn a_dry_run_reads_the_app_once() {
    // Calendar's tree is near the node limit (~0.75 s a read): a dry run
    // changes nothing, so the goal check and every step share one read.
    let desk = Desk::new(false, Duration::ZERO);
    let source: Arc<dyn AxSource> = Arc::new(Reader(desk.clone()));
    let exec = Executor::builder(
        Arc::new(Sink(desk.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::DryRun)
    .apps(Arc::new(Apps(desk.clone())))
    .quick(Arc::new(Front(desk.clone())))
    .build();
    let routine = Routine {
        id: "calendar.next.week".into(),
        triggers: vec!["next week".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some("window.title == \"Week 9\"".into()),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![launch(), menu_tomorrow(), next_week()],
        }],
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
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    assert!(matches!(out.status, RunStatus::DryRun), "{:?}", out.status);
    assert_eq!(out.steps.len(), 3);
    assert_eq!(desk.reads.load(Ordering::SeqCst), 1, "one read for the run");
    assert_eq!(desk.keys_sent.load(Ordering::SeqCst), 0);
    assert_eq!(desk.readiness_reads.load(Ordering::SeqCst), 0);
}
