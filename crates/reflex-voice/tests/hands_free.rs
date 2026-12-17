//! Hands-free listening and mute (README, "Hands-free and mute") against
//! the fake helper fed stepped test audio: offline, no model, no
//! microphone. The fake ends an utterance after 300 ms of silence, as the
//! streaming model does in a long press, and shows one word of its script
//! per 100 ms of sound.

use reflex_voice::{
    HandsFreeEvent, HelperCommand, Input, LocalTranscriber, NoSpeechReason, Transcriber,
    TranscriptEvent, TranscriptUpdate,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

/// Sound and silence in turn, in ms: `[(sound, silence), ...]`.
fn audio(parts: &[(usize, usize)]) -> Input {
    let mut v = Vec::new();
    for &(sound, silence) in parts {
        v.extend(std::iter::repeat_n(0.5f32, sound * 16));
        v.extend(std::iter::repeat_n(0.0f32, silence * 16));
    }
    Input::Samples(Arc::from(v))
}

fn fake(script: &str, input: Input) -> LocalTranscriber {
    let args = [
        "--script",
        script,
        "--ms-per-word",
        "100",
        "--eou-on-silence-ms",
        "300",
    ];
    let t = LocalTranscriber::with_command(
        HelperCommand {
            program: env!("CARGO_BIN_EXE_reflex-voice-fake-helper").into(),
            args: args.iter().map(Into::into).collect(),
        },
        input,
        20,
    )
    .expect("fake helper starts");
    t.wait_ready(WAIT).unwrap();
    t.set_stepped_feed(true);
    t
}

fn step(t: &LocalTranscriber, ms: u32) {
    t.step_feed(ms, WAIT);
}

/// A compact view of a hands-free event.
fn show(e: &HandsFreeEvent) -> String {
    match e {
        HandsFreeEvent::Listening(on) => format!("listening {on}"),
        HandsFreeEvent::Transcript(TranscriptEvent { update, .. }) => match update {
            TranscriptUpdate::Partial(s) => format!("partial {s}"),
            TranscriptUpdate::EndOfUtterance => "eou".into(),
            TranscriptUpdate::Heard(s) => format!("heard {s}"),
            TranscriptUpdate::Final { text, .. } => format!("final {text}"),
        },
    }
}

fn next(rx: &Receiver<HandsFreeEvent>) -> String {
    show(&rx.recv_timeout(WAIT).expect("a hands-free event"))
}

/// Every event up to and including the next `Listening(false)`.
fn until_off(rx: &Receiver<HandsFreeEvent>) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let e = next(rx);
        let off = e == "listening false";
        out.push(e);
        if off {
            return out;
        }
    }
}

/// A key press's events until its channel closes.
fn collect(rx: &Receiver<TranscriptEvent>) -> Vec<TranscriptUpdate> {
    let deadline = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(e) => out.push(e.update),
            Err(RecvTimeoutError::Disconnected) => return out,
            Err(RecvTimeoutError::Timeout) => panic!("channel did not close; got {out:?}"),
        }
    }
}

