//! `LocalTranscriber` against the fake helper: offline, no model, no
//! microphone.

use reflex_voice::{
    HelperCommand, HelperHealth, Input, LocalTranscriber, MicPermission, Readiness, Transcriber,
    TranscriberConfig, TranscriptEvent, TranscriptUpdate, VoiceError,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use TranscriptUpdate::*;

const WAIT: Duration = Duration::from_secs(10);

fn fake(args: &[&str], input: Input) -> LocalTranscriber {
    LocalTranscriber::with_command(
        HelperCommand {
            program: env!("CARGO_BIN_EXE_reflex-voice-fake-helper").into(),
            args: args.iter().map(Into::into).collect(),
        },
        input,
        20,
    )
    .expect("fake helper starts")
}

/// 16 kHz samples: `ms` of "speech" (non-silent) then silence.
fn speech(ms: usize) -> Input {
    Input::Samples(Arc::from(vec![0.5f32; ms * 16]))
}

fn silence() -> Input {
    Input::Samples(Arc::from(Vec::<f32>::new()))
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

/// Checks the order TranscriptEvent promises: per utterance, partials, one
/// end of utterance, an optional heard, one final.
fn assert_well_formed(events: &[TranscriptUpdate]) {
    let mut in_eou = false;
    let mut heard = false;
    for e in events {
        assert!(
            !heard || matches!(e, Final { .. }),
            "heard not followed by a final: {events:?}"
        );
        match e {
            Partial(_) => assert!(!in_eou, "partial after end of utterance: {events:?}"),
            EndOfUtterance => {
                assert!(!in_eou, "two ends of utterance: {events:?}");
                in_eou = true;
            }
            Heard(_) => {
                assert!(in_eou, "heard without end of utterance: {events:?}");
                heard = true;
            }
            Final { .. } => {
                assert!(in_eou, "final without end of utterance: {events:?}");
                in_eou = false;
                heard = false;
            }
        }
    }
    assert!(!in_eou, "end of utterance without final: {events:?}");
}

fn finals(events: &[TranscriptUpdate]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Final { text: t, .. } => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn press_speak_release_gives_partials_eou_final_and_clip() {
    let t = fake(&[], speech(400));
    t.wait_ready(WAIT).unwrap();
    assert!(t.last_utterance_audio().is_none());
    let rx = t.start().unwrap();
    let ev = hold_for(&t, &rx, "open slack");
    assert_well_formed(&ev);
    assert_eq!(ev.first(), Some(&Partial("open".into())), "{ev:?}");
    assert!(ev.contains(&Partial("open slack".into())), "{ev:?}");
    assert_eq!(finals(&ev), vec!["open slack".to_string()]);
    let clip = t.last_utterance_audio().expect("clip after the final");
    assert_eq!(clip.sample_rate, 16_000);
    // At least the 200 ms of "speech" that made the two words were fed.
    assert!(clip.samples.len() >= 200 * 16, "{}", clip.samples.len());
    assert!(clip.samples[..100].iter().all(|&s| s > 16_000));
}

#[test]
fn key_up_sends_end_of_utterance_at_once() {
    let t = fake(&["--final-delay-ms", "500"], speech(300));
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    until_partial(&rx, "open slack");
    let up = Instant::now();
    t.stop();
    // Drain partials; the end of utterance must already be in the channel.
    let mut got_eou = false;
    while let Ok(e) = rx.try_recv() {
        if e.update == EndOfUtterance {
            got_eou = true;
        }
    }
    assert!(got_eou, "no end of utterance right after stop()");
    // The final comes after the helper's 500 ms of "work".
    let rest = collect(&rx);
    assert_eq!(finals(&rest), vec!["open slack".to_string()], "{rest:?}");
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert!(up.elapsed() >= Duration::from_millis(450));
}

/// The final's info: the helper's audio length against the short-press
/// limit, the hypotheses' low confidence; all defaults from a helper that
/// gives no length.
#[test]
fn a_final_says_how_long_the_press_was_and_whether_it_is_short() {
    let info = |args: &[&str], hold: Duration| {
        let t = fake(args, speech(300));
        t.wait_ready(WAIT).unwrap();
        let rx = t.start().unwrap();
        until_partial(&rx, "open slack");
        std::thread::sleep(hold);
        t.stop();
        let ev = collect(&rx);
        let infos: Vec<_> = ev
            .iter()
            .filter_map(|e| match e {
                Final { info, .. } => Some(*info),
                _ => None,
            })
            .collect();
        assert_eq!(infos.len(), 1, "{ev:?}");
        infos[0]
    };
    let short = info(&[], Duration::ZERO);
    assert!(short.audio_ms >= 200 && short.audio_ms < 1200, "{short:?}");
    assert!(short.short && !short.low_confidence, "{short:?}");
    let long = info(&[], Duration::from_millis(1300));
    assert!(long.audio_ms >= 1200, "{long:?}");
    assert!(!long.short, "{long:?}");
}

#[test]
fn tap_with_no_speech_gives_empty_final() {
    let t = fake(&[], silence());
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    t.stop();
    assert_eq!(
        collect(&rx),
        vec![EndOfUtterance, TranscriptUpdate::final_text(String::new())]
    );
}

#[test]
fn second_press_while_finalizing_is_queued() {
    let t = fake(&["--final-delay-ms", "300"], speech(300));
    t.wait_ready(WAIT).unwrap();
    let rx1 = t.start().unwrap();
    let mut e1 = until_partial(&rx1, "open slack");
    t.stop();
    let rx2 = t.start().unwrap();
    let e2 = hold_for(&t, &rx2, "open slack");
    e1.extend(collect(&rx1));
    assert_well_formed(&e1);
    assert_well_formed(&e2);
    assert_eq!(finals(&e1), vec!["open slack".to_string()]);
    assert_eq!(finals(&e2), vec!["open slack".to_string()]);
}

#[test]
fn second_start_without_stop_ends_the_first_press() {
    let t = fake(&[], speech(300));
    t.wait_ready(WAIT).unwrap();
    let rx1 = t.start().unwrap();
    let mut e1 = until_partial(&rx1, "open slack");
    let rx2 = t.start().unwrap();
    let e2 = hold_for(&t, &rx2, "open slack");
    e1.extend(collect(&rx1));
    assert_eq!(finals(&e1), vec!["open slack".to_string()]);
    assert_eq!(finals(&e2), vec!["open slack".to_string()]);
}

#[test]
fn press_before_models_are_loaded_is_transcribed_when_ready() {
    let t = fake(&["--load-ms", "800"], speech(300));
    let rx = t.start().unwrap();
    assert_eq!(t.readiness(), Readiness::Loading);
    // The words come once the models are loaded.
    let ev = hold_for(&t, &rx, "open slack");
    assert_well_formed(&ev);
    assert_eq!(finals(&ev), vec!["open slack".to_string()]);
    assert_eq!(t.readiness(), Readiness::Ready { load_ms: 800 });
}

#[test]
fn model_end_of_utterance_while_held_starts_a_new_utterance() {
    let t = fake(
        &[
            "--script",
            "open slack and mail",
            "--model-eou-after-words",
            "2",
        ],
        speech(500),
    );
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    let ev = hold_for(&t, &rx, "and mail");
    assert_well_formed(&ev);
    assert_eq!(
        finals(&ev),
        vec!["open slack".to_string(), "and mail".to_string()]
    );
}

#[test]
fn helper_death_restarts_with_backoff_then_errors() {
    // Every helper of this test dies at its first key press: three
    // restarts in a row, then speech is off (no restart loop).
    let t = fake(&["--die-on-begin", "1"], speech(300));
    t.wait_ready(WAIT).unwrap();
    for attempt in 1..=3 {
        let rx = t.start().unwrap();
        // The press is lost with the helper: the channel closes.
        let _ = collect(&rx);
        t.wait_ready(WAIT).expect("restarted");
        assert!(
            matches!(t.take_error(), Some(VoiceError::Runtime(m)) if m.contains(&format!("attempt {attempt} of 3"))),
            "{attempt}"
        );
    }
    let rx = t.start().unwrap();
    let _ = collect(&rx);
    let err = t.wait_ready(WAIT).unwrap_err();
    assert!(
        matches!(&err, VoiceError::Runtime(m) if m.contains("after 3 restarts")),
        "{err:?}"
    );
    assert_eq!(t.start().unwrap_err(), err);
}

/// The health events of `t`, as they come.
fn health(t: &LocalTranscriber) -> Receiver<HelperHealth> {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    t.set_health_listener(Some(Arc::new(move |h| {
        let _ = tx.lock().unwrap().send(h);
    })));
    rx
}

#[test]
fn an_idle_helper_that_dies_is_restarted_and_a_press_meanwhile_is_told() {
    // Each helper dies 300 ms after it starts, idle.
    let t = fake(&["--die-after-ms", "300"], speech(300));
    let events = health(&t);
    t.wait_ready(WAIT).unwrap();
    let next = || events.recv_timeout(WAIT).expect("a health event");
    assert_eq!(next(), HelperHealth::Restarting { attempt: 1, of: 3 });
    assert_eq!(next(), HelperHealth::Ready);
    assert_eq!(next(), HelperHealth::Restarting { attempt: 2, of: 3 });
    // During the backoff no helper runs: a key down says so at once.
    assert_eq!(
        t.start().unwrap_err(),
        VoiceError::Runtime(reflex_voice::SPEECH_RESTARTING.into())
    );
    assert!(t.is_restarting());
    assert_eq!(next(), HelperHealth::Ready);
    assert_eq!(next(), HelperHealth::Restarting { attempt: 3, of: 3 });
    assert_eq!(next(), HelperHealth::Ready);
    assert!(matches!(next(), HelperHealth::Failed(m) if m.contains("after 3 restarts")));
    // Bounded: nothing more.
    assert!(events.recv_timeout(Duration::from_secs(3)).is_err());
    assert!(t.start().is_err());
}

#[test]
fn a_dead_helper_whose_pipe_stays_open_is_found_at_the_next_key_down() {
    // The helper exits but a child of it keeps its pipes open: no end of
    // file. The key down finds it dead, and the press is told it restarts.
    let t = fake(&["--orphan-pipe-after-ms", "200"], speech(300));
    let events = health(&t);
    t.wait_ready(WAIT).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert!(events.try_recv().is_err(), "not noticed without a key down");
    // The first restart is immediate: the press goes to the new helper,
    // which may still be loading.
    let rx = t.start();
    assert_eq!(
        events.recv_timeout(WAIT).unwrap(),
        HelperHealth::Restarting { attempt: 1, of: 3 }
    );
    if let Ok(rx) = rx {
        t.stop();
        let _ = collect(&rx);
    }
    t.wait_ready(WAIT).expect("restarted");
}

#[test]
fn restarted_helper_keeps_working() {
    let t = fake(&["--die-on-begin", "2"], speech(300));
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
    let rx = t.start().unwrap();
    let _ = collect(&rx);
    t.wait_ready(WAIT).expect("restarted");
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
}

#[test]
fn microphone_path_with_fake_capture() {
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    assert_eq!(t.mic_permission(), MicPermission::Authorized);
    let rx = t.start().unwrap();
    let ev = hold_for(&t, &rx, "open slack");
    assert_well_formed(&ev);
    assert_eq!(finals(&ev), vec!["open slack".to_string()]);
    assert!(t.last_utterance_audio().is_some());
    // The capture line comes before the final.
    let c = t.last_capture().expect("capture timing");
    assert_eq!(c.first_sample_ms, Some(100.0));
    assert!(c.prepared && c.tail_complete);
    assert!(
        c.to_string()
            .starts_with("key down to first captured sample 100 ms"),
        "{c}"
    );
}

#[test]
fn denied_microphone_closes_the_press_with_not_permitted() {
    let t = fake(&["--mic-status", "denied"], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    assert_eq!(t.mic_permission(), MicPermission::Denied);
    // Asked again at each press (the user may have granted it since): the
    // press opens, records nothing, and closes without any event.
    let rx = t.start().unwrap();
    // The refused press closes its channel by itself; key up after that.
    assert_eq!(collect(&rx), vec![]);
    t.stop();
    assert_eq!(t.take_error(), Some(VoiceError::NotPermitted));
}

#[test]
fn first_press_asks_for_permission_and_the_next_one_records_once_granted() {
    let t = fake(
        &[
            "--mic-status",
            "not_determined",
            "--after-prompt",
            "authorized",
        ],
        Input::Microphone,
    );
    t.wait_ready(WAIT).unwrap();
    assert_eq!(t.mic_permission(), MicPermission::NotDetermined);
    let rx = t.start().unwrap();
    // No empty transcript: the channel closes with nothing, the cause is
    // typed. It closes by itself; key up after that.
    assert_eq!(collect(&rx), vec![]);
    t.stop();
    assert_eq!(t.take_error(), Some(VoiceError::NotPermitted));
    assert_eq!(t.mic_permission(), MicPermission::Authorized);
    // No restart needed after the grant.
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
}

#[test]
fn refused_at_first_prompt_stays_not_permitted() {
    let t = fake(&["--mic-status", "not_determined"], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    for _ in 0..2 {
        let rx = t.start().unwrap();
        t.stop();
        // An instant tap: the key-up end of utterance may go out before the
        // refusal arrives. Never a final.
        let ev = collect(&rx);
        assert!(ev.is_empty() || ev == vec![EndOfUtterance], "{ev:?}");
        assert_eq!(t.take_error(), Some(VoiceError::NotPermitted));
    }
    assert_eq!(t.mic_permission(), MicPermission::Denied);
}

#[test]
fn helper_exit_mid_utterance_closes_the_press_and_restarts() {
    let t = fake(&["--die-after-words", "1"], speech(400));
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    // The helper dies after the first word: the channel closes while the
    // key is still held. Never a final.
    let ev = collect(&rx);
    t.stop();
    assert!(finals(&ev).is_empty(), "{ev:?}");
    t.wait_ready(WAIT).expect("restarted");
    assert!(matches!(t.take_error(), Some(VoiceError::Runtime(m)) if m.contains("restarted")));
}

#[test]
fn missing_models_are_a_clear_error() {
    let cfg = TranscriberConfig {
        helper: Some(env!("CARGO_BIN_EXE_reflex-voice-fake-helper").into()),
        models_dir: Some(std::env::temp_dir().join("reflex-voice-test-no-models")),
        ..TranscriberConfig::default()
    };
    let Err(VoiceError::Unavailable(msg)) = LocalTranscriber::new(cfg) else {
        panic!("expected Unavailable");
    };
    assert!(msg.contains("download-models.sh"), "{msg}");
}

#[test]
fn missing_helper_is_a_clear_error() {
    let cfg = TranscriberConfig {
        helper: Some(std::env::temp_dir().join("reflex-voice-test-no-helper")),
        ..TranscriberConfig::default()
    };
    let Err(VoiceError::Unavailable(msg)) = LocalTranscriber::new(cfg) else {
        panic!("expected Unavailable");
    };
    assert!(msg.contains("build-helper.sh"), "{msg}");
}

#[test]
fn sound_vectors_follow_the_final_and_are_deterministic() {
    let t = fake(&[], speech(400));
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
    let sound = t.wait_utterance_sound(WAIT).expect("sound after the final");
    assert_eq!(t.last_utterance_sound(), Some(sound.clone()));
    assert_eq!(sound.encoder, reflex_voice::fake::ENCODER);
    let words: Vec<&str> = sound.words.iter().map(|w| w.word.as_str()).collect();
    assert_eq!(words, ["open", "slack"]);
    let open = reflex_voice::fake::word_vector("open");
    let slack = reflex_voice::fake::word_vector("slack");
    assert_eq!(sound.words[0].vector, open);
    assert_eq!(sound.words[1].vector, slack);
    assert_eq!((sound.words[1].start_ms, sound.words[1].end_ms), (100, 200));
    let mean: Vec<f32> = open
        .iter()
        .zip(&slack)
        .map(|(a, b)| (a + b) / 2.0)
        .collect();
    assert_eq!(sound.utterance, mean);
    assert_eq!(
        sound.span(0, 1).map(|v| v.len()),
        Some(reflex_voice::fake::DIM)
    );

    // The next key press clears it until its own vectors arrive.
    let rx = t.start().unwrap();
    assert_eq!(t.last_utterance_sound(), None);
    let _ = hold_for(&t, &rx, "open slack");
    assert!(t.wait_utterance_sound(WAIT).is_some());
}

#[test]
fn tap_with_no_speech_has_no_sound_vectors() {
    let t = fake(&[], silence());
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    t.stop();
    let _ = collect(&rx);
    assert_eq!(t.wait_utterance_sound(WAIT), None);
    assert_eq!(t.last_utterance_sound(), None);
}

/// Writes a 16 kHz mono WAV: `ms` of "speech" then 100 ms of silence.
fn write_wav(path: &std::path::Path, ms: usize) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..(ms + 100) * 16 {
        w.write_sample(if i < ms * 16 { 16_000i16 } else { 0 })
            .unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn test_dir_plays_the_next_wav_at_each_press_without_the_microphone() {
    use reflex_voice::test_audio::{TestSource, TestWavs};
    let dir = std::env::temp_dir().join(format!("reflex-voice-wavs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Name order, not creation order: b (1 word), a (2 words), c (3 words).
    write_wav(&dir.join("c.wav"), 350);
    write_wav(&dir.join("a.wav"), 150);
    write_wav(&dir.join("b.wav"), 250);
    std::fs::write(dir.join("notes.txt"), "not audio").unwrap();
    // The microphone is denied: any press that used it would fail.
    let t = fake(
        &["--mic-status", "denied", "--script", "one two three"],
        Input::Wavs(TestWavs::new(TestSource::Dir(dir.clone()))),
    );
    t.wait_ready(WAIT).unwrap();
    let mut got = Vec::new();
    for want in ["one", "one two", "one two three"] {
        let rx = t.start().unwrap();
        let ev = hold_for(&t, &rx, want);
        assert_well_formed(&ev);
        got.extend(finals(&ev));
    }
    assert_eq!(got, ["one", "one two", "one two three"]);
    assert_eq!(t.last_capture(), None, "no capture timing for file input");
    assert_eq!(t.take_error(), None);
    // After the last file the press is refused and nothing is sent.
    match t.start() {
        Err(VoiceError::Unavailable(m)) => assert!(m.contains("no .wav left"), "{m}"),
        other => panic!("expected Unavailable, got {:?}", other.map(|_| ())),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_wav_plays_the_same_file_at_every_press() {
    use reflex_voice::test_audio::{TestSource, TestWavs};
    let dir = std::env::temp_dir().join(format!("reflex-voice-wav-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("open.wav");
    write_wav(&file, 250);
    let t = fake(
        &["--mic-status", "denied"],
        Input::Wavs(TestWavs::new(TestSource::File(file))),
    );
    t.wait_ready(WAIT).unwrap();
    for _ in 0..2 {
        let rx = t.start().unwrap();
        assert_eq!(
            finals(&hold_for(&t, &rx, "open slack")),
            vec!["open slack".to_string()]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keep_audio_writes_each_microphone_press_and_nothing_when_off() {
    let root = std::env::temp_dir().join(format!("reflex-voice-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("kept");
    // The fake helper's microphone: fake audio, no device.
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    // Off: nothing written.
    mic_press(&t);
    assert!(!root.exists());
    t.set_keep_audio_dir(Some(dir.clone()));
    for _ in 0..2 {
        assert_eq!(finals(&mic_press(&t)), vec!["open slack".to_string()]);
    }
    let idx = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(idx.len(), 2);
    for e in &idx {
        assert_eq!(e.transcript, "open slack");
        assert!(e.duration_ms >= 200, "{e:?}");
        let wav = reflex_voice::audio::read_wav_16k(&dir.join(&e.file)).unwrap();
        assert_eq!(wav.len() as u64, e.duration_ms * 16);
    }
    let line = std::fs::read_to_string(dir.join("index.jsonl")).unwrap();
    assert!(line.contains("\"first_sample_ms\":100.0"), "{line}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_keep_label_marks_the_next_kept_press_only() {
    let root = std::env::temp_dir().join(format!("reflex-voice-label-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("kept");
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    t.set_keep_audio_dir(Some(dir.clone()));
    let press = |t: &LocalTranscriber| {
        mic_press(t);
    };
    t.set_keep_label(Some("open slack".into()));
    press(&t);
    press(&t);
    // A label set and cleared before the press is not used.
    t.set_keep_label(Some("close slack".into()));
    t.set_keep_label(None);
    press(&t);
    let idx = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(idx.len(), 3);
    assert_eq!(idx[0].said.as_deref(), Some("open slack"));
    assert!(idx[0].practice);
    for e in &idx[1..] {
        assert_eq!(e.said, None, "{e:?}");
        assert!(!e.practice);
    }
    let text = std::fs::read_to_string(dir.join("index.jsonl")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].contains("\"practice\":true"), "{}", lines[0]);
    assert!(!lines[1].contains("said") && !lines[1].contains("practice"));
    let _ = std::fs::remove_dir_all(&root);
}

/// A fresh temporary directory for one test: `<tmp>/<name>-<pid>`, and its
/// `kept` folder (not created).
fn kept_dir(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("kept");
    (root, dir)
}

/// Waits (bounded by `WAIT`) until the press on `rx` shows the partial
/// `want`, returning the events so far. The fake microphone sends a chunk
/// every 100 ms by the wall clock, so a fixed hold can be too short on a
/// slow machine; waiting for the words makes the press deterministic.
fn until_partial(rx: &Receiver<TranscriptEvent>, want: &str) -> Vec<TranscriptUpdate> {
    let deadline = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(e) => {
                let done = matches!(&e.update, Partial(p) if p == want);
                out.push(e.update);
                if done {
                    return out;
                }
            }
            Err(e) => panic!("no partial {want:?} ({e:?}); got {out:?}"),
        }
    }
}

/// Holds a press until `want` was heard, then key up and all events.
fn hold_for(
    t: &LocalTranscriber,
    rx: &Receiver<TranscriptEvent>,
    want: &str,
) -> Vec<TranscriptUpdate> {
    let mut out = until_partial(rx, want);
    t.stop();
    out.extend(collect(rx));
    out
}

/// One full press on the fake microphone: held until "open slack" was
/// heard, then all events.
fn mic_press(t: &LocalTranscriber) -> Vec<TranscriptUpdate> {
    let rx = t.start().unwrap();
    hold_for(t, &rx, "open slack")
}

fn wavs_in(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| n.ends_with(".wav"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn a_practice_press_is_kept_with_keep_audio_off_and_the_next_press_is_not() {
    let (root, dir) = kept_dir("reflex-voice-practice");
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    t.set_practice_keep(Some(reflex_voice::PracticeKeep {
        dir: dir.clone(),
        label: "open slack".into(),
    }));
    assert_eq!(finals(&mic_press(&t)), vec!["open slack".to_string()]);
    // The next press has no practice target and the setting is off.
    mic_press(&t);
    // A target set and cleared before a press is not used.
    t.set_practice_keep(Some(reflex_voice::PracticeKeep {
        dir: dir.clone(),
        label: "close slack".into(),
    }));
    t.set_practice_keep(None);
    mic_press(&t);
    let idx = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(idx.len(), 1, "{idx:?}");
    assert_eq!(idx[0].said.as_deref(), Some("open slack"));
    assert!(idx[0].practice);
    assert_eq!(idx[0].transcript, "open slack");
    assert_eq!(wavs_in(&dir), vec![idx[0].file.clone()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_cancelled_practice_press_leaves_no_file_and_no_index_line() {
    let (root, dir) = kept_dir("reflex-voice-cancelled");
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    // One kept take first, so the index exists and must keep its line.
    let target = |label: &str| {
        Some(reflex_voice::PracticeKeep {
            dir: dir.clone(),
            label: label.into(),
        })
    };
    t.set_practice_keep(target("open slack"));
    mic_press(&t);
    t.set_practice_keep(target("close slack"));
    let rx = t.start().unwrap();
    until_partial(&rx, "open slack");
    // The talk key turned out to be part of a shortcut.
    t.cancel();
    collect(&rx);
    let idx = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(idx.len(), 1, "{idx:?}");
    assert_eq!(idx[0].said.as_deref(), Some("open slack"));
    assert_eq!(wavs_in(&dir), vec![idx[0].file.clone()]);
    // A cancelled first take writes nothing at all.
    let (root2, dir2) = kept_dir("reflex-voice-cancelled-first");
    t.set_practice_keep(Some(reflex_voice::PracticeKeep {
        dir: dir2.clone(),
        label: "open notes".into(),
    }));
    let rx = t.start().unwrap();
    until_partial(&rx, "open");
    t.cancel();
    collect(&rx);
    assert!(!root2.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn turning_keep_audio_off_mid_press_does_not_change_the_press_under_way() {
    let (root, dir) = kept_dir("reflex-voice-midpress");
    let (_, other) = kept_dir("reflex-voice-midpress-other");
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    t.set_keep_audio_dir(Some(dir.clone()));
    let rx = t.start().unwrap();
    // The press is under way (its first word was heard) when the setting
    // goes off.
    let mut events = until_partial(&rx, "open");
    t.set_keep_audio_dir(None);
    events.extend(hold_for(&t, &rx, "open slack"));
    assert_eq!(finals(&events), vec!["open slack".to_string()]);
    let idx = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(idx.len(), 1, "{idx:?}");
    assert_eq!(idx[0].transcript, "open slack");
    assert_eq!(idx[0].said, None);
    let wav = reflex_voice::audio::read_wav_16k(&dir.join(&idx[0].file)).unwrap();
    assert_eq!(wav.len() as u64, idx[0].duration_ms * 16);
    // Off from the next press on.
    mic_press(&t);
    assert_eq!(reflex_voice::keep::read_index(&dir).unwrap().len(), 1);
    // A directory set mid-press does not reach the press under way either.
    let rx = t.start().unwrap();
    until_partial(&rx, "open");
    t.set_keep_audio_dir(Some(other.clone()));
    hold_for(&t, &rx, "open slack");
    assert!(!other.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_discard_after_the_press_was_written_removes_it() {
    let (root, dir) = kept_dir("reflex-voice-discard");
    let t = fake(&[], Input::Microphone);
    t.wait_ready(WAIT).unwrap();
    t.set_keep_audio_dir(Some(dir.clone()));
    mic_press(&t);
    mic_press(&t);
    let before = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(before.len(), 2);
    assert_eq!(wavs_in(&dir).len(), 2);
    // The channel closed: the second press is on disk. Discard it.
    t.discard_live_keep();
    let after = reflex_voice::keep::read_index(&dir).unwrap();
    assert_eq!(after, before[..1].to_vec());
    assert_eq!(wavs_in(&dir), vec![before[0].file.clone()]);
    // A second discard does not reach the earlier press.
    t.discard_live_keep();
    assert_eq!(reflex_voice::keep::read_index(&dir).unwrap().len(), 1);
    // Discarded while held: never written; recognition still ends normally.
    let rx = t.start().unwrap();
    let mut events = until_partial(&rx, "open");
    t.discard_live_keep();
    events.extend(hold_for(&t, &rx, "open slack"));
    assert_eq!(finals(&events), vec!["open slack".to_string()]);
    assert_eq!(reflex_voice::keep::read_index(&dir).unwrap().len(), 1);
    assert_eq!(wavs_in(&dir).len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn front_phrases_reach_the_helper_and_are_sent_again_after_a_restart() {
    let t = fake(&["--die-on-begin", "2"], speech(300));
    t.wait_ready(WAIT).unwrap();
    t.set_front_phrases(vec!["OPEN SLACK".into()]);
    let press = |t: &LocalTranscriber| {
        let rx = t.start().unwrap();
        hold_for(t, &rx, "open slack")
    };
    let events = press(&t);
    assert_eq!(finals(&events), vec!["OPEN SLACK".to_string()]);
    // With only front phrases set, the raw text is still reported.
    assert!(events.contains(&Heard("open slack".into())), "{events:?}");
    // The helper dies as this press begins: its channel closes by itself.
    let _ = collect(&t.start().unwrap());
    t.wait_ready(WAIT).expect("restarted");
    assert_eq!(finals(&press(&t)), vec!["OPEN SLACK".to_string()]);
    // An empty list clears them (a helper that does not die).
    let t = fake(&[], speech(300));
    t.wait_ready(WAIT).unwrap();
    t.set_front_phrases(vec!["OPEN SLACK".into()]);
    t.set_front_phrases(Vec::new());
    assert_eq!(finals(&press(&t)), vec!["open slack".to_string()]);
}

#[test]
fn keep_audio_is_never_active_for_file_input() {
    let root = std::env::temp_dir().join(format!("reflex-voice-kept-files-{}", std::process::id()));
    let t = fake(&[], speech(300));
    t.set_keep_audio_dir(Some(root.clone()));
    t.wait_ready(WAIT).unwrap();
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
    assert!(!root.exists());
}

#[test]
fn phrases_reach_the_helper_and_replace_the_final() {
    let t = fake(&[], speech(300));
    t.wait_ready(WAIT).unwrap();
    // Without phrases: no hypotheses.
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["open slack".to_string()]
    );
    assert_eq!(t.last_hypotheses(), None);
    t.set_phrases(vec!["Open Slack".into(), "close Slack".into()]);
    let deadline = Instant::now() + WAIT;
    while t.phrases_ready().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(t.phrases_ready().map(|r| r.0), Some(2));
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["Open Slack".to_string()]
    );
    let h = t.last_hypotheses().expect("hypotheses");
    assert_eq!(h.heard, "open slack");
    assert_eq!(h.chosen.as_deref(), Some("Open Slack"));
}

#[test]
fn phrases_are_sent_again_to_a_restarted_helper() {
    // The helper dies at its second key press and is restarted; the press
    // after that uses the phrases set before the restart.
    let t = fake(&["--die-on-begin", "2"], speech(300));
    t.wait_ready(WAIT).unwrap();
    t.set_phrases(vec!["OPEN SLACK".into()]);
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["OPEN SLACK".to_string()]
    );
    let rx = t.start().unwrap();
    let _ = collect(&rx);
    t.wait_ready(WAIT).expect("restarted");
    let rx = t.start().unwrap();
    assert_eq!(
        finals(&hold_for(&t, &rx, "open slack")),
        vec!["OPEN SLACK".to_string()]
    );
}

#[test]
fn context_phrases_apply_until_replaced() {
    let t = fake(&["--script", "yes"], speech(200));
    t.wait_ready(WAIT).unwrap();
    t.set_context_phrases(vec!["Yes".into()]);
    let press = |t: &LocalTranscriber| {
        let rx = t.start().unwrap();
        finals(&hold_for(t, &rx, "yes"))
    };
    assert_eq!(press(&t), vec!["Yes".to_string()]);
    t.set_context_phrases(vec![]);
    assert_eq!(press(&t), vec!["yes".to_string()]);
}

/// One press of the fake helper hearing `script`, with `phrases` listed
/// and the helper choosing `choose`: the final, and the raw transcript.
fn chosen_final(script: &str, phrases: &[&str], choose: &str) -> (Vec<String>, Option<String>) {
    let words = script.split_whitespace().count();
    let t = fake(
        &["--script", script, "--choose", choose],
        speech(100 * words + 50),
    );
    t.wait_ready(WAIT).unwrap();
    t.set_phrases(phrases.iter().map(|p| p.to_string()).collect());
    let rx = t.start().unwrap();
    (finals(&hold_for(&t, &rx, script)), t.last_heard())
}

#[test]
fn a_phrase_never_drops_a_negation_or_extra_words() {
    let list = [
        "confirm",
        "go ahead",
        "do it",
        "close Brave",
        "open Slack",
        "yes",
    ];
    for (said, choose) in [
        ("don't confirm", "confirm"),
        ("don't go ahead", "go ahead"),
        ("no don't", "do it"),
        ("do not close brave", "close Brave"),
        ("don't open slack", "open Slack"),
        ("open slack now", "open Slack"),
    ] {
        let (f, heard) = chosen_final(said, &list, choose);
        assert_eq!(f, vec![said.to_string()], "{said} must not become {choose}");
        assert_eq!(heard.as_deref(), Some(said));
    }
    // A replacement that changes no meaning still happens, and the raw
    // transcript stays available.
    let (f, heard) = chosen_final("yes", &list, "yes");
    assert_eq!(f, vec!["yes".to_string()]);
    assert_eq!(heard.as_deref(), Some("yes"));
    let (f, heard) = chosen_final("close brave", &list, "close Brave");
    assert_eq!(f, vec!["close Brave".to_string()]);
    assert_eq!(heard.as_deref(), Some("close brave"));
}

/// As [`hold_for`], with timestamps: held until the partial `want`, then
/// key up and everything until the channel closes.
fn hold_events(
    t: &LocalTranscriber,
    rx: &Receiver<TranscriptEvent>,
    want: &str,
) -> Vec<TranscriptEvent> {
    let deadline = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(e) => {
                let done = matches!(&e.update, Partial(p) if p == want);
                out.push(e);
                if done {
                    break;
                }
            }
            Err(e) => panic!("no partial {want:?} ({e:?}); got {out:?}"),
        }
    }
    t.stop();
    out.extend(collect_events(rx));
    out
}

/// Everything until the channel closes, with timestamps.
fn collect_events(rx: &Receiver<TranscriptEvent>) -> Vec<TranscriptEvent> {
    let deadline = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(e) => out.push(e),
            Err(RecvTimeoutError::Disconnected) => return out,
            Err(RecvTimeoutError::Timeout) => panic!("channel did not close; got {out:?}"),
        }
    }
}

/// One press of "close brave"; the events.
fn heard_press(args: &[&str], phrases: Option<Vec<String>>) -> Vec<TranscriptEvent> {
    let mut a = vec!["--script", "close brave"];
    a.extend_from_slice(args);
    let t = fake(&a, speech(250));
    t.wait_ready(WAIT).unwrap();
    if let Some(p) = phrases {
        t.set_phrases(p);
    }
    let rx = t.start().unwrap();
    hold_events(&t, &rx, "close brave")
}

/// The heard and final of the events, and whether the heard came just
/// before the final with the same timestamp.
fn heard_and_final(ev: &[TranscriptEvent]) -> (Option<String>, String) {
    let updates: Vec<TranscriptUpdate> = ev.iter().map(|e| e.update.clone()).collect();
    assert_well_formed(&updates);
    let fi = ev
        .iter()
        .position(|e| matches!(e.update, Final { .. }))
        .expect("a final");
    let Final { text, .. } = &ev[fi].update else {
        unreachable!()
    };
    let heard = ev
        .iter()
        .position(|e| matches!(e.update, Heard(_)))
        .map(|hi| {
            assert_eq!(hi + 1, fi, "heard just before the final: {ev:?}");
            assert_eq!(ev[hi].at_unix_ms, ev[fi].at_unix_ms);
            let Heard(h) = &ev[hi].update else {
                unreachable!()
            };
            h.clone()
        });
    (heard, text.clone())
}

#[test]
fn no_heard_without_a_phrase_list() {
    let (heard, text) = heard_and_final(&heard_press(&[], None));
    assert_eq!((heard, text.as_str()), (None, "close brave"));
}

#[test]
fn heard_before_every_final_with_a_phrase_list() {
    // Not replaced: heard equals the final.
    let (heard, text) = heard_and_final(&heard_press(&[], Some(vec!["open Slack".into()])));
    assert_eq!(heard.as_deref(), Some("close brave"));
    assert_eq!(text, "close brave");
    // Replaced: heard is the raw transcript.
    let (heard, text) = heard_and_final(&heard_press(
        &["--choose", "close Brave"],
        Some(vec!["close Brave".into()]),
    ));
    assert_eq!(heard.as_deref(), Some("close brave"));
    assert_eq!(text, "close Brave");
}

#[test]
fn no_heard_when_the_helper_does_not_report_it() {
    let (heard, text) = heard_and_final(&heard_press(
        &["--no-heard"],
        Some(vec!["open Slack".into()]),
    ));
    assert_eq!((heard, text.as_str()), (None, "close brave"));
}

/// One press where the streaming partials follow `script` and the final
/// model's text is `final_text`: the events, `last_heard` and the refusal.
fn disagreeing_press(
    script: &str,
    final_text: &str,
    phrases: Option<Vec<String>>,
) -> (Vec<TranscriptEvent>, Option<String>, Option<String>) {
    let t = fake(
        &["--script", script, "--final-text", final_text],
        speech(500),
    );
    t.wait_ready(WAIT).unwrap();
    if let Some(p) = phrases {
        t.set_phrases(p);
    }
    let rx = t.start().unwrap();
    let ev = hold_events(&t, &rx, script);
    let refused = t.last_hypotheses().and_then(|h| h.refused);
    (ev, t.last_heard(), refused)
}

#[test]
fn a_negation_only_the_partial_heard_wins() {
    for (script, final_text, phrase) in [
        ("don't confirm", "Confirm.", "confirm"),
        ("do not close brave", "Close brave.", "close Brave"),
    ] {
        for phrases in [None, Some(vec![phrase.to_string()])] {
            let with = phrases.is_some();
            let (ev, last, refused) = disagreeing_press(script, final_text, phrases);
            let (heard, text) = heard_and_final(&ev);
            assert_eq!(text, script, "final, phrases {with}");
            assert_eq!(last.as_deref(), Some(script), "last_heard, phrases {with}");
            assert_eq!(heard.as_deref(), with.then_some(script), "heard event");
            assert!(refused.is_some(), "refusal recorded, phrases {with}");
        }
    }
}

#[test]
fn agreeing_models_keep_the_final_text() {
    let (ev, last, refused) = disagreeing_press(
        "close brave",
        "Close brave.",
        Some(vec!["open Slack".into()]),
    );
    let (heard, text) = heard_and_final(&ev);
    assert_eq!(text, "Close brave.");
    assert_eq!(heard.as_deref(), Some("Close brave."));
    assert_eq!(last.as_deref(), Some("Close brave."));
    assert_eq!(refused, None);
}

/// The fake utterance vector of a script: the mean of its word vectors.
fn fake_utterance(script: &str) -> Vec<f32> {
    let words: Vec<Vec<f32>> = script
        .split_whitespace()
        .map(reflex_voice::fake::word_vector)
        .collect();
    (0..reflex_voice::fake::DIM)
        .map(|i| words.iter().map(|w| w[i]).sum::<f32>() / words.len() as f32)
        .collect()
}

#[test]
fn a_press_verdict_combines_the_phrase_and_the_exemplars() {
    use reflex_voice::exemplars::{
        Confidence, ExemplarConfig, Exemplars, PressOutcome, VerdictSource,
    };
    let ok = PressOutcome {
        succeeded: true,
        ..PressOutcome::default()
    };
    let enc = reflex_voice::fake::ENCODER;
    let dim = reflex_voice::fake::DIM;
    let press = |t: &LocalTranscriber| {
        let rx = t.start().unwrap();
        std::thread::sleep(Duration::from_millis(350));
        t.stop();
        collect(&rx);
        t.wait_press_verdict(WAIT).expect("a verdict")
    };
    let t = fake(&["--script", "go back"], speech(250));
    t.wait_ready(WAIT).unwrap();
    // No phrases, no exemplars: the plain text, low confidence.
    let v = press(&t);
    assert!(v.short);
    assert_eq!(
        (v.confidence, v.source),
        (Confidence::Low, VerdictSource::Score)
    );
    // A phrase: high, from the recognizer alone.
    t.set_phrases(vec!["go back".into(), "close slack".into()]);
    let v = press(&t);
    assert_eq!(
        (v.confidence, v.source),
        (Confidence::High, VerdictSource::Score)
    );
    // Exemplars that agree.
    let mut ex = Exemplars::new(enc, dim, ExemplarConfig::default());
    ex.add("Go back", enc, &fake_utterance("go back"), ok, 1)
        .unwrap();
    ex.add("close Slack", enc, &fake_utterance("close slack"), ok, 2)
        .unwrap();
    t.set_exemplars(Some(ex.clone()));
    let v = press(&t);
    assert_eq!(
        (v.confidence, v.source),
        (Confidence::High, VerdictSource::Agree)
    );
    // Exemplars that say otherwise (this sound kept as "close slack"): ask.
    let mut wrong = Exemplars::new(enc, dim, ExemplarConfig::default());
    wrong
        .add("close slack", enc, &fake_utterance("go back"), ok, 1)
        .unwrap();
    wrong
        .add("go back", enc, &fake_utterance("close slack"), ok, 2)
        .unwrap();
    t.set_exemplars(Some(wrong));
    let v = press(&t);
    assert_eq!(
        (v.confidence, v.source),
        (Confidence::Low, VerdictSource::Disagree)
    );
    assert_eq!(v.command.as_deref(), Some("close slack"));
    // A command the lists do not contain is never named by sound.
    t.set_phrases(vec!["go back".into()]);
    let mut other = Exemplars::new(enc, dim, ExemplarConfig::default());
    other
        .add("mute", enc, &fake_utterance("go back"), ok, 1)
        .unwrap();
    t.set_exemplars(Some(other));
    let v = press(&t);
    assert_eq!(v.source, VerdictSource::Score);
    assert_eq!(v.sound, None);
    // A long press is not compared.
    t.set_exemplars(Some(ex));
    t.set_short_press_ms(100);
    let v = press(&t);
    assert!(!v.short);
    assert_eq!(v.source, VerdictSource::Score);
}

/// A models folder with empty stand-ins for every file the setup checks, for
/// [`LocalTranscriber::new`] with the fake helper (which loads nothing).
fn stand_in_models(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reflex-voice-stand-in-models-{name}-{}",
        std::process::id()
    ));
    let eou = root.join("parakeet-eou-120m-coreml/160ms");
    let tdt = root.join("parakeet-tdt-0.6b-v2-coreml");
    for d in [
        "streaming_encoder.mlmodelc",
        "decoder.mlmodelc",
        "joint_decision.mlmodelc",
    ] {
        std::fs::create_dir_all(eou.join(d)).unwrap();
    }
    std::fs::write(eou.join("vocab.json"), "{}").unwrap();
    for d in [
        "Preprocessor.mlmodelc",
        "Encoder.mlmodelc",
        "Decoder.mlmodelc",
        "JointDecision.mlmodelc",
    ] {
        std::fs::create_dir_all(tdt.join(d)).unwrap();
    }
    root
}

/// The fake helper's echo of `--mic-device`, waited for on its stderr.
fn mic_device_echo(t: &LocalTranscriber) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(l) = t
            .helper_log()
            .into_iter()
            .find(|l| l.starts_with("fake helper: mic device "))
        {
            return l["fake helper: mic device ".len()..].to_string();
        }
        assert!(Instant::now() < deadline, "no echo: {:?}", t.helper_log());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_chosen_microphone_is_passed_to_the_helper() {
    // Fed input: nothing here can open a microphone, and the fake opens none.
    let config = |name: &str, mic_device: Option<&str>| TranscriberConfig {
        input: speech(100),
        helper: Some(env!("CARGO_BIN_EXE_reflex-voice-fake-helper").into()),
        models_dir: Some(stand_in_models(name)),
        mic_device: mic_device.map(Into::into),
        ..TranscriberConfig::default()
    };
    let uid = "AppleUSBAudioEngine:Test:Mic:1234:1";
    let t = LocalTranscriber::new(config("chosen", Some(uid))).unwrap();
    t.wait_ready(WAIT).unwrap();
    assert_eq!(mic_device_echo(&t), uid);

    // None, or an empty id: no flag, the system default.
    for (name, d) in [("none", None), ("empty", Some(""))] {
        let t = LocalTranscriber::new(config(name, d)).unwrap();
        t.wait_ready(WAIT).unwrap();
        assert_eq!(mic_device_echo(&t), "default", "{d:?}");
    }
    assert_eq!(TranscriberConfig::default().mic_device, None);
    for name in ["chosen", "none", "empty"] {
        let _ = std::fs::remove_dir_all(stand_in_models(name));
    }
}
