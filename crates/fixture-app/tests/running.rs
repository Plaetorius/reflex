//! `AxSource::running` on the headless world: true, false after a quit,
//! true again after a launch, and an error for an app the world does not know.

use fixture_app::{app_id, FixtureWorld, BUNDLE_ID};
use reflex_types::{AppId, AxError, AxSource, InputSink, StepAction};

fn quit(w: &FixtureWorld) {
    w.perform(None, &StepAction::Quit("fixture".into()), false)
        .unwrap();
}

#[test]
fn the_fixture_runs_from_the_start() {
    assert_eq!(FixtureWorld::new().running(&app_id()), Ok(true));
}

#[test]
fn an_unknown_app_is_an_error_not_an_answer() {
    let w = FixtureWorld::new();
    let slack = AppId::from("slack");
    assert_eq!(w.running(&slack), Err(AxError::AppNotFound(slack)));
    // Quitting the fixture does not make other apps known.
    quit(&w);
    assert!(w.running(&AppId::from("finder")).is_err());
}

#[test]
fn quit_makes_it_not_running_and_launch_running_again() {
    let w = FixtureWorld::new();
    quit(&w);
    assert_eq!(w.running(&app_id()), Ok(false));
    // A second quit changes nothing.
    quit(&w);
    assert_eq!(w.running(&app_id()), Ok(false));
    w.perform(None, &StepAction::Launch("fixture".into()), false)
        .unwrap();
    assert_eq!(w.running(&app_id()), Ok(true));
    quit(&w);
    w.perform(None, &StepAction::Launch(BUNDLE_ID.into()), false)
        .unwrap();
    assert_eq!(w.running(&app_id()), Ok(true));
}

#[test]
fn a_deep_link_or_reset_launches_it() {
    let w = FixtureWorld::new();
    quit(&w);
    w.perform(
        None,
        &StepAction::Open("reflexfixture://user?id=U3".into()),
        true,
    )
    .unwrap();
    assert_eq!(w.running(&app_id()), Ok(true));
    quit(&w);
    w.reset();
    assert_eq!(w.running(&app_id()), Ok(true));
}

#[test]
fn failed_launch_or_quit_of_another_app_changes_nothing() {
    let w = FixtureWorld::new();
    assert!(w
        .perform(None, &StepAction::Quit("Slack".into()), false)
        .is_err());
    assert_eq!(w.running(&app_id()), Ok(true));
    quit(&w);
    assert!(w
        .perform(None, &StepAction::Launch("Safari".into()), false)
        .is_err());
    assert_eq!(w.running(&app_id()), Ok(false));
}

#[test]
fn running_does_not_need_accessibility_trust() {
    let w = FixtureWorld::new();
    w.set_trusted(false);
    assert_eq!(w.running(&app_id()), Ok(true));
    quit(&w);
    assert_eq!(w.running(&app_id()), Ok(false));
}
