//! A cold app start: the window an `open` step leads to appears only after
//! a while. The step's check and the routine's goal wait for the launch
//! timeout (`ExecConfig::launch_check_timeout`), not the short check
//! timeout of other steps. On the fixture world, with a sink that applies
//! the open late.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunStatus};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::Arc;
use std::time::Duration;

/// How long the "app" takes to show its window after the open.
const COLD_START: Duration = Duration::from_millis(500);

/// Applies an `open` only after [`COLD_START`]; everything else at once.
struct Cold(Arc<FixtureWorld>);

impl InputSink for Cold {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        if matches!(action, StepAction::Open(_)) {
            let (world, app, action) = (self.0.clone(), app.cloned(), action.clone());
            std::thread::spawn(move || {
                std::thread::sleep(COLD_START);
                let _ = world.perform(app.as_ref(), &action, background);
            });
            return Ok(());
        }
        self.0.perform(app, action, background)
    }
}

const TITLE: &str = r#"window.title == "Fixture - Maria Garcia""#;

fn run(launch_check_timeout: Duration) -> reflex_act::RunOutcome {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let exec = Executor::builder(
        Arc::new(Cold(world.clone())),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(100),
        launch_check_timeout,
        ..ExecConfig::default()
    })
    .build();
    let routine = Routine {
        id: "test.open_chat".into(),
        triggers: vec!["open the chat with maria".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some(TITLE.into()),
        verb: Some("open".into()),
        reversible: true,
        routes: vec![Route::Link {
            open: "reflexfixture://user?id=U3".into(),
            expect: Some(TITLE.into()),
            then: vec![],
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
    let ctx = RunContext::new("c1", "open the chat with maria", Tier::Reflex).with_app(APP_ID);
    exec.run_routine(&routine, &SlotValues::new(), &ctx, &CancelToken::new())
}

#[test]
fn an_open_waits_for_a_cold_start_up_to_the_launch_timeout() {
    let out = run(Duration::from_secs(5));
    assert_eq!(out.status, RunStatus::Done, "{:?}", out);
}

#[test]
fn with_a_launch_timeout_shorter_than_the_start_it_fails() {
    // The control: the same cold start with a 100 ms launch timeout.
    let out = run(Duration::from_millis(100));
    assert_ne!(out.status, RunStatus::Done, "{:?}", out.status);
}

#[test]
fn the_launch_timeout_defaults_to_fifteen_seconds() {
    assert_eq!(
        ExecConfig::default().launch_check_timeout,
        Duration::from_secs(15)
    );
    assert_eq!(
        reflex_act::DEFAULT_LAUNCH_CHECK_TIMEOUT,
        Duration::from_secs(15)
    );
}
