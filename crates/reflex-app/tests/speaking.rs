//! Reflex's own voice (`speaking`) keeps the microphone closed, and the
//! `speed_mode` and `background_mode` settings rebuild the executor at
//! once. A fake microphone against the headless fixture world: nothing is
//! heard, nothing real is touched.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::settings::SessionSetting;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_types::{
    AudioClip, Confirmer, ExecMode, GateDecision, SpeedMode, Transcriber, TranscriptEvent,
    TranscriptUpdate, UtteranceSound, VoiceError,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A microphone that counts how often it was opened and stopped.
#[derive(Default)]
struct Mic {
    open: Mutex<Option<Sender<TranscriptEvent>>>,
    starts: AtomicUsize,
    stops: AtomicUsize,
}

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        *self.open.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

struct Yes;
impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

fn harness(mode: ExecMode) -> (Session, Arc<Mic>, Arc<MemoryRecorder>) {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mic = Arc::new(Mic::default());
    // No API route: messages go through the link route's three steps.
    world.set_api_enabled(false);
    let mut parts = fixture_parts(world, mode, Arc::new(Yes), recorder.clone()).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.transcriber = Some(mic.clone());
    let sink = Arc::new(|_: UiEvent| {});
    (Session::new(parts, sink).unwrap(), mic, recorder)
}

fn heard(s: &mut Session, update: TranscriptUpdate) {
    s.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: 1,
        update,
    }));
}

#[test]
fn the_microphone_stays_closed_while_reflex_speaks() {
    let (mut s, mic, recorder) = harness(ExecMode::DryRun);
    s.handle(Input::Speaking(true));
    s.handle(Input::TalkDown);
    s.handle(Input::TalkUp);
    assert_eq!(mic.starts.load(Ordering::SeqCst), 0, "never opened");
    assert!(recorder.requests().is_empty(), "no request");
    s.handle(Input::Speaking(false));
    s.handle(Input::TalkDown);
    assert_eq!(mic.starts.load(Ordering::SeqCst), 1, "opens again after");
}

#[test]
fn a_press_being_heard_when_reflex_starts_speaking_is_dropped() {
    let (mut s, mic, recorder) = harness(ExecMode::DryRun);
    s.handle(Input::TalkDown);
    heard(&mut s, TranscriptUpdate::Partial("mute fix".into()));
    s.handle(Input::Speaking(true));
    assert!(mic.stops.load(Ordering::SeqCst) >= 1, "microphone stopped");
    // What the microphone delivers after that runs nothing.
    s.handle(Input::TalkUp);
    heard(&mut s, TranscriptUpdate::EndOfUtterance);
    heard(&mut s, TranscriptUpdate::Final("mute fixture".into()));
    s.handle(Input::TranscriptClosed(1));
    assert!(
        recorder.records().is_empty(),
        "nothing ran: {:?}",
        recorder.records()
    );
}

#[test]
fn background_mode_switches_real_input_to_acting_inside_the_app() {
    let (mut s, _mic, recorder) = harness(ExecMode::Drive);
    s.handle(Input::Setting(SessionSetting::Background(true)));
    s.handle(Input::Typed("mute fixture".into()));
    let modes: Vec<ExecMode> = recorder.records().iter().map(|r| r.mode).collect();
    assert!(!modes.is_empty());
    assert!(
        modes.iter().all(|m| *m == ExecMode::Background),
        "{modes:?}"
    );
    // A dry run stays a dry run.
    s.handle(Input::SetMode(ExecMode::DryRun));
    recorder.clear();
    s.handle(Input::Typed("unmute fixture".into()));
    assert!(recorder
        .records()
        .iter()
        .all(|r| r.mode == ExecMode::DryRun));
}

#[test]
fn speed_mode_changes_the_pause_between_steps() {
    // A routine of more than one step: the pause follows each passed step
    // but the last.
    let text = "send hello there to maria garcia in fixture";
    let timed = |speed: SpeedMode| {
        let (mut s, _mic, recorder) = harness(ExecMode::Drive);
        s.handle(Input::Setting(SessionSetting::Speed(speed)));
        let t = Instant::now();
        s.handle(Input::Typed(text.into()));
        let steps = recorder.records().len();
        (t.elapsed(), steps)
    };
    let (fast, n) = timed(SpeedMode::Fast);
    assert!(n >= 2, "{n} steps");
    let (slow, _) = timed(SpeedMode::Deliberate);
    assert!(
        slow >= fast + std::time::Duration::from_millis(500),
        "deliberate {slow:?}, fast {fast:?}"
    );
}
