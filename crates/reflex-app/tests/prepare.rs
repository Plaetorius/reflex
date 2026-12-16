//! Hidden launches prepared while the user speaks: a launch that lands
//! late is undone when the request turns out to quit, close or hide the
//! app; prepared launches go by bundle id; each launch and its undo are
//! logged with kind `prepare` (and their undo `undo`). A fake app control whose launches land after a
//! delay, against the headless fixture world: no real app starts.

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, AppProcess, ManualKillSwitch, MemoryRecorder};
use reflex_app::session::needs_app_running;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, StoreLoader, UiEvent};
use reflex_types::{
    ActError, ActionKind, AppId, Confirmer, ExecMode, GateDecision, StepAction, TranscriptEvent,
    TranscriptUpdate, VoiceError,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Launches land `LAND` after they are asked for, unless quit first.
#[derive(Default)]
struct LateApps {
    running: Arc<AtomicBool>,
    /// A launch is in flight; a quit before it lands cancels nothing (the
    /// system finishes it), as LaunchServices does.
    launched: Mutex<Vec<AppId>>,
    quit: Mutex<Vec<AppId>>,
}

const LAND: Duration = Duration::from_millis(300);

impl AppControl for LateApps {
    fn is_running(&self, _app: &AppId) -> Result<bool, ActError> {
        Ok(self.running.load(Ordering::SeqCst))
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.launched.lock().unwrap().push(app.clone());
        let running = self.running.clone();
        std::thread::spawn(move || {
            std::thread::sleep(LAND);
            running.store(true, Ordering::SeqCst);
        });
        Ok(())
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        self.quit.lock().unwrap().push(app.clone());
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
    /// The landed launch: one hidden, inactive process started just now,
    /// as Reflex's own hidden launch looks.
    fn processes(&self, _app: &AppId) -> Option<Vec<AppProcess>> {
        Some(if self.running.load(Ordering::SeqCst) {
            vec![AppProcess {
                pid: 4242,
                launched_unix_ms: Some(reflex_types::now_unix_ms()),
                active: false,
                hidden: Some(true),
            }]
        } else {
            Vec::new()
        })
    }
    fn quit_process(&self, app: &AppId, _pid: i32) -> Result<(), ActError> {
        self.quit(app)
    }
}

struct Mic;
impl reflex_types::Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<reflex_types::AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<reflex_types::UtteranceSound> {
        None
    }
}

struct Yes;
impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

fn harness() -> (Session, Arc<LateApps>, Arc<MemoryRecorder>) {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let apps = Arc::new(LateApps::default());
    let mut parts = fixture_parts(world, ExecMode::Drive, Arc::new(Yes), recorder.clone()).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.apps = Some(apps.clone());
    parts.transcriber = Some(Arc::new(Mic));
    let session = Session::new(parts, Arc::new(|_: UiEvent| {})).unwrap();
    (session, apps, recorder)
}

fn say(s: &mut Session, partial: &str, last: &str) {
    let ev = |u| {
        Input::Transcript(TranscriptEvent {
            at_unix_ms: 1,
            update: u,
        })
    };
    s.handle(Input::TalkDown);
    s.handle(ev(TranscriptUpdate::Partial(partial.into())));
    s.handle(Input::TalkUp);
    s.handle(ev(TranscriptUpdate::EndOfUtterance));
    s.handle(ev(TranscriptUpdate::final_text(last)));
}

/// Waits past the landing and the executor's watch of an unwanted launch
/// (it polls every 100 ms).
fn settle(_apps: &LateApps) {
    std::thread::sleep(LAND * 3);
}

#[test]
fn a_launch_prepared_for_open_is_undone_when_the_request_quits() {
    let (mut s, apps, recorder) = harness();
    // Heard first as "open", then said as "quit": the launch the partial
    // prepared lands after the request ended.
    say(&mut s, "open the fixture app", "quit the fixture app");
    let launched = apps.launched.lock().unwrap().clone();
    assert!(!launched.is_empty(), "the partial prepared a launch");
    settle(&apps);
    assert!(
        !apps.running.load(Ordering::SeqCst),
        "no launch remains: the app is not running at the end"
    );
    assert!(
        !apps.quit.lock().unwrap().is_empty(),
        "the launch was undone"
    );
    // The launch is logged as a preparation (its undo here is the quit
    // step's own: it neutralizes the launch in flight).
    assert!(
        prepared(&recorder)
            .iter()
            .any(|a| matches!(a, StepAction::Launch(_))),
        "{:?}",
        prepared(&recorder)
    );
}

fn prepared(recorder: &MemoryRecorder) -> Vec<StepAction> {
    recorder
        .records()
        .into_iter()
        .filter(|r| {
            // Not under a routine id any more: the kind says it.
            r.routine.is_none() && matches!(r.kind, ActionKind::Prepare | ActionKind::Undo)
        })
        .map(|r| r.action)
        .collect()
}

#[test]
fn an_unused_launch_and_its_undo_are_both_logged_as_prepare_and_undo() {
    let (mut s, apps, recorder) = harness();
    // Heard, then dropped (the talk key was part of a shortcut).
    s.handle(Input::TalkDown);
    s.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: 1,
        update: TranscriptUpdate::Partial("open the fixture app".into()),
    }));
    s.handle(Input::TalkCancel);
    s.handle(Input::TalkUp);
    s.handle(Input::TranscriptClosed(1));
    settle(&apps);
    assert!(
        !apps.running.load(Ordering::SeqCst),
        "undone: quit {:?} records {:?}",
        apps.quit.lock().unwrap(),
        recorder
            .records()
            .iter()
            .map(|r| (r.routine.clone(), r.action.clone()))
            .collect::<Vec<_>>()
    );
    let p = prepared(&recorder);
    assert!(
        p.iter().any(|a| matches!(a, StepAction::Launch(_))),
        "{p:?}"
    );
    assert!(p.iter().any(|a| matches!(a, StepAction::Quit(_))), "{p:?}");
    let kinds: Vec<_> = recorder
        .records()
        .iter()
        .map(|r| (r.kind, r.action.clone()))
        .collect();
    assert!(
        kinds
            .iter()
            .any(|(k, a)| *k == ActionKind::Prepare && matches!(a, StepAction::Launch(_))),
        "{kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|(k, a)| *k == ActionKind::Undo && matches!(a, StepAction::Quit(_))),
        "{kinds:?}"
    );
}

