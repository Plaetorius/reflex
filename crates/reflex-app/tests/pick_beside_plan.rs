//! An unmatched request with step planning allowed: the routine pick and
//! the planner's start go out at the same time when the spend guard
//! allows both, and nothing the planner plans runs before the pick is
//! settled. A pick that would be offered cancels the planner; a spend
//! guard that does not allow both keeps the old order; a stop cancels
//! both. The headless fixture world, a fake picker and a fake planner: no
//! network, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::pick::RoutinePicker;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick};
use reflex_types::{
    CancelToken, Confirmer, ExecMode, Feedback, GateDecision, LlmUsage, Observer, PlanBackend,
    PlanError, PlanEvent, PlanRequest, PlanStep, Planner, RoutineId, Selector, StepAction,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Answers after `delay` (or when cancelled), and notes when.
struct SlowPicker {
    answer: RoutinePick,
    delay: Duration,
    answered: Mutex<Option<Instant>>,
    cancelled: Mutex<bool>,
}

impl RoutinePicker for SlowPicker {
    fn pick(
        &self,
        _: &str,
        _: &[RoutineOption],
        cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        let start = Instant::now();
        while start.elapsed() < self.delay {
            if cancel.is_cancelled() {
                *self.cancelled.lock().unwrap() = true;
                return Err(PickError::Llm(reflex_types::LlmError::Cancelled));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        *self.answered.lock().unwrap() = Some(Instant::now());
        Ok(self.answer.clone())
    }
}

fn picker(routine: Option<&str>, delay_ms: u64) -> Arc<SlowPicker> {
    Arc::new(SlowPicker {
        answer: RoutinePick {
            routine: routine.map(RoutineId::from),
            ..RoutinePick::default()
        },
        delay: Duration::from_millis(delay_ms),
        answered: Mutex::new(None),
        cancelled: Mutex::new(false),
    })
}

/// Plans one press of the fixture's mute at once; notes when it started,
/// when its step event came back, and what the session answered. With
/// `hold`, waits for its cancel instead of planning.
#[derive(Default)]
struct StepPlanner {
    hold: bool,
    app: Mutex<Option<reflex_types::AppId>>,
    started: Mutex<Option<Instant>>,
    returned: Mutex<Option<(Instant, Feedback)>>,
    cancelled: Mutex<bool>,
}

impl Planner for StepPlanner {
    fn backend(&self) -> PlanBackend {
        PlanBackend::Text
    }
    fn connect(&self, _: &CancelToken) -> Result<Duration, PlanError> {
        Ok(Duration::ZERO)
    }
    fn plan(
        &self,
        request: &PlanRequest,
        _: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        *self.started.lock().unwrap() = Some(Instant::now());
        *self.app.lock().unwrap() = request.app.clone();
        if self.hold {
            let start = Instant::now();
            while !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(5));
            }
            *self.cancelled.lock().unwrap() = cancel.is_cancelled();
            return Err(PlanError::Llm(reflex_types::LlmError::Cancelled));
        }
        let fb = on_event(PlanEvent::Step {
            step: PlanStep {
                action: StepAction::AxPress(Selector::id(fixture_app::ids::MUTE)),
                slots: Default::default(),
                expect: None,
                risk: None,
                via: None,
                check: None,
            },
            timing: Default::default(),
        });
        *self.returned.lock().unwrap() = Some((Instant::now(), fb.clone()));
        *self.cancelled.lock().unwrap() = cancel.is_cancelled();
        Ok(LlmUsage::default())
    }
}

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    kill: Arc<ManualKillSwitch>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(picker: Arc<SlowPicker>, planner: Arc<StepPlanner>, both_fit: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    let kill = Arc::new(ManualKillSwitch::new());
    parts.kill = kill.clone();
    parts.picker = Some(picker);
    parts.planner = Some(planner);
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    parts.parallel_spend = Some(Arc::new(move |_: &str, _: &[RoutineOption]| both_fit));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        world,
        kill,
        events,
    }
}

/// No trigger says this; the fixture's mute is a pick the rules offer.
const QUIET: &str = "make the fixture quiet";

