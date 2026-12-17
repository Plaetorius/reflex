//! The retry rule (D17, amended): a step whose check timed out on an
//! unchanged state is sent again only when a late copy of it, landing at
//! any later point of the run, cannot change the end state: a launch, a
//! focus followed only by typing, a set as the route's last step. Anything
//! else (an open, typed text, a toggle, a relative key, a set or focus
//! before other steps) may only be late: it is not sent again, the check
//! is waited for once more, and the step fails if the input still has not
//! landed. A run in which a check timed out reads its goal once more after
//! a settle before it reports success. On the in-memory fixture world; a sink holds the first input of
//! the picked kind and applies it only when the test says so, as a busy app
//! would.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunOutcome, RunStatus,
    StepOutcome, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_millis(150);

/// Forwards every input to the world except the first `pick` selects:
/// that one is acknowledged and held until [`Hold::release`].
struct Hold {
    world: Arc<FixtureWorld>,
    pick: fn(&StepAction) -> bool,
    held: Mutex<Option<StepAction>>,
    used: Mutex<bool>,
}

impl Hold {
    fn release(&self) {
        if let Some(a) = self.held.lock().unwrap().take() {
            self.world.perform(Some(&APP_ID.into()), &a, true).unwrap();
        }
    }
}

impl InputSink for Hold {
    fn perform(&self, app: Option<&AppId>, action: &StepAction, bg: bool) -> Result<(), ActError> {
        let mut used = self.used.lock().unwrap();
        if !*used && (self.pick)(action) {
            *used = true;
            *self.held.lock().unwrap() = Some(action.clone());
            return Ok(());
        }
        drop(used);
        self.world.perform(app, action, bg)
    }
}

/// Runs `steps` once with the first input `pick` selects held, then
/// releases it after the run. Returns the last step's outcome and the
/// world after the release.
fn run(steps: Vec<Step>, pick: fn(&StepAction) -> bool) -> (StepOutcome, Arc<FixtureWorld>) {
    let (out, world) = run_full(steps, pick, None);
    (out.steps.last().unwrap().clone(), world)
}

