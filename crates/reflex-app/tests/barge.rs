//! Barge-in: a new press of the talk key, or a new typed request, while a
//! request is still in progress replaces it. The running one is stopped
//! with the executor's own stop (the step being asked about is never sent,
//! and none is sent twice), its unused hidden launch is undone, an open
//! prompt is declined, it is recorded as `replaced` with what it had done,
//! and it shows no final status: the pill goes straight to the new request.
//! Against the headless fixture world with fakes; nothing real is touched.

use fixture_app::FixtureWorld;
use reflex_act::{AppControl, AppProcess, ManualKillSwitch, MemoryRecorder};
use reflex_app::session::Barge;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_types::{
    ActError, ActionKind, AppId, Confirmer, ExecMode, GateDecision, StepAction, TranscriptEvent,
    TranscriptUpdate, VoiceError,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The shell's reader, as `serve` runs it: when the prompt shows, a new
/// request arrives, so the prompt is declined and the running request
/// replaced.
#[derive(Default)]
struct BargeOnPrompt {
    barge: Mutex<Option<Barge>>,
    asked: AtomicUsize,
    /// The prompt (from 1) the new request arrives at; earlier ones are
    /// answered yes. 0: the first.
    at: AtomicUsize,
}

impl Confirmer for BargeOnPrompt {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        let n = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
        if n < self.at.load(Ordering::SeqCst) {
            return true;
        }
        if let Some(b) = self.barge.lock().unwrap().as_ref() {
            assert!(b.busy());
            b.replace();
        }
        false
    }
}

/// Hidden launches land at once; quits are counted.
#[derive(Default)]
struct Apps {
    running: Arc<AtomicBool>,
    launched: Mutex<Vec<AppId>>,
    quit: Mutex<Vec<AppId>>,
}