#[test]
fn with_no_pick_the_planner_started_early_but_its_step_ran_only_after_the_pick() {
    let (pk, pl) = (picker(None, 300), Arc::new(StepPlanner::default()));
    let mut h = harness(pk.clone(), pl.clone(), true);
    h.session.handle(Input::Typed(QUIET.into()));
    let answered = pk.answered.lock().unwrap().expect("the pick answered");
    let started = pl.started.lock().unwrap().expect("the planner started");
    let (returned, fb) = pl.returned.lock().unwrap().clone().expect("a step event");
    assert!(started < answered, "the planner started beside the pick");
    assert!(returned >= answered, "its step waited for the pick");
    assert_ne!(fb, Feedback::Stop);
    assert!(!h.world.action_log().is_empty(), "the planned step ran");
    let t = h.session.last_timing().expect("timing");
    assert!(t.pick_ms.is_some() && t.first_byte_ms.is_some(), "{t:?}");
}

#[test]
fn a_pick_the_rules_offer_cancels_the_planner_and_runs_as_before() {
    let pl = Arc::new(StepPlanner {
        hold: true,
        ..StepPlanner::default()
    });
    let mut h = harness(picker(Some("fixture.mute"), 100), pl.clone(), true);
    h.session.handle(Input::Typed(QUIET.into()));
    assert!(pl.started.lock().unwrap().is_some(), "the planner started");
    assert!(*pl.cancelled.lock().unwrap(), "and was cancelled");
    let notices: Vec<String> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Notice(n) => Some(n.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notices.iter().any(|n| n == "Understood as: Mute Fixture"),
        "{notices:?}"
    );
    assert!(!h.world.action_log().is_empty(), "the routine ran");

    // A planner that plans at once: its step is never run.
    let pl = Arc::new(StepPlanner::default());
    let mut h = harness(picker(Some("fixture.mute"), 100), pl.clone(), true);
    h.session.handle(Input::Typed(QUIET.into()));
    let (_, fb) = pl.returned.lock().unwrap().clone().expect("a step event");
    assert_eq!(fb, Feedback::Stop, "zero planner steps delivered");
    assert_eq!(h.world.action_log().len(), 1, "only the routine's press");
}

#[test]
fn when_the_cap_does_not_allow_both_the_planner_waits_for_the_pick() {
    let (pk, pl) = (picker(None, 150), Arc::new(StepPlanner::default()));
    let mut h = harness(pk.clone(), pl.clone(), false);
    h.session.handle(Input::Typed(QUIET.into()));
    let answered = pk.answered.lock().unwrap().expect("the pick answered");
    let started = pl.started.lock().unwrap().expect("the planner started");
    assert!(started > answered, "one after the other");
    assert!(!h.world.action_log().is_empty());
}

#[test]
fn a_stop_cancels_the_pick_and_the_planner() {
    let pk = picker(None, 3000);
    let pl = Arc::new(StepPlanner {
        hold: true,
        ..StepPlanner::default()
    });
    let mut h = harness(pk.clone(), pl.clone(), true);
    let kill = h.kill.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        kill.request_stop();
    });
    let start = Instant::now();
    h.session.handle(Input::Typed(QUIET.into()));
    stopper.join().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert!(pl.started.lock().unwrap().is_some());
    assert!(*pl.cancelled.lock().unwrap(), "the planner was cancelled");
    std::thread::sleep(Duration::from_millis(50));
    assert!(*pk.cancelled.lock().unwrap(), "the pick was cancelled");
    assert!(pk.answered.lock().unwrap().is_none());
    assert!(h.world.action_log().is_empty(), "nothing ran");
}

/// The fixture's routines, with one more app installed.
struct WithApp(reflex_app::setup::FixtureLoader);

impl reflex_app::session::StoreLoader for WithApp {
    fn load(&self) -> Result<reflex_app::session::Loaded, String> {
        self.0.load()
    }
    fn store(&self) -> Option<Arc<dyn reflex_types::Store>> {
        self.0.store()
    }
    fn installed_apps(&self) -> Vec<reflex_store::InstalledApp> {
        let mut apps = self.0.installed_apps();
        apps.push(reflex_store::InstalledApp {
            name: "Zorb Notes".into(),
            bundle_id: "com.example.zorb".into(),
            path: "/Applications/Zorb Notes.app".into(),
        });
        apps.push(reflex_store::InstalledApp {
            name: "Quill".into(),
            bundle_id: "com.example.quill".into(),
            path: "/Applications/Quill.app".into(),
        });
        apps
    }
}

