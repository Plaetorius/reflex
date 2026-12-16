//! The release tail (README, "Release tail") against the fake helper and the
//! test audio source: offline, no model, no microphone.
//!
//! The fake helper shows one word of its script per 100 ms of sound fed. A
//! press plays 300 ms of sound and the key goes up at 150 ms: the last word
//! is still being said at key up and ends 150 ms after it.

use reflex_voice::{
    HelperCommand, Input, LocalTranscriber, Transcriber, TranscriptEvent, TranscriptUpdate,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);
const SCRIPT: &str = "one two three";

fn fake(args: &[&str], input: Input) -> LocalTranscriber {
    let mut all = vec!["--script", SCRIPT, "--ms-per-word", "100"];
    all.extend_from_slice(args);
    let t = LocalTranscriber::with_command(
        HelperCommand {
            program: env!("CARGO_BIN_EXE_reflex-voice-fake-helper").into(),
            args: all.iter().map(Into::into).collect(),
        },
        input,
        20,
    )
    .expect("fake helper starts");
    t.wait_ready(WAIT).unwrap();
    t
}

/// 16 kHz samples: `ms` of sound, then silence.
fn speech(ms: usize) -> Input {
    Input::Samples(Arc::from(vec![0.5f32; ms * 16]))
}

/// Everything until the channel closes, with the time each event arrived.
fn collect(rx: &Receiver<TranscriptEvent>) -> Vec<(Instant, TranscriptUpdate)> {
    let deadline = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(e) => out.push((Instant::now(), e.update)),
            Err(RecvTimeoutError::Disconnected) => return out,
            Err(RecvTimeoutError::Timeout) => panic!("channel did not close; got {out:?}"),
        }
    }
}

fn final_text(events: &[(Instant, TranscriptUpdate)]) -> String {
    let f: Vec<&str> = events
        .iter()
        .filter_map(|(_, e)| match e {
            TranscriptUpdate::Final(s) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        })
        .collect();
    f.join(" ")
}

fn final_at(events: &[(Instant, TranscriptUpdate)]) -> Instant {
    events
        .iter()
        .find(|(_, e)| matches!(e, TranscriptUpdate::Final(_)))
        .map(|(at, _)| *at)
        .expect("a final")
}

/// A press held `hold`, released with [`Transcriber::stop`]: its final
/// text and the time from key up to the final.
fn press(t: &LocalTranscriber, hold: Duration) -> (String, Duration) {
    let rx = t.start().unwrap();
    std::thread::sleep(hold);
    let up = Instant::now();
    t.stop();
    let ev = collect(&rx);
    (final_text(&ev), final_at(&ev) - up)
}

#[test]
fn a_word_ending_after_key_up_is_whole_with_the_tail_and_cut_without() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(250);
    let (text, _) = press(&t, Duration::from_millis(150));
    assert_eq!(text, SCRIPT);
    assert_eq!(t.last_release_tail_ms(), Some(250));
    // Same press, same clip: the tail's audio is in it.
    let clip = t.last_utterance_audio().expect("clip");
    assert!(clip.samples.len() >= 300 * 16, "{}", clip.samples.len());

    t.set_release_tail_ms(0);
    let (text, _) = press(&t, Duration::from_millis(150));
    assert_eq!(text, "one");
    assert_eq!(t.last_release_tail_ms(), Some(0));
}

#[test]
fn capture_is_reported_until_the_tail_ends() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    assert!(t.is_capturing());
    std::thread::sleep(Duration::from_millis(150));
    let up = Instant::now();
    t.stop();
    // Still recording during the tail.
    assert!(t.is_capturing());
    assert!(t.wait_capture_ended(WAIT));
    let ended = up.elapsed();
    assert!(!t.is_capturing());
    assert!(
        ended >= Duration::from_millis(200) && ended < Duration::from_millis(600),
        "{ended:?}"
    );
    let ev = collect(&rx);
    // The final comes after capture ended.
    assert!(final_at(&ev) - up >= ended);
    assert_eq!(final_text(&ev), SCRIPT);
}

#[test]
fn no_tail_when_speech_had_ended_at_key_up() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(500);
    // 200 ms of silence after the sound before key up.
    let (text, after_up) = press(&t, Duration::from_millis(500));
    assert_eq!(text, SCRIPT);
    assert_eq!(t.last_release_tail_ms(), Some(0));
    // The final waits for no tail: far below 500 ms.
    assert!(after_up < Duration::from_millis(250), "{after_up:?}");
}

#[test]
fn a_cancel_has_no_tail() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    t.cancel();
    assert!(!t.is_capturing());
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(final_text(&collect(&rx)), "one");
}

#[test]
fn a_cancel_during_the_tail_stops_it_at_once() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    t.stop();
    std::thread::sleep(Duration::from_millis(110));
    assert!(t.is_capturing());
    t.cancel();
    assert!(!t.is_capturing());
    // Cut about 110 ms into the tail: two words, never three.
    assert_eq!(final_text(&collect(&rx)), "one two");
}

#[test]
fn key_down_during_the_tail_ends_it_and_starts_a_clean_press() {
    let t = fake(&[], speech(300));
    t.set_release_tail_ms(500);
    let first = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    t.stop();
    std::thread::sleep(Duration::from_millis(110));
    assert!(t.is_capturing());
    // Key down again while the first press is in its tail.
    let second = t.start().unwrap();
    let ev = collect(&first);
    assert_eq!(final_text(&ev), "one two");
    std::thread::sleep(Duration::from_millis(400));
    let up = Instant::now();
    t.stop();
    let ev = collect(&second);
    // The second press heard its own audio from its start, whole.
    assert_eq!(final_text(&ev), SCRIPT);
    assert!(final_at(&ev) - up < Duration::from_millis(250));
    assert!(!t.is_capturing());
}

#[test]
fn microphone_tail_is_reported_and_kept_in_the_capture_line() {
    let t = fake(&[], Input::Microphone);
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let up = Instant::now();
    t.stop();
    assert!(t.is_capturing());
    assert!(t.wait_capture_ended(WAIT));
    assert!(up.elapsed() >= Duration::from_millis(200));
    let ev = collect(&rx);
    assert!(final_at(&ev) - up >= Duration::from_millis(200));
    assert_eq!(t.last_release_tail_ms(), Some(250));
    let c = t.last_capture().expect("capture line");
    assert_eq!(c.release_tail_ms, Some(250));
}

#[test]
fn microphone_cancel_and_key_down_end_the_tail() {
    let t = fake(&[], Input::Microphone);
    t.set_release_tail_ms(500);
    // Cancel: no tail at all.
    let rx = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let up = Instant::now();
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    collect(&rx);
    assert!(
        up.elapsed() < Duration::from_millis(300),
        "{:?}",
        up.elapsed()
    );
    assert_eq!(t.last_release_tail_ms(), Some(0));

    // Cancel during a tail.
    let rx = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let up = Instant::now();
    t.stop();
    std::thread::sleep(Duration::from_millis(50));
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    assert!(
        up.elapsed() < Duration::from_millis(300),
        "{:?}",
        up.elapsed()
    );
    collect(&rx);

    // Key down during a tail: the first press ends, the second records.
    let first = t.start().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    t.stop();
    std::thread::sleep(Duration::from_millis(50));
    let second = t.start().unwrap();
    collect(&first);
    assert!(t.is_capturing());
    std::thread::sleep(Duration::from_millis(250));
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    collect(&second);
}
