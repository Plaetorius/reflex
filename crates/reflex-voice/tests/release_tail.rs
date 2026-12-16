//! The release tail (README, "Release tail") against the fake helper and the
//! test audio source: offline, no model, no microphone.
//!
//! The fake helper shows one word of its script per 100 ms of sound fed. A
//! press plays 300 ms of sound and the key goes up at 150 ms: the last word
//! is still being said at key up and ends 150 ms after it.
//!
//! No test here depends on how fast the machine is. Fed presses are stepped
//! ([`LocalTranscriber::set_stepped_feed`]): audio goes to the helper only
//! when a test calls [`step`], so how much was fed at key up, in a tail or at
//! a cancel is exact, and a tail never runs out on its own while a test
//! looks at it. Microphone presses wait on the helper's words, and the tail
//! that must be cut runs for minutes unless something cuts it.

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

/// A fake fed `speech(ms)`, stepped.
fn stepped(ms: usize) -> LocalTranscriber {
    let t = fake(&[], speech(ms));
    t.set_stepped_feed(true);
    t
}

/// 16 kHz samples: `ms` of sound, then silence.
fn speech(ms: usize) -> Input {
    Input::Samples(Arc::from(vec![0.5f32; ms * 16]))
}

/// Feeds `ms` more of the live press (no further than its tail): returns
/// the ms fed in that press so far.
fn step(t: &LocalTranscriber, ms: u32) -> u64 {
    t.step_feed(ms, WAIT) / 16
}

/// Everything until the channel closes.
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

fn final_text(events: &[TranscriptUpdate]) -> String {
    let f: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            TranscriptUpdate::Final { text: s, .. } if !s.is_empty() => Some(s.as_str()),
            _ => None,
        })
        .collect();
    f.join(" ")
}

/// Waits for a partial of at least `n` words. Only while the key is held
/// (partials after key up are dropped).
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

fn clip_ms(t: &LocalTranscriber) -> usize {
    t.last_utterance_audio().expect("clip").samples.len() / 16
}

/// A stepped press: `held` ms fed, key up, then the tail fed in full.
fn press(t: &LocalTranscriber, held: u32) -> String {
    let rx = t.start().unwrap();
    assert_eq!(step(t, held), u64::from(held));
    t.stop();
    step(t, 500);
    assert!(t.wait_capture_ended(WAIT));
    final_text(&collect(&rx))
}

#[test]
fn a_word_ending_after_key_up_is_whole_with_the_tail_and_cut_without() {
    let t = stepped(300);
    t.set_release_tail_ms(250);
    assert_eq!(press(&t, 150), SCRIPT);
    assert_eq!(t.last_release_tail_ms(), Some(250));
    // Same press, same clip: the tail's audio is in it, all of it.
    assert_eq!(clip_ms(&t), 150 + 250);

    t.set_release_tail_ms(0);
    assert_eq!(press(&t, 150), "one");
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(clip_ms(&t), 150);
}

#[test]
fn capture_is_reported_until_the_tail_ends() {
    let t = stepped(300);
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    assert!(t.is_capturing());
    step(&t, 150);
    t.stop();
    // Still recording during the tail, until its last sample is fed.
    assert!(t.is_capturing());
    assert_eq!(step(&t, 200), 350);
    assert!(t.is_capturing());
    // Nothing final while capturing.
    let early: Vec<TranscriptUpdate> = rx.try_iter().map(|e| e.update).collect();
    assert!(final_text(&early).is_empty(), "{early:?}");
    // The tail ends at 250 ms however much more is allowed.
    assert_eq!(step(&t, 500), 400);
    assert!(t.wait_capture_ended(WAIT));
    assert!(!t.is_capturing());
    // The final comes after capture ended.
    assert_eq!(final_text(&collect(&rx)), SCRIPT);
    assert_eq!(clip_ms(&t), 400);
}

#[test]
fn no_tail_when_speech_had_ended_at_key_up() {
    let t = stepped(300);
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    // 200 ms of silence after the sound before key up.
    step(&t, 500);
    t.stop();
    // No step after key up: capture can only end because the helper gave
    // no tail.
    assert!(t.wait_capture_ended(WAIT));
    assert_eq!(final_text(&collect(&rx)), SCRIPT);
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(clip_ms(&t), 500);
}

