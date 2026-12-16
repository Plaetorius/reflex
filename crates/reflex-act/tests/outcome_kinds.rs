//! Every request record the executor writes carries `dry_run` and one
//! outcome kind from `reflex_act::outcome::ALL`, decided from the typed
//! result. On the in-memory fixture world.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::outcome::{self, ALL};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, MemoryRecorder, RunContext, RunOutcome,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;
use std::time::Duration;

/// The world, whose reads fail as an app that does not answer.
struct Mute(Arc<FixtureWorld>);

impl AxSource for Mute {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.0.frontmost()
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Err(AxError::Platform("the app did not answer".into()))
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.0.subscribe(app)
    }
}

struct Rig {
    mode: ExecMode,
    confirm: bool,
    kill: Arc<ManualKillSwitch>,
    mute: bool,
    reversible: bool,
}

impl Rig {
    fn new(mode: ExecMode) -> Self {
        Rig {
            mode,
            confirm: true,
            kill: Arc::new(ManualKillSwitch::new()),
            mute: false,
            reversible: true,
        }
    }

    fn exec(&self) -> Executor {
        let world = Arc::new(FixtureWorld::new());
        let source: Arc<dyn AxSource> = if self.mute {
            Arc::new(Mute(world.clone()))
        } else {
            world.clone()
        };
        Executor::builder(
            world.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            Arc::new(WordGate::new()),
            Arc::new(AutoConfirmer::answering(self.confirm)),
            self.kill.clone(),
        )
        .mode(self.mode)
        .speed(SpeedMode::Fast)
        .recorder(Arc::new(MemoryRecorder::new()))
        .config(ExecConfig {
            check_timeout: Duration::from_millis(150),
            ..ExecConfig::default()
        })
        .build()
    }

    fn run(&self, steps: Vec<Step>, goal: Option<&str>) -> RunOutcome {
        let exec = self.exec();
        let routine = Routine {
            id: "fixture.kinds".into(),
            triggers: vec!["kinds".into()],
            negatives: vec![],
            opposites: vec![],
            slots: Default::default(),
            goal: goal.map(str::to_owned),
            verb: None,
            reversible: self.reversible,
            routes: vec![Route::Ui { steps }],
            stats: Stats::default(),
            valid_for: Some(ValidFor {
                app: APP_ID.into(),
                versions: None,
            }),
            source: Source::AppMap,
            status: Status::Shadow,
            thresholds: Thresholds::default(),
            promotion: Promotion::default(),
        };
        let ctx = RunContext::new("o1", "kinds", Tier::Reflex).with_app("fixture");
        exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
    }
}

/// The record's outcome, checked to be one of the constants.
fn kind(out: &RunOutcome) -> &str {
    let r = out.request.as_ref().expect("a request record");
    let k = r.outcome.as_deref().expect("an outcome");
    assert!(ALL.contains(&k), "{k} is not a known kind");
    assert_eq!(r.dry_run, k == outcome::DRY_RUN, "dry_run follows the run");
    k
}

/// Moves focus off the search field (the world's start).
fn tab() -> Step {
    Step::new(StepAction::Press("tab".into())).expecting(&format!("!(focused(id={}))", ids::SEARCH))
}