#[test]
fn a_launch_prepared_for_a_routine_that_uses_it_is_kept() {
    let (mut s, apps, _) = harness();
    say(&mut s, "open the fixture app", "open the fixture app");
    settle(&apps);
    assert!(apps.quit.lock().unwrap().is_empty(), "used: not undone");
}

#[test]
fn prepared_launches_go_by_bundle_id() {
    let (mut s, apps, _) = harness();
    say(&mut s, "open the fixture app", "open the fixture app");
    let launched = apps.launched.lock().unwrap().clone();
    assert_eq!(
        launched,
        vec![AppId::from(fixture_app::BUNDLE_ID)],
        "the bundle id, not the spoken name"
    );
}

#[test]
fn quitting_closing_and_hiding_routines_do_not_need_their_app() {
    let loader = reflex_app::setup::FixtureLoader::new().unwrap();
    let all = loader.load().unwrap().store.all_routines(None).unwrap();
    let needs = |id: &str| needs_app_running(all.iter().find(|r| r.id.as_str() == id).expect(id));
    assert!(!needs("fixture.quit"));
    assert!(!needs("window.close"));
    assert!(!needs("window.minimize"));
    assert!(!needs("app.hide"));
    assert!(needs("fixture.open"));
    assert!(needs("fixture.mute"));
}
