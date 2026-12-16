//! The store's route verifier through the real step runner, on the
//! in-memory fixture world: a route that reaches its goal passes, one that
//! does not fails, and a live world is refused before anything runs while
//! the store's live switch is off. Nothing here touches a real app.

use fixture_app::{FixtureWorld, APP_ID};
use reflex_act::{AutoConfirmer, Executor, ExecutorWorld, ManualKillSwitch};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_store::{verify_route, VerifierSwitch, VerifyError, VerifyResult, WorldKind};
use reflex_types::*;
use std::sync::Arc;

fn executor(world: &Arc<FixtureWorld>) -> Executor {
    let source: Arc<dyn AxSource> = world.clone();
    Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build()
}

fn search_for(text: &str) -> Route {
    Route::Ui {
        steps: vec![
            Step::new(StepAction::Press("cmd+k".into())).expecting("focused(id=search)"),
            Step::new(StepAction::Type(text.into()))
                .expecting(&format!(r#"value(id=search) == "{text}""#)),
        ],
    }
}

fn routine(routes: Vec<Route>) -> Routine {
    Routine {
        id: "test.verify".into(),
        triggers: vec!["search maria".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
        goal: Some(r#"value(id=search) == "Maria""#.into()),
        verb: None,
        reversible: true,
        routes,
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

#[test]
fn a_route_that_reaches_the_goal_passes_in_the_fake_world() {
    let world = Arc::new(FixtureWorld::new());
    let fake = ExecutorWorld::fake(executor(&world))
        .with_versions(Arc::new(|_: &str| Some("1.0".to_owned())));
    let r = routine(vec![search_for("Maria")]);
    let v = verify_route(
        &fake,
        &r,
        0,
        &SlotValues::new(),
        VerifierSwitch::default(),
        Some(APP_ID),
    )
    .unwrap();
    assert_eq!(v.result, VerifyResult::Pass, "{:?}", v.result);
    assert_eq!(v.world, WorldKind::Fake);
    assert_eq!(v.app_version.as_deref(), Some("1.0"));
    assert!(v.done_ms.is_some());
    assert!(!world.action_log().is_empty(), "the route ran");
}

#[test]
fn a_route_that_misses_the_goal_fails() {
    let world = Arc::new(FixtureWorld::new());
    let fake = ExecutorWorld::fake(executor(&world));
    let r = routine(vec![search_for("Maria"), search_for("Mario")]);
    let v = verify_route(
        &fake,
        &r,
        1,
        &SlotValues::new(),
        VerifierSwitch::default(),
        Some(APP_ID),
    )
    .unwrap();
    assert!(
        matches!(&v.result, VerifyResult::Fail(why) if why.contains("goal does not hold")),
        "{:?}",
        v.result
    );
}

#[test]
fn a_live_world_is_refused_before_anything_runs_while_the_switch_is_off() {
    let world = Arc::new(FixtureWorld::new());
    let live = ExecutorWorld::live(executor(&world));
    let r = routine(vec![search_for("Maria")]);
    let e = verify_route(
        &live,
        &r,
        0,
        &SlotValues::new(),
        VerifierSwitch::default(),
        Some(APP_ID),
    )
    .unwrap_err();
    assert!(matches!(e, VerifyError::LiveNotAllowed), "{e:?}");
    assert!(world.action_log().is_empty(), "nothing delivered");
}
