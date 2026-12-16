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
/// A script long enough that a whole 500 ms tail after the first word
/// always adds words: a press released after `one` reaches at least six
/// words when its tail runs out, so a tail cut sooner is plain in the text
/// however late the test thread acts within that tail.
const LONG: &str = "one two three four five six seven eight nine ten";

fn fake(args: &[&str], input: Input) -> LocalTranscriber {
    fake_saying(SCRIPT, args, input)
}

fn fake_saying(script: &str, args: &[&str], input: Input) -> LocalTranscriber {
    let mut all = vec!["--script", script, "--ms-per-word", "100"];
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

/// Waits for a partial of at least `n` words: at least `n` × 100 ms of sound
/// was fed. Only while the key is held (partials after key up are dropped).
fn wait_words(rx: &Receiver<TranscriptEvent>, n: usize) {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left).expect("a partial").update {
            TranscriptUpdate::Partial(s) if s.split_whitespace().count() >= n => return,
            _ => {}
        }
    }
}

/// The first `n` words of `script`.
fn words(script: &str, n: usize) -> String {
    script
        .split_whitespace()
        .take(n)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The latest press's audio, in whole 100 ms words of sound (all of
/// `speech(1000)` is sound): what its final must say.
fn clip_words(t: &LocalTranscriber) -> usize {
    t.last_utterance_audio()
        .expect("clip")
        .samples
        .len()
        .min(1000 * 16)
        / 1600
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
    // Sound all through, so the helper grants the tail however late the
    // key goes up; the longest tail, so the check just after key up lands
    // inside it.
    let t = fake(&[], speech(1000));
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    assert!(t.is_capturing());
    // Key up once a word was heard: at least 100 ms were fed.
    wait_words(&rx, 1);
    let up = Instant::now();
    t.stop();
    // Still recording during the tail.
    assert!(t.is_capturing());
    assert!(t.wait_capture_ended(WAIT));
    let ended = up.elapsed();
    assert!(!t.is_capturing());
    let ev = collect(&rx);
    // Capture ended when the whole tail was fed, not at key up: the clip
    // is what was fed by key up (100 ms at least) and then 500 ms more.
    assert_eq!(t.last_release_tail_ms(), Some(500));
    let clip = t.last_utterance_audio().expect("clip").samples.len();
    assert!(clip >= (100 + 500) * 16, "{clip}");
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
    // No sleeps: the tail is the longest there is, and the cancel follows
    // key up at once, so it lands inside the tail unless the test thread
    // stalls for most of 500 ms. Sound all through, so the tail is granted.
    let t = fake_saying(LONG, &[], speech(1000));
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    // Key up once a word was heard: 100 ms fed at least, so the whole
    // tail would reach six words.
    wait_words(&rx, 1);
    t.stop();
    assert!(t.is_capturing());
    t.cancel();
    assert!(!t.is_capturing());
    let text = final_text(&collect(&rx));
    // The final is exactly the audio fed until the cancel ...
    let n = clip_words(&t);
    assert_eq!(text, words(LONG, n));
    // ... which stopped well short of the whole tail.
    assert!((1..6).contains(&n), "{text:?}");
}

#[test]
fn key_down_during_the_tail_ends_it_and_starts_a_clean_press() {
    let t = fake_saying(LONG, &[], speech(1000));
    t.set_release_tail_ms(500);
    let first = t.start().unwrap();
    wait_words(&first, 1);
    t.stop();
    assert!(t.is_capturing());
    // Key down again at once, while the first press is in its tail.
    let second = t.start().unwrap();
    let ev = collect(&first);
    // The first press ended there: its final is its audio, short of the
    // whole tail (see `a_cancel_during_the_tail_stops_it_at_once`). Its
    // clip came before the second press's audio began.
    let n = clip_words(&t);
    assert_eq!(final_text(&ev), words(LONG, n));
    assert!((1..6).contains(&n), "{:?}", final_text(&ev));
    // The second press hears its own audio from its start: all ten words
    // need the whole second of sound, so none of it went to the first.
    wait_words(&second, 10);
    t.stop();
    let ev = collect(&second);
    assert_eq!(final_text(&ev), LONG);
    // Its final comes after its capture ended.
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
