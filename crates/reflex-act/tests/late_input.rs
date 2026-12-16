//! The retry rule (D17, amended): a step whose check timed out on an
//! unchanged state is sent again only when sending twice equals sending
//! once (open, launch, focus, set). Anything else (typed text, a toggle, a
//! relative key) may only be late: it is not sent again, the check is
//! waited for once more, and the step fails if the input still has not
//! landed. On the in-memory fixture world; a sink holds the first input of
//! the picked kind and applies it only when the test says so, as a busy app
//! would.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, StepOutcome, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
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
    /// When set, the held input is applied on a thread after this delay.
    release_after: Option<Duration>,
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
            match self.release_after {
                Some(delay) => {
                    let world = self.world.clone();
                    let action = action.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(delay);
                        world.perform(Some(&APP_ID.into()), &action, true).unwrap();
                    });
                }
                None => *self.held.lock().unwrap() = Some(action.clone()),
            }
            return Ok(());
        }
        drop(used);
        self.world.perform(app, action, bg)
    }
}

/// Runs `steps` once with the first input `pick` selects held, then
/// releases it (when not released by a timer). Returns the last step's
/// outcome and the world after the release.
fn run(
    steps: Vec<Step>,
    pick: fn(&StepAction) -> bool,
    release_after: Option<Duration>,
) -> (StepOutcome, Arc<FixtureWorld>) {
    let world = Arc::new(FixtureWorld::new());
    let hold = Arc::new(Hold {
        world: world.clone(),
        pick,
        held: Mutex::new(None),
        used: Mutex::new(false),
        release_after,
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
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "test.late".into(),
        triggers: vec!["late".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: None,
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
    if let Some(d) = release_after {
        std::thread::sleep(d);
    }
    hold.release();
    (out.steps.last().unwrap().clone(), world)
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
    let (out, world) = run(vec![typing], |a| matches!(a, StepAction::Type(_)), None);
    not_sent_twice(&out);
    assert_eq!(world.model().search(), "Maria", "applied once");
}

#[test]
fn a_late_toggle_is_not_pressed_again() {
    let press =
        Step::new(StepAction::AxPress(Selector::id("mute"))).expecting(r#"value(id=mute) == "1""#);
    let (out, world) = run(vec![press], |a| matches!(a, StepAction::AxPress(_)), None);
    not_sent_twice(&out);
    assert!(world.model().muted(), "toggled once");
}

#[test]
fn a_late_relative_key_is_not_pressed_again() {
    let delete =
        Step::new(StepAction::Press("delete".into())).expecting(r#"value(id=search) == "Mari""#);
    let (out, world) = run(
        vec![set_search("Maria"), delete],
        |a| matches!(a, StepAction::Press(_)),
        None,
    );
    not_sent_twice(&out);
    assert_eq!(world.model().search(), "Mari", "one character deleted");
}

#[test]
fn a_late_set_is_sent_again_and_a_late_landing_changes_nothing() {
    let (out, world) = run(
        vec![set_search("Maria")],
        |a| matches!(a, StepAction::AxSet { .. }),
        None,
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.deliveries, 2);
    assert_eq!(out.record.retries, 1);
    assert_eq!(world.model().search(), "Maria");
}

#[test]
fn a_late_focus_is_sent_again() {
    let focus = Step::new(StepAction::AxFocus(Selector::id("mute"))).expecting("focused(id=mute)");
    let (out, _) = run(vec![focus], |a| matches!(a, StepAction::AxFocus(_)), None);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.deliveries, 2);
}

#[test]
fn a_late_input_that_lands_during_the_second_wait_passes_once() {
    let typing =
        Step::new(StepAction::Type("Maria".into())).expecting(r#"value(id=search) == "Maria""#);
    // Lands after the first wait ran out, within the second.
    let (out, world) = run(
        vec![typing],
        |a| matches!(a, StepAction::Type(_)),
        Some(TIMEOUT + TIMEOUT / 2),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(out.deliveries, 1);
    assert!(out.notes.iter().any(|n| n.contains("waiting once more")));
    assert_eq!(world.model().search(), "Maria");
}