impl AppControl for Apps {
    fn is_running(&self, _: &AppId) -> Result<bool, ActError> {
        Ok(self.running.load(Ordering::SeqCst))
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.launched.lock().unwrap().push(app.clone());
        self.running.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        self.quit.lock().unwrap().push(app.clone());
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn processes(&self, _: &AppId) -> Option<Vec<AppProcess>> {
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
    fn quit_process(&self, app: &AppId, _: i32) -> Result<(), ActError> {
        self.quit(app)
    }
}

struct Mic {
    stops: AtomicUsize,
}

impl reflex_types::Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        Ok(mpsc::channel().1)
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
    fn last_utterance_audio(&self) -> Option<reflex_types::AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<reflex_types::UtteranceSound> {
        None
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    confirmer: Arc<BargeOnPrompt>,
    apps: Arc<Apps>,
    mic: Arc<Mic>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(mode: ExecMode) -> H {
    harness_with(mode, true)
}

/// `api`: the fixture's API route is on; off, a message goes through the
/// link route's steps.
fn harness_with(mode: ExecMode, api: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    world.set_api_enabled(api);
    let recorder = Arc::new(MemoryRecorder::new());
    let confirmer = Arc::new(BargeOnPrompt::default());
    let apps = Arc::new(Apps::default());
    let mic = Arc::new(Mic {
        stops: AtomicUsize::new(0),
    });
    let mut parts =
        fixture_parts(world.clone(), mode, confirmer.clone(), recorder.clone()).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.apps = Some(apps.clone());
    parts.transcriber = Some(mic.clone());
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    let session = Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap();
    *confirmer.barge.lock().unwrap() = Some(session.barge_handle());
    H {
        session,
        world,
        recorder,
        confirmer,
        apps,
        mic,
        events,
    }
}

fn ev(n: u64, u: TranscriptUpdate) -> Input {
    Input::TranscriptOf(
        n,
        TranscriptEvent {
            at_unix_ms: 1,
            update: u,
        },
    )
}

impl H {
    fn statuses(&self) -> Vec<Status> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Status(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
    fn finals(&self) -> Vec<Status> {
        self.statuses()
            .into_iter()
            .filter(|s| s.is_final())
            .collect()
    }
    fn outcomes(&self) -> Vec<Option<String>> {
        self.recorder
            .requests()
            .iter()
            .map(|r| r.outcome.clone())
            .collect()
    }
}

#[test]
fn a_typed_request_replaces_one_waiting_on_its_prompt_and_nothing_is_sent_twice() {
    // The link route: the conversation opens and the text is set, then the
    // send asks.
    // (The API route asks first and is off: its yes sends nothing.)
    let mut h = harness_with(ExecMode::Drive, false);
    h.confirmer.at.store(2, Ordering::SeqCst);
    h.session
        .handle(Input::Typed("send hello to maria garcia in fixture".into()));
    assert_eq!(h.confirmer.asked.load(Ordering::SeqCst), 2);
    // The step asked about was declined and never sent; the request ended
    // as replaced, with no final status of its own.
    assert!(h.world.sent_messages().is_empty());
    assert!(h.finals().is_empty(), "{:?}", h.statuses());
    let first = &h.recorder.requests()[0];
    assert_eq!(first.outcome.as_deref(), Some("replaced"));
    assert!(!first.ok);
    assert!(reflex_app::outcome::ALL.contains(&"replaced"));
    // What it had done stays in the record, one action per step delivered,
    // none of them twice, and nothing was undone.
    let actions: Vec<_> = h
        .recorder
        .records()
        .into_iter()
        .filter(|r| r.kind == ActionKind::Run)
        .collect();
    let delivered = actions.iter().filter(|a| a.ok).count();
    assert!(delivered >= 2, "{actions:?}");
    assert_eq!(
        h.world.open_conversation().map(|c| c.name),
        Some("Maria Garcia")
    );
    // The declined send is the last step, not delivered.
    assert!(!actions.last().unwrap().ok, "{actions:?}");
    let mut steps: Vec<String> = actions
        .iter()
        .map(|a| format!("{} {:?}", a.step_index, a.action))
        .collect();
    let n = steps.len();
    steps.sort();
    steps.dedup();
    assert_eq!(steps.len(), n, "a step was sent twice: {actions:?}");
    assert!(!actions
        .iter()
        .any(|a| matches!(a.action, StepAction::Quit(_))));
    // The new request runs at once.
    h.session.handle(Input::Typed("what time is it".into()));
    assert_eq!(h.finals().len(), 1);
    assert_eq!(h.recorder.requests().len(), 2);
    assert_eq!(h.recorder.requests()[1].outcome.as_deref(), Some("done"));
}

#[test]
fn a_new_press_replaces_a_press_still_waiting_for_its_final() {
    let mut h = harness(ExecMode::Drive);
    h.session.handle(Input::TalkDown);
    h.session.handle(ev(
        1,
        TranscriptUpdate::Partial("search the fixture for maria".into()),
    ));
    h.session.handle(Input::TalkUp);
    h.events.lock().unwrap().clear();
    let stops = h.mic.stops.load(Ordering::SeqCst);
    // The final has not come: a new press.
    h.session.handle(Input::TalkDown);
    assert!(h.mic.stops.load(Ordering::SeqCst) > stops);
    // Straight to listening: no final status for the replaced press.
    assert_eq!(h.statuses(), vec![Status::Listening]);
    assert_eq!(h.outcomes(), vec![Some("replaced".to_owned())]);
    // Its late final is dropped: nothing runs for it.
    h.session
        .handle(ev(1, TranscriptUpdate::final_text("quit the fixture app")));
    assert!(h.world.model().running());
    assert_eq!(h.recorder.requests().len(), 1);
    // The new press is heard as usual.
    h.session.handle(Input::TalkUp);
    h.session.handle(ev(2, TranscriptUpdate::EndOfUtterance));
    h.session
        .handle(ev(2, TranscriptUpdate::final_text("what time is it")));
    assert_eq!(h.recorder.requests().len(), 2);
    assert_eq!(h.recorder.requests()[1].outcome.as_deref(), Some("done"));
}

#[test]
fn a_press_that_heard_nothing_leaves_no_record_when_replaced() {
    let mut h = harness(ExecMode::Drive);
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    h.session.handle(Input::TalkDown);
    assert!(h.recorder.requests().is_empty());
    assert!(h.finals().is_empty());
}

#[test]
fn a_repeated_key_down_while_held_replaces_nothing() {
    let mut h = harness(ExecMode::Drive);
    h.session.handle(Input::TalkDown);
    h.session
        .handle(ev(1, TranscriptUpdate::Partial("what time".into())));
    h.session.handle(Input::TalkDown);
    assert!(h.recorder.requests().is_empty());
    // Still the same press: its words arrive and it ends normally.
    h.session.handle(Input::TalkUp);
    h.session
        .handle(ev(1, TranscriptUpdate::final_text("what time is it")));
    assert_eq!(h.outcomes(), vec![Some("done".to_owned())]);
}

#[test]
fn a_hidden_launch_of_the_replaced_request_is_undone() {
    let mut h = harness(ExecMode::Drive);
    h.session.handle(Input::TalkDown);
    h.session.handle(ev(
        1,
        TranscriptUpdate::Partial("open the fixture app".into()),
    ));
    assert!(!h.apps.launched.lock().unwrap().is_empty(), "prepared");
    // A typed request replaces the press before anything ran.
    h.session.handle(Input::Typed("what time is it".into()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.apps.running.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !h.apps.running.load(Ordering::SeqCst),
        "the launch was undone"
    );
    assert!(!h.apps.quit.lock().unwrap().is_empty());
    assert_eq!(
        h.outcomes(),
        vec![Some("replaced".to_owned()), Some("done".to_owned())]
    );
}

#[test]
fn the_barge_handle_replaces_only_while_busy() {
    let h = harness(ExecMode::DryRun);
    let b = h.session.barge_handle();
    assert!(!b.busy());
    // Nothing runs: no stop, nothing marked.
    b.replace();
    let mut h = h;
    h.session.handle(Input::Typed("what time is it".into()));
    assert_eq!(h.outcomes(), vec![Some("dry_run".to_owned())]);
    assert!(!b.busy());
}