#[test]
fn a_cancel_has_no_tail() {
    let t = stepped(300);
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    step(&t, 150);
    t.cancel();
    assert!(!t.is_capturing());
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(final_text(&collect(&rx)), "one");
    assert_eq!(clip_ms(&t), 150);
}

#[test]
fn a_cancel_during_the_tail_stops_it_at_once() {
    let t = stepped(300);
    t.set_release_tail_ms(500);
    let rx = t.start().unwrap();
    step(&t, 150);
    t.stop();
    assert_eq!(step(&t, 110), 260);
    assert!(t.is_capturing());
    t.cancel();
    assert!(!t.is_capturing());
    // Cut 110 ms into the tail: two words, never three.
    assert_eq!(final_text(&collect(&rx)), "one two");
    assert_eq!(clip_ms(&t), 260);
}

#[test]
fn key_down_during_the_tail_ends_it_and_starts_a_clean_press() {
    let t = stepped(300);
    t.set_release_tail_ms(500);
    let first = t.start().unwrap();
    step(&t, 150);
    t.stop();
    assert_eq!(step(&t, 110), 260);
    assert!(t.is_capturing());
    // Key down again while the first press is in its tail.
    let second = t.start().unwrap();
    assert_eq!(final_text(&collect(&first)), "one two");
    assert_eq!(clip_ms(&t), 260);
    // The second press hears its own audio from its start, whole.
    assert_eq!(step(&t, 400), 400);
    t.stop();
    // Silence at key up: no tail, capture ends with no further step.
    assert!(t.wait_capture_ended(WAIT));
    assert_eq!(final_text(&collect(&second)), SCRIPT);
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(clip_ms(&t), 400);
}

#[test]
fn microphone_tail_is_reported_and_kept_in_the_capture_line() {
    let t = fake(&[], Input::Microphone);
    t.set_release_tail_ms(250);
    let rx = t.start().unwrap();
    wait_words(&rx, 1);
    let up = Instant::now();
    t.stop();
    // The fake's tail starts when it reads the key up, after `up`, and
    // lasts 250 ms: capture cannot end sooner, however slow the machine.
    assert!(t.wait_capture_ended(WAIT));
    assert!(up.elapsed() >= Duration::from_millis(250));
    assert!(!t.is_capturing());
    // How many words the tail adds depends on the fake's 100 ms ticks.
    assert!(final_text(&collect(&rx)).starts_with("one"));
    assert_eq!(t.last_release_tail_ms(), Some(250));
    let c = t.last_capture().expect("capture line");
    assert_eq!(c.release_tail_ms, Some(250));
}

#[test]
fn microphone_cancel_and_key_down_end_the_tail() {
    // A granted tail would run ten minutes: only a cancel or a key down
    // ends it within these tests' waits.
    let t = fake(&["--mic-tail-timer-ms", "600000"], Input::Microphone);
    t.set_release_tail_ms(500);

    // Cancel: no tail at all.
    let rx = t.start().unwrap();
    wait_words(&rx, 1);
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    collect(&rx);
    assert_eq!(t.last_release_tail_ms(), Some(0));
    assert_eq!(
        t.last_capture().expect("capture line").release_tail_ms,
        Some(0)
    );

    // Cancel during a tail.
    let rx = t.start().unwrap();
    wait_words(&rx, 1);
    t.stop();
    assert!(t.is_capturing());
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    collect(&rx);
    assert_eq!(t.last_release_tail_ms(), Some(500));

    // Key down during a tail: the first press ends, the second records.
    let first = t.start().unwrap();
    wait_words(&first, 1);
    t.stop();
    assert!(t.is_capturing());
    let second = t.start().unwrap();
    collect(&first);
    assert!(t.is_capturing());
    wait_words(&second, 1);
    t.cancel();
    assert!(t.wait_capture_ended(WAIT));
    collect(&second);
}
