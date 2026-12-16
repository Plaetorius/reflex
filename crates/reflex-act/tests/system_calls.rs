//! The system routines (`reflex_store::system_routines`) through the
//! executor, on fakes only: the in-memory fixture world is the front app
//! and a recording sink stands in for the system. Nothing here changes the
//! volume, presses a media key, locks the screen or opens a toolbar.

use fixture_app::FixtureWorld;
use reflex_act::system::{SystemCalls, WindowCalls};
use reflex_act::{AutoConfirmer, ExecConfig, Executor, ManualKillSwitch, RunContext, RunStatus};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Records every action it is handed and succeeds.
#[derive(Default)]
struct Recording {
    seen: Mutex<Vec<StepAction>>,
}

impl InputSink for Recording {
    fn perform(
        &self,
        _app: Option<&AppId>,
        action: &StepAction,
        _background: bool,
    ) -> Result<(), ActError> {
        self.seen.lock().unwrap().push(action.clone());
        Ok(())
    }
}

struct Rig {
    sink: Arc<Recording>,
    confirmer: Arc<AutoConfirmer>,
    exec: Executor,
}

fn rig(mode: ExecMode, yes: bool) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let sink = Arc::new(Recording::default());
    let confirmer = Arc::new(AutoConfirmer::answering(yes));
    let exec = Executor::builder(
        sink.clone(),
        world.clone(),
        Arc::new(EventChecker::new(world)),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build();
    Rig {
        sink,
        confirmer,
        exec,
    }
}

fn routines() -> Vec<Routine> {
    reflex_store::system_routines(&HashSet::new(), &HashSet::new(), &HashSet::new())
}

fn routine(id: &str) -> Routine {
    routines()
        .into_iter()
        .find(|r| r.id.as_str() == id)
        .unwrap()
}

fn run(rig: &Rig, r: &Routine) -> reflex_act::RunOutcome {
    // No app named: the executor targets the front app, as the session does.
    let ctx = RunContext::new("r1", "system", Tier::Reflex);
    rig.exec
        .run_routine(r, &SlotValues::new(), &ctx, &CancelToken::new())
}

#[test]
fn every_system_routine_calls_a_name_the_handler_knows() {
    let names: Vec<String> = routines()
        .iter()
        .flat_map(|r| r.routes.iter().flat_map(Route::steps))
        .filter_map(|s| match s.action {
            StepAction::Call { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert!(!names.is_empty());
    for n in &names {
        assert!(SystemCalls::<NoSystem>::handles(n), "{n}");
    }
}

/// Names this crate has no public route for: the store must not declare
/// them (see the crate README).
const LEFT_OUT: &[&str] = &["system.do_not_disturb_toggle"];

#[test]
fn every_direct_call_the_store_names_has_a_handler_or_is_listed_as_left_out() {
    let mut missing = Vec::new();
    for n in reflex_store::direct_call_names() {
        let handled = SystemCalls::<NoSystem>::handles(n)
            || WindowCalls::<reflex_ax::FakeWindows>::handles(n);
        if !handled {
            missing.push(n);
        }
    }
    assert!(
        missing.iter().all(|n| LEFT_OUT.contains(n)),
        "no handler: {missing:?}"
    );
}

/// A control type for `SystemCalls::handles`, never called.
struct NoSystem;

impl reflex_act::system::SystemControl for NoSystem {
    fn volume(&self) -> Result<f32, ActError> {
        unreachable!()
    }
    fn set_volume(&self, _: f32) -> Result<(), ActError> {
        unreachable!()
    }
    fn muted(&self) -> Result<bool, ActError> {
        unreachable!()
    }
    fn set_muted(&self, _: bool) -> Result<(), ActError> {
        unreachable!()
    }
    fn media_key(&self, _: reflex_act::system::MediaKey) -> Result<(), ActError> {
        unreachable!()
    }
    fn lock_screen(&self) -> Result<(), ActError> {
        unreachable!()
    }
    fn screenshot_toolbar(&self) -> Result<(), ActError> {
        unreachable!()
    }
    fn sleep_now(&self) -> Result<(), ActError> {
        unreachable!()
    }
    fn toggle_dark_mode(&self) -> Result<(bool, bool), ActError> {
        unreachable!()
    }
    fn dark_mode(&self) -> Result<bool, ActError> {
        unreachable!()
    }
    fn open_system_app(&self, _: &str) -> Result<(), ActError> {
        unreachable!()
    }
    fn symbolic_hotkey(&self, _: u32) -> Result<Option<reflex_act::system::HotkeyEntry>, ActError> {
        unreachable!()
    }
    fn post_hotkey(&self, _: reflex_act::system::Hotkey) -> Result<(), ActError> {
        unreachable!()
    }
    fn empty_trash(&self) -> Result<(), ActError> {
        unreachable!()
    }
    fn end_session(&self, _: reflex_act::system::SessionEnd) -> Result<(), ActError> {
        unreachable!()
    }
}

#[test]
fn a_dry_run_delivers_none_of_them_and_asks_nothing() {
    let rig = rig(ExecMode::DryRun, true);
    for r in routines() {
        let out = run(&rig, &r);
        assert!(
            matches!(out.status, RunStatus::DryRun),
            "{}: {:?}",
            r.id,
            out.status
        );
    }
    assert!(rig.sink.seen.lock().unwrap().is_empty());
    assert_eq!(rig.confirmer.calls(), 0);
}

#[test]
fn volume_mute_and_media_run_without_a_question() {
    let rig = rig(ExecMode::Background, false);
    for id in [
        "system.volume_up",
        "system.volume_down",
        "system.mute",
        "system.unmute",
        "media.play_pause",
        "media.next",
        "media.previous",
        "system.screenshot",
    ] {
        let out = run(&rig, &routine(id));
        assert!(
            matches!(out.status, RunStatus::Done),
            "{id}: {:?}",
            out.status
        );
    }
    assert_eq!(rig.confirmer.calls(), 0);
    assert_eq!(rig.sink.seen.lock().unwrap().len(), 8);
}

#[test]
fn lock_screen_asks_and_a_no_delivers_nothing() {
    let rig = rig(ExecMode::Background, false);
    let out = run(&rig, &routine("system.lock_screen"));
    assert_eq!(rig.confirmer.calls(), 1);
    assert!(rig.sink.seen.lock().unwrap().is_empty());
    assert!(!matches!(out.status, RunStatus::Done));

    let rig2 = self::rig(ExecMode::Background, true);
    let out = run(&rig2, &routine("system.lock_screen"));
    assert_eq!(rig2.confirmer.calls(), 1);
    assert!(matches!(out.status, RunStatus::Done), "{:?}", out.status);
    assert_eq!(rig2.sink.seen.lock().unwrap().len(), 1);
}

/// Live: changes the real output volume. Never run by default; run it on
/// purpose, with the human's go-ahead, with `--ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "changes the real system volume"]
fn live_volume_up_then_down() {
    use reflex_act::mac::MacSystem;
    use reflex_act::system::{VOLUME_DOWN, VOLUME_UP};
    let calls = SystemCalls::new(MacSystem);
    let none = Default::default();
    calls.call(VOLUME_UP, &none).unwrap();
    calls.call(VOLUME_DOWN, &none).unwrap();
}