/// [`run`] with a routine goal; returns the whole outcome.
fn run_full(
    steps: Vec<Step>,
    pick: fn(&StepAction) -> bool,
    goal: Option<&str>,
) -> (RunOutcome, Arc<FixtureWorld>) {
    let world = Arc::new(FixtureWorld::new());
    let hold = Arc::new(Hold {
        world: world.clone(),
        pick,
        held: Mutex::new(None),
        used: Mutex::new(false),
    });
    let source: Arc<dyn AxSource> = world.clone();
    let exec = Executor::builder(
        hold.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: TIMEOUT,
        launch_check_timeout: TIMEOUT,
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "test.late".into(),
        triggers: vec!["late".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: goal.map(str::to_owned),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui { steps }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let ctx = RunContext::new("l1", "late", Tier::Reflex).with_app(APP_ID);
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    hold.release();
    (out, world)
}

fn not_sent_twice(out: &StepOutcome) {
    assert!(
        matches!(out.status, StepStatus::CheckFailed { .. }),
        "{:?} {:?}",
        out.status,
        out.notes
    );
    assert_eq!(out.deliveries, 1, "{:?}", out.notes);
    assert_eq!(out.record.retries, 0);
    assert!(
        out.notes.iter().any(|n| n.contains("not sent twice")),
        "{:?}",
        out.notes
    );
}

fn set_search(v: &str) -> Step {
    Step::new(StepAction::AxSet {
        target: Selector::id("search"),
        value: v.into(),
    })
    .expecting(&format!(r#"value(id=search) == "{v}""#))
}

#[test]
fn late_typed_text_is_not_typed_again() {
    let typing =
        Step::new(StepAction::Type("Maria".into())).expecting(r#"value(id=search) == "Maria""#);
    let (out, world) = run(vec![typing], |a| matches!(a, StepAction::Type(_)));
    not_sent_twice(&out);
    assert_eq!(world.model().search(), "Maria", "applied once");
}

#[test]
fn a_late_toggle_is_not_pressed_again() {
    let press =
        Step::new(StepAction::AxPress(Selector::id("mute"))).expecting(r#"value(id=mute) == "1""#);
    let (out, world) = run(vec![press], |a| matches!(a, StepAction::AxPress(_)));
    not_sent_twice(&out);
    assert!(world.model().muted(), "toggled once");
}

#[test]
fn a_late_relative_key_is_not_pressed_again() {
    let delete =
        Step::new(StepAction::Press("delete".into())).expecting(r#"value(id=search) == "Mari""#);
    let (out, world) = run(vec![set_search("Maria"), delete], |a| {
        matches!(a, StepAction::Press(_))
    });
    not_sent_twice(&out);
    assert_eq!(world.model().search(), "Mari", "one character deleted");
}

#[test]
fn a_late_set_is_sent_again_and_a_late_landing_changes_nothing() {
    let (out, world) = run(vec![set_search("Maria")], |a| {
        matches!(a, StepAction::AxSet { .. })
    });
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.deliveries, 2);
    assert_eq!(out.record.retries, 1);
    assert_eq!(world.model().search(), "Maria");
}

#[test]
fn a_late_focus_is_sent_again() {
    let focus = Step::new(StepAction::AxFocus(Selector::id("mute"))).expecting("focused(id=mute)");
    let (out, _) = run(vec![focus], |a| matches!(a, StepAction::AxFocus(_)));
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.deliveries, 2);
}

fn open(url: &str, expect: &str) -> Step {
    Step::new(StepAction::Open(url.into())).expecting(expect)
}

/// The bench's `c-reset-and-open-wei`: a late "open reset" must not land
/// after "open user" and undo it while the run reports success. An open is
/// never sent again; the step fails visibly.
#[test]
fn a_late_open_is_not_sent_again_before_a_later_step() {
    // As the bench's setup: a conversation is open, so the reset has
    // something to do.
    let steps = vec![
        open(
            "reflexfixture://user?id=U3",
            r#"window.title contains "Maria Garcia""#,
        ),
        open("reflexfixture://reset", r#"window.title == "Fixture""#),
        open(
            "reflexfixture://user?id=U4",
            r#"window.title contains "Wei Chen""#,
        ),
    ];
    let (out, world) = run_full(
        steps,
        |a| matches!(a, StepAction::Open(u) if u.ends_with("reset")),
        None,
    );
    assert!(
        matches!(out.status, RunStatus::CheckFailed { .. }),
        "{:?}",
        out.status
    );
    assert_eq!(out.steps.len(), 2, "no later step ran");
    not_sent_twice(&out.steps[1]);
    let opens = world
        .action_log()
        .iter()
        .filter(|e| format!("{e:?}").contains("reset"))
        .count();
    assert_eq!(opens, 1, "the held open landed once");
}

#[test]
fn a_late_set_before_another_step_is_not_sent_again() {
    let press =
        Step::new(StepAction::Press("delete".into())).expecting(r#"value(id=search) == "Mari""#);
    let (out, world) = run_full(
        vec![set_search("Maria"), press],
        |a| matches!(a, StepAction::AxSet { .. }),
        None,
    );
    assert_eq!(out.steps.len(), 1, "{:?}", out.status);
    not_sent_twice(&out.steps[0]);
    assert_eq!(world.model().search(), "Maria");
}

#[test]
fn a_late_focus_before_typing_is_sent_again_and_before_a_key_is_not() {
    let focus = || Step::new(StepAction::AxFocus(Selector::id("search")));
    let typing =
        Step::new(StepAction::Type("Maria".into())).expecting(r#"value(id=search) == "Maria""#);
    // The fixture starts with the search field focused: focus the mute
    // box first so the focus step has something to do.
    let mute = Step::new(StepAction::AxFocus(Selector::id("mute"))).expecting("focused(id=mute)");
    let pick = |a: &StepAction| matches!(a, StepAction::AxFocus(s) if s.identifier.as_deref() == Some("search"));
    let (out, world) = run_full(
        vec![
            mute.clone(),
            focus().expecting("focused(id=search)"),
            typing,
        ],
        pick,
        None,
    );
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.steps[1].deliveries, 2);
    assert_eq!(world.model().search(), "Maria");

    let tab = Step::new(StepAction::Press("tab".into()));
    let (out, _) = run_full(
        vec![mute, focus().expecting("focused(id=search)"), tab],
        pick,
        None,
    );
    assert_eq!(out.steps.len(), 2, "{:?}", out.status);
    not_sent_twice(&out.steps[1]);
}

#[test]
fn a_run_with_no_timed_out_check_is_not_settled() {
    let (out, _) = run_full(
        vec![set_search("Maria")],
        |_| false,
        Some(r#"value(id=search) == "Maria""#),
    );
    assert_eq!(out.status, RunStatus::Done);
    assert!(!out.notes.iter().any(|n| n.contains("read again after")));
}

// ----- Event-driven: no wall clock decides the order -----

/// The checker decides when the held input lands: its first wait times out
/// (the input is held), the next one applies the held input first. When
/// the routine's goal has been waited for, the next read of the app (the
/// settle's) applies the echo first, as an app that applied the input once
/// more.
struct Script {
    world: Arc<FixtureWorld>,
    held: Mutex<Option<StepAction>>,
    echo: Mutex<Option<StepAction>>,
    with_echo: bool,
    goal: Option<Predicate>,
    calls: AtomicUsize,
    armed: AtomicBool,
}

impl InputSink for Script {
    fn perform(&self, app: Option<&AppId>, action: &StepAction, bg: bool) -> Result<(), ActError> {
        if matches!(action, StepAction::Type(_)) && self.calls.load(Ordering::SeqCst) == 0 {
            let mut held = self.held.lock().unwrap();
            if held.is_none() {
                *held = Some(action.clone());
                if self.with_echo {
                    *self.echo.lock().unwrap() = Some(action.clone());
                }
                return Ok(());
            }
        }
        self.world.perform(app, action, bg)
    }
}

impl Checker for Script {
    fn wait_for(
        &self,
        app: &AppId,
        predicate: &Predicate,
        _: Duration,
        _: &CancelToken,
    ) -> CheckOutcome {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return CheckOutcome::TimedOut;
        }
        if let Some(a) = self.held.lock().unwrap().take() {
            self.world.perform(Some(app), &a, true).unwrap();
        }
        if self.goal.as_ref() == Some(predicate) {
            self.armed.store(true, Ordering::SeqCst);
        }
        let tree = self.world.snapshot(app).unwrap();
        if reflex_ax::judge(predicate, &tree) == reflex_ax::Truth::True {
            CheckOutcome::Passed {
                app_response: Duration::ZERO,
                feedback: Duration::ZERO,
            }
        } else {
            CheckOutcome::TimedOut
        }
    }
}

struct ScriptSource(Arc<Script>);

impl AxSource for ScriptSource {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.0.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        if self.0.armed.load(Ordering::SeqCst) {
            if let Some(a) = self.0.echo.lock().unwrap().take() {
                self.0.world.perform(Some(app), &a, true).unwrap();
            }
        }
        self.0.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.0.world.subscribe(app)
    }
}

/// Types "Maria" with the goal `value(id=search) == "Maria"`, the input
/// held through the first wait; with `echo`, applied once more right after
/// the goal was seen to hold.
fn run_scripted(echo: bool) -> (RunOutcome, Arc<FixtureWorld>) {
    const GOAL: &str = r#"value(id=search) == "Maria""#;
    let world = Arc::new(FixtureWorld::new());
    let script = Arc::new(Script {
        world: world.clone(),
        held: Mutex::new(None),
        echo: Mutex::new(None),
        with_echo: echo,
        goal: Some(GOAL.parse().unwrap()),
        calls: AtomicUsize::new(0),
        armed: AtomicBool::new(false),
    });
    let exec = Executor::builder(
        script.clone(),
        Arc::new(ScriptSource(script.clone())),
        script.clone(),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: TIMEOUT,
        launch_check_timeout: TIMEOUT,
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "test.scripted".into(),
        triggers: vec!["late".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some(GOAL.into()),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![Step::new(StepAction::Type("Maria".into())).expecting(GOAL)],
        }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let ctx = RunContext::new("s1", "late", Tier::Reflex).with_app(APP_ID);
    let out = exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new());
    (out, world)
}

#[test]
fn a_late_input_that_lands_during_the_second_wait_passes_once() {
    let (out, world) = run_scripted(false);
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.notes);
    let step = &out.steps[0];
    assert_eq!(step.status, StepStatus::Done, "{:?}", step.notes);
    assert_eq!(step.deliveries, 1);
    assert!(step.notes.iter().any(|n| n.contains("waiting once more")));
    assert_eq!(world.model().search(), "Maria");
}

/// A check timed out, the input landed during the second wait and the goal
/// passed; then the app applied the input once more, before the settle's
/// read. The run does not report success.
#[test]
fn a_goal_undone_after_a_timed_out_check_is_not_reported_done() {
    let (out, world) = run_scripted(true);
    assert_eq!(world.model().search(), "MariaMaria");
    assert!(
        matches!(&out.status, RunStatus::GoalNotReached { explanation } if explanation.contains("settle")),
        "{:?} {:?}",
        out.status,
        out.notes
    );
}