fn final_text(events: &[TranscriptUpdate]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            TranscriptUpdate::Final { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn hands_free_is_off_by_default() {
    let t = fake("reflex open slack", audio(&[(300, 400)]));
    let hf = t.hands_free_events();
    // Starting a run would have said so before this returned.
    assert_eq!(hf.try_recv(), Err(TryRecvError::Empty));
    assert!(!t.is_listening());
    assert!(!t.is_capturing());
}

#[test]
fn only_utterances_with_the_wake_phrase_come_back_without_it() {
    // "reflex open slack", a pause, "hello there" (no wake phrase), a
    // pause, then "so reflex quit" (text before the wake phrase).
    let t = fake(
        "reflex open slack hello there so reflex quit",
        audio(&[(300, 400), (200, 400), (300, 400)]),
    );
    t.set_hands_free(true);
    let hf = t.hands_free_events();
    assert_eq!(next(&hf), "listening true");
    assert!(t.is_listening());
    assert!(t.is_capturing());
    step(&t, 700);
    assert_eq!(next(&hf), "eou");
    assert_eq!(next(&hf), "final open slack");
    step(&t, 600 + 700);
    t.set_hands_free(false);
    assert!(!t.is_listening());
    // "hello there" was dropped: nothing between the two commands.
    assert_eq!(until_off(&hf), ["eou", "final quit", "listening false"]);
}

#[test]
fn silence_and_room_talk_give_nothing() {
    let t = fake("hello there", audio(&[(0, 500), (200, 400)]));
    t.set_hands_free(true);
    let hf = t.hands_free_events();
    assert_eq!(next(&hf), "listening true");
    step(&t, 1100);
    t.set_hands_free(false);
    assert_eq!(until_off(&hf), ["listening false"]);
}

#[test]
fn the_wake_phrase_is_configurable() {
    let t = fake(
        "reflex quit hey computer open mail",
        audio(&[(200, 400), (400, 400)]),
    );
    t.set_wake_phrase("hey computer");
    t.set_hands_free(true);
    let hf = t.hands_free_events();
    assert_eq!(next(&hf), "listening true");
    step(&t, 1400);
    t.set_hands_free(false);
    assert_eq!(
        until_off(&hf),
        ["eou", "final open mail", "listening false"]
    );
}

#[test]
fn a_key_press_ends_the_run_and_listening_resumes_after_it() {
    let t = fake("reflex open slack", audio(&[(300, 400)]));
    t.set_hands_free(true);
    let hf = t.hands_free_events();
    assert_eq!(next(&hf), "listening true");
    step(&t, 100);
    // Key down: the run ends (its words lacked a command after the wake
    // phrase: nothing comes back), the press records from its own start.
    let rx = t.start().unwrap();
    assert!(!t.is_listening());
    assert_eq!(until_off(&hf), ["listening false"]);
    step(&t, 300);
    t.stop();
    step(&t, 500);
    assert_eq!(final_text(&collect(&rx)), ["reflex open slack"]);
    // Done: hands-free listening starts again.
    assert_eq!(next(&hf), "listening true");
    assert!(t.is_listening());
    // A key up with no key press held does not touch the run.
    t.stop();
    t.cancel();
    assert!(t.is_listening());
}

#[test]
fn a_press_while_muted_captures_nothing_and_says_why() {
    let t = fake("one two three", audio(&[(300, 400)]));
    t.set_release_tail_ms(0);
    t.set_muted(true);
    assert!(t.is_muted());
    let rx = t.start().unwrap();
    assert!(!t.is_capturing());
    assert_eq!(t.last_no_speech_reason(), Some(NoSpeechReason::Muted));
    t.stop();
    // The result of a press with no speech: end of utterance, empty final.
    assert_eq!(
        collect(&rx),
        [
            TranscriptUpdate::EndOfUtterance,
            TranscriptUpdate::final_text("")
        ]
    );
    assert_eq!(t.last_utterance_audio(), None);

    // Unmuted, the next press listens again.
    t.set_muted(false);
    let rx = t.start().unwrap();
    assert_eq!(t.last_no_speech_reason(), None);
    step(&t, 300);
    t.stop();
    assert_eq!(final_text(&collect(&rx)), ["one two three"]);
}

#[test]
fn muting_ends_a_press_and_a_run_at_once() {
    let t = fake("reflex open slack", audio(&[(300, 400)]));
    // A held press: capture ends at once, with what was heard.
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    step(&t, 150);
    t.set_muted(true);
    assert!(!t.is_capturing());
    assert_eq!(final_text(&collect(&rx)), ["reflex"]);

    // Hands-free: muted, no run; unmuted, it starts again.
    t.set_hands_free(true);
    let hf = t.hands_free_events();
    assert_eq!(hf.try_recv(), Err(TryRecvError::Empty));
    assert!(!t.is_listening());
    t.set_muted(false);
    assert_eq!(next(&hf), "listening true");
    step(&t, 100);
    t.set_muted(true);
    assert!(!t.is_listening());
    assert!(!t.is_capturing());
    assert_eq!(until_off(&hf), ["listening false"]);
}