#[test]
fn a_plan_starts_in_the_allowed_app_the_request_names_first() {
    let run = |plan_apps: Vec<String>, request: &str| {
        let pl = Arc::new(StepPlanner::default());
        let world = Arc::new(FixtureWorld::new());
        let mut parts = fixture_parts(
            world,
            ExecMode::Drive,
            Arc::new(Yes),
            Arc::new(MemoryRecorder::new()),
        )
        .unwrap();
        parts.loader = Arc::new(WithApp(reflex_app::setup::FixtureLoader::new().unwrap()));
        parts.kill = Arc::new(ManualKillSwitch::new());
        parts.planner = Some(pl.clone());
        parts.plan_apps = plan_apps;
        let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
        s.handle(Input::Typed(request.into()));
        let app = pl.app.lock().unwrap().clone();
        app
    };
    let both = vec![
        fixture_app::BUNDLE_ID.to_owned(),
        "com.example.zorb".to_owned(),
    ];
    let first = "open zorb notes, then start a note saying hello";
    assert_eq!(
        run(both.clone(), first).as_ref().map(|a| a.as_str()),
        Some("com.example.zorb")
    );
    // Not allowed there: the app in front, as before.
    let front = run(vec![fixture_app::BUNDLE_ID.to_owned()], first);
    assert_ne!(front.as_ref().map(|a| a.as_str()), Some("com.example.zorb"));
    assert!(front.is_some());
    // An app off the list named first (inside a folder name) does not
    // hide the allowed app named after "in".
    assert_eq!(
        run(
            both,
            "open the Quill drafts folder on my desktop in zorb notes"
        )
        .as_ref()
        .map(|a| a.as_str()),
        Some("com.example.zorb")
    );
}

/// Plans nothing and ends on a goal it could not tell.
struct Unknown;

impl Planner for Unknown {
    fn backend(&self) -> PlanBackend {
        PlanBackend::Text
    }
    fn connect(&self, _: &CancelToken) -> Result<Duration, PlanError> {
        Ok(Duration::ZERO)
    }
    fn plan(
        &self,
        _: &PlanRequest,
        _: &dyn Observer,
        _: &CancelToken,
        _: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        Err(PlanError::GoalNotReached {
            steps: 1,
            replans: 0,
        })
    }
}

#[test]
fn a_goal_the_planner_could_not_tell_is_not_verified_not_missed() {
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world,
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.planner = Some(Arc::new(Unknown));
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    parts.plan_stats = Some(Arc::new(|| reflex_plan::PlanStats {
        goal_unknown: true,
        ..Default::default()
    }));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    let mut s = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    s.handle(Input::Typed(QUIET.into()));
    let last = events.lock().unwrap().iter().rev().find_map(|e| match e {
        UiEvent::Status(reflex_app::Status::Failed(f)) => Some(f.clone()),
        _ => None,
    });
    assert_eq!(
        last.as_deref(),
        Some(reflex_app::session::PLAN_NOT_VERIFIED),
        "{:?}",
        events.lock().unwrap()
    );
}

#[test]
fn the_provider_is_warmed_at_start_and_while_a_pick_runs_and_never_without_one() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = Arc::new(AtomicUsize::new(0));
    let warm = {
        let count = count.clone();
        Arc::new(move |_: &CancelToken| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Duration::ZERO)
        }) as reflex_app::fallback::Warm
    };
    let wait = |n: usize| {
        let start = Instant::now();
        while count.load(Ordering::SeqCst) < n && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        count.load(Ordering::SeqCst)
    };
    // No provider: nothing is warmed.
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world,
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    parts.warm = Some(warm.clone());
    let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
    s.warm();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // A provider: once at start, once more while the pick runs.
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world,
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.picker = Some(picker(None, 100));
    parts.planner = Some(Arc::new(StepPlanner::default()));
    parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    parts.warm = Some(warm);
    let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
    s.warm();
    assert_eq!(wait(1), 1);
    s.handle(Input::Typed(QUIET.into()));
    assert_eq!(wait(2), 2);
}