#[test]
fn every_kind_is_distinct_and_a_plain_word() {
    let mut seen = std::collections::BTreeSet::new();
    for k in ALL {
        assert!(seen.insert(*k), "{k} twice");
        assert!(k.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{k}");
    }
    assert_eq!(ALL.len(), 14);
}

#[test]
fn done() {
    let out = Rig::new(ExecMode::Background).run(vec![tab()], None);
    assert_eq!(kind(&out), outcome::DONE, "{:?}", out.status);
}

#[test]
fn dry_run() {
    let out = Rig::new(ExecMode::DryRun).run(vec![tab()], None);
    assert_eq!(kind(&out), outcome::DRY_RUN);
    assert!(out.request.unwrap().dry_run);
}

#[test]
fn goal_already_true() {
    let goal = format!("focused(id={})", ids::SEARCH);
    let out = Rig::new(ExecMode::Background).run(vec![tab()], Some(&goal));
    assert_eq!(kind(&out), outcome::GOAL_ALREADY_TRUE, "{:?}", out.status);
}

#[test]
fn not_confirmed() {
    let mut rig = Rig::new(ExecMode::Background);
    rig.confirm = false;
    rig.reversible = false;
    let out = rig.run(vec![tab().with_risk("send")], None);
    assert_eq!(kind(&out), outcome::NOT_CONFIRMED, "{:?}", out.status);
}

#[test]
fn stopped() {
    let rig = Rig::new(ExecMode::Background);
    rig.kill.request_stop();
    let out = rig.run(vec![tab()], None);
    assert_eq!(kind(&out), outcome::STOPPED, "{:?}", out.status);
}

#[test]
fn permission() {
    let rig = Rig::new(ExecMode::Drive);
    rig.kill.set_can_monitor(false);
    let out = rig.run(vec![tab()], None);
    assert_eq!(kind(&out), outcome::PERMISSION, "{:?}", out.status);
}

#[test]
fn check_failed() {
    let step = Step::new(StepAction::Press("tab".into())).expecting("window.title == Never");
    let out = Rig::new(ExecMode::Background).run(vec![step], None);
    assert_eq!(kind(&out), outcome::CHECK_FAILED, "{:?}", out.status);
}

#[test]
fn app_unreachable() {
    let mut rig = Rig::new(ExecMode::Background);
    rig.mute = true;
    let step = Step::new(StepAction::Press("cmd+k".into())).expecting("window.title == Never");
    let out = rig.run(vec![step], None);
    assert_eq!(kind(&out), outcome::APP_UNREACHABLE, "{:?}", out.status);
}

#[test]
fn unlocated() {
    let step = Step::new(StepAction::AxPress(Selector::id("nothing-here")));
    let out = Rig::new(ExecMode::Background).run(vec![step], None);
    assert_eq!(kind(&out), outcome::UNLOCATED, "{:?}", out.status);
}

#[test]
fn refused_by_gate() {
    // A routine's click is a route that does not exist (no route); a plan
    // step's click is refused as such.
    let step = Step::new(StepAction::Click(Selector::id(ids::SEARCH)));
    let ctx = RunContext::new("o2", "kinds", Tier::Reflex).with_app("fixture");
    let out = Rig::new(ExecMode::Background).exec().run_step(
        &step,
        &SlotValues::new(),
        &ctx,
        0,
        &CancelToken::new(),
    );
    assert_eq!(
        outcome::of_step(&out),
        outcome::REFUSED_BY_GATE,
        "{:?}",
        out.status
    );
}

#[test]
fn engine_error() {
    let step = Step::new(StepAction::Press("hyper+x".into()));
    let out = Rig::new(ExecMode::Background).run(vec![step], None);
    assert_eq!(kind(&out), outcome::ENGINE_ERROR, "{:?}", out.status);
}

#[test]
fn several_unpinned_copies_are_unreachable_and_a_wrong_front_or_no_window_has_its_kind() {
    use reflex_act::ExecError;
    let ambiguous = ExecError::Ax(AxError::Ambiguous {
        app: AppId::from("fixture"),
        instances: 2,
    });
    assert_eq!(outcome::of_error(&ambiguous), outcome::APP_UNREACHABLE);
    let app = AppId::from("fixture");
    assert_eq!(
        outcome::of_error(&ExecError::WrongAppInFront(app.clone())),
        outcome::WRONG_APP_IN_FRONT
    );
    assert_eq!(
        outcome::of_error(&ExecError::NoWindow(app.clone())),
        outcome::NO_WINDOW
    );
    assert_eq!(
        outcome::of_error(&ExecError::UnverifiedApp(app)),
        outcome::UNVERIFIED_APP
    );
}
