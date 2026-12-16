//! H10: an input the app applies late must be applied once.
//!
//! Deterministic: no sleep decides the order. [`HoldSink`] answers `Ok` for
//! the selected delivery and keeps it; the executor's check times out on an
//! unchanged state. Before D17 was amended the executor sent the input
//! again, the retry's check passed, the step ended `Done`, and the held
//! input then landed too (typed text doubled, a toggle flipped back). Since
//! the amendment (`reflex-act`, `check_and_recover` in `src/engine.rs`)
//! only an input whose second delivery equals the first (open, launch,
//! focus, set) is sent again; typed text and toggles are waited for once
//! more and otherwise fail their check. The test releases the held input
//! after the run, as an app that was busy would apply it.

use reflex_act::{RunContext, RunOutcome, StepStatus};
use reflex_bench::fixture::FixtureTarget;
use reflex_bench::suite::executor;
use reflex_bench::task::{Task, TaskFile};
use reflex_bench::JsonlRecorder;
use reflex_types::{ActError, AppId, CancelToken, InputSink, SpeedMode, StepAction, Tier};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Forwards every call, except the first whose action `pick` selects: that
/// one is answered `Ok` and kept until [`HoldSink::release`].
struct HoldSink {
    inner: Arc<dyn InputSink>,
    pick: fn(&StepAction) -> bool,
    held: Mutex<Option<(Option<AppId>, StepAction, bool)>>,
    used: Mutex<bool>,
}

impl HoldSink {
    fn new(inner: Arc<dyn InputSink>, pick: fn(&StepAction) -> bool) -> Self {
        HoldSink {
            inner,
            pick,
            held: Mutex::new(None),
            used: Mutex::new(false),
        }
    }

    /// Applies the held input now, as a busy app would.
    fn release(&self) {
        let held = self.held.lock().unwrap().take();
        let (app, action, background) = held.expect("an input was held");
        self.inner
            .perform(app.as_ref(), &action, background)
            .unwrap();
    }
}

impl InputSink for HoldSink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let mut used = self.used.lock().unwrap();
        if !*used && (self.pick)(action) {
            *used = true;
            *self.held.lock().unwrap() = Some((app.cloned(), action.clone(), background));
            return Ok(());
        }
        drop(used);
        self.inner.perform(app, action, background)
    }
}

fn task(name: &str) -> Task {
    TaskFile::fixture()
        .tasks
        .into_iter()
        .find(|t| t.name == name)
        .unwrap()
}

/// Runs `name` with the first action `pick` selects held, then releases it.
/// Returns the run's outcome and the world after the release.
fn run_held(
    name: &str,
    pick: fn(&StepAction) -> bool,
) -> (RunOutcome, Arc<fixture_app::FixtureWorld>) {
    let task = task(name);
    let (world, env) = FixtureTarget::default().prepare_world(&task).unwrap();
    let hold = Arc::new(HoldSink::new(Arc::clone(&env.sink), pick));
    let env = reflex_bench::target::Env {
        sink: hold.clone(),
        ..env
    };
    let dir = tempfile::tempdir().unwrap();
    let rec = Arc::new(JsonlRecorder::open(dir.path().join("l.jsonl")).unwrap());
    let exec = executor(&env, SpeedMode::Fast, Duration::from_millis(100), rec);
    let ctx = RunContext::new(format!("late-{name}"), task.request.clone(), Tier::Reflex)
        .with_app(env.app.clone());
    let outcome = exec.run_routine(
        &task.routine(),
        &task.slot_values(),
        &ctx,
        &CancelToken::new(),
    );
    // The app gets round to the input it was given first.
    hold.release();
    (outcome, world)
}

fn is_type(a: &StepAction) -> bool {
    matches!(a, StepAction::Type(_))
}

fn is_press(a: &StepAction) -> bool {
    matches!(a, StepAction::AxPress(_))
}

/// The sequence since D17 was amended: the held typed step is not typed
/// again (typing twice is not typing once); the check is waited for once
/// more, the input is still held, so the step fails its check with one
/// delivery and the run does not report success. After the held input
/// lands the text is there once.
#[test]
fn a_late_typed_input_is_not_retried() {
    let (outcome, world) = run_held("search-maria", is_type);
    let typed = outcome
        .steps
        .iter()
        .find(|s| s.record.step_index == 1)
        .unwrap();
    assert_eq!(typed.record.retries, 0, "D17 no longer retries typed text");
    assert_eq!(typed.deliveries, 1);
    assert!(matches!(typed.status, StepStatus::CheckFailed { .. }));
    assert!(typed.notes.iter().any(|n| n.contains("not sent twice")));
    assert_eq!(world.model().search(), "Maria");
}

/// What should hold: a reported success leaves the text typed once.
#[test]
fn a_late_typed_input_is_applied_once() {
    let (outcome, world) = run_held("search-maria", is_type);
    let ok = outcome
        .steps
        .iter()
        .all(|s| matches!(s.status, StepStatus::Done));
    assert!(
        !ok || world.model().search() == "Maria",
        "the run reported success but the search field holds {:?}",
        world.model().search()
    );
}

/// The same with a toggle: the checkbox is pressed twice and ends unmuted
/// while the run reported the mute done.
#[test]
fn a_late_toggle_is_applied_once() {
    let (outcome, world) = run_held("toggle-mute", is_press);
    let ok = outcome
        .steps
        .iter()
        .all(|s| matches!(s.status, StepStatus::Done));
    assert!(
        !ok || world.model().muted(),
        "the run reported the mute done but the box is unmuted"
    );
}
