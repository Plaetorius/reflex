//! `LocalTranscriber` with the real helper and models, fed synthetic speech
//! from macOS `say` through `Input::Samples` (no microphone). Ignored by
//! default: needs the models (`scripts/download-models.sh eou tdt`) and the
//! helper (`scripts/build-helper.sh`).
//!
//! ```text
//! CARGO_TARGET_DIR=target/reflex-voice cargo test --release -p reflex-voice \
//!     --test real_models -- --ignored --nocapture
//! ```
//!
//! Prints, per command, the time from key down to the first partial, from
//! speech start to the first partial, and from key up to the final. These are
//! synthetic speech numbers, not the human's voice.

use reflex_voice::{
    score, Input, LocalTranscriber, Transcriber, TranscriberConfig, TranscriptUpdate,
};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const LEAD_MS: usize = 300;
const TAIL_MS: u64 = 500;

fn say(text: &str, dir: &std::path::Path, i: usize) -> Vec<f32> {
    let wav = dir.join(format!("{i}.wav"));
    let ok = Command::new("say")
        .args([
            "-v",
            "Samantha",
            "--file-format=WAVE",
            "--data-format=LEI16@16000",
            "-o",
        ])
        .arg(&wav)
        .arg(text)
        .status()
        .expect("say runs")
        .success();
    assert!(ok, "say failed");
    let s = reflex_voice::audio::read_wav_16k(&wav).unwrap();
    let _ = std::fs::remove_file(&wav);
    let mut v = vec![0.0f32; LEAD_MS * 16];
    v.extend(s);
    v
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    score::percentile(v, p).unwrap_or(f64::NAN)
}

#[test]
#[ignore = "needs the speech models and the helper"]
fn real_models_on_synthetic_speech() {
    let dir = std::env::temp_dir().join(format!("reflex-voice-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let commands: Vec<_> = reflex_voice::commands::builtin()
        .into_iter()
        .step_by(10)
        .collect();
    let (mut first_from_down, mut first_from_speech, mut up_to_final, mut load) =
        (vec![], vec![], vec![], vec![]);
    let mut words = score::EditCounts::default();
    for (i, c) in commands.iter().enumerate() {
        let samples = say(&c.text, &dir, i);
        let speech_s = reflex_voice::audio::SpeechDetector::default()
            .bounds(&samples)
            .map(|b| b.start_s)
            .unwrap_or(LEAD_MS as f64 / 1000.0);
        let hold = Duration::from_millis(samples.len() as u64 / 16 + TAIL_MS);
        let t = LocalTranscriber::new(TranscriberConfig {
            input: Input::Samples(Arc::from(samples)),
            ..TranscriberConfig::default()
        })
        .expect("models and helper installed");
        load.push(t.wait_ready(Duration::from_secs(600)).unwrap() as f64);
        let down = Instant::now();
        let rx = t.start().unwrap();
        // Receive on another thread so each event is timed when it arrives,
        // not when the key goes up.
        let arrivals = std::thread::spawn(move || {
            rx.into_iter()
                .map(|e| (Instant::now(), e.update))
                .collect::<Vec<_>>()
        });
        std::thread::sleep(hold);
        let up = Instant::now();
        t.stop();
        let mut first = None;
        let mut last_final = None;
        let mut finals = vec![];
        for (at, update) in arrivals.join().unwrap() {
            match update {
                TranscriptUpdate::Partial(_) if first.is_none() => first = Some(at - down),
                TranscriptUpdate::Final { text: s, .. } => {
                    last_final = Some(at.saturating_duration_since(up));
                    finals.push(s);
                }
                _ => {}
            }
        }
        let text = finals.join(" ");
        let e = score::word_edits(&c.text, &text);
        words.add(&e);
        let f = first.map(|d| d.as_secs_f64() * 1000.0);
        let k = last_final
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(f64::NAN);
        println!(
            "{} first partial {:>5.0} ms from key down, {:>5.0} ms from speech start; key up to final {:>4.0} ms; {:?} -> {:?}",
            c.id,
            f.unwrap_or(f64::NAN),
            f.map(|f| f - speech_s * 1000.0).unwrap_or(f64::NAN),
            k,
            c.text,
            text
        );
        if let Some(f) = f {
            first_from_down.push(f);
            first_from_speech.push(f - speech_s * 1000.0);
        }
        up_to_final.push(k);
        assert!(!text.is_empty(), "empty final for {:?}", c.text);
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!(
        "synthetic speech (macOS say, Samantha), not the human's voice; n = {}",
        commands.len()
    );
    println!(
        "first partial from key down p50 {:.0} ms p95 {:.0} ms; from speech start p50 {:.0} ms p95 {:.0} ms",
        pct(&mut first_from_down.clone(), 50.0),
        pct(&mut first_from_down, 95.0),
        pct(&mut first_from_speech.clone(), 50.0),
        pct(&mut first_from_speech, 95.0)
    );
    println!(
        "key up to final p50 {:.0} ms p95 {:.0} ms; helper load p50 {:.0} ms; WER {:.1}%",
        pct(&mut up_to_final.clone(), 50.0),
        pct(&mut up_to_final, 95.0),
        pct(&mut load, 50.0),
        words.wer() * 100.0
    );
}

fn say_voice(
    text: &str,
    voice: &str,
    rate: Option<u32>,
    dir: &std::path::Path,
    name: &str,
) -> Vec<f32> {
    let wav = dir.join(format!("{name}.wav"));
    let mut cmd = Command::new("say");
    cmd.args([
        "-v",
        voice,
        "--file-format=WAVE",
        "--data-format=LEI16@16000",
        "-o",
    ])
    .arg(&wav);
    if let Some(r) = rate {
        cmd.args(["-r", &r.to_string()]);
    }
    assert!(cmd.arg(text).status().expect("say runs").success());
    let s = reflex_voice::audio::read_wav_16k(&wav).unwrap();
    let _ = std::fs::remove_file(&wav);
    let mut v = vec![0.0f32; LEAD_MS * 16];
    v.extend(s);
    v
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let na: f64 = a.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    let nb: f64 = b.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (na * nb)
}

/// One press over `samples`: the final text, the time from the final's
/// arrival to the sound vectors being available, and the vectors.
fn press_with_sound(samples: Vec<f32>) -> (String, f64, reflex_voice::UtteranceSound) {
    let hold = Duration::from_millis(samples.len() as u64 / 16 + TAIL_MS);
    let t = LocalTranscriber::new(TranscriberConfig {
        input: Input::Samples(Arc::from(samples)),
        ..TranscriberConfig::default()
    })
    .expect("models and helper installed");
    t.wait_ready(Duration::from_secs(600)).unwrap();
    let rx = t.start().unwrap();
    std::thread::scope(|s| {
        let sound = s.spawn(|| {
            let v = t.wait_utterance_sound(Duration::from_secs(60));
            (Instant::now(), v)
        });
        let finals = s.spawn(move || {
            rx.into_iter()
                .filter_map(|e| match e.update {
                    TranscriptUpdate::Final { text: f, .. } => Some((Instant::now(), f)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        std::thread::sleep(hold);
        t.stop();
        let finals = finals.join().unwrap();
        let (sound_at, sound) = sound.join().unwrap();
        let (final_at, _) = finals.last().cloned().expect("a final");
        let text = finals
            .into_iter()
            .map(|(_, f)| f)
            .collect::<Vec<_>>()
            .join(" ");
        let extra = sound_at.saturating_duration_since(final_at).as_secs_f64() * 1000.0;
        (text, extra, sound.expect("sound vectors"))
    })
}

#[test]
#[ignore = "needs the speech models and the helper"]
fn real_sound_vectors_on_synthetic_speech() {
    let dir = std::env::temp_dir().join(format!("reflex-voice-sound-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = "message Jack on Slack";
    let b = "open System Settings";
    let clips = [
        ("A Samantha", say_voice(a, "Samantha", None, &dir, "a1")),
        (
            "A Samantha fast",
            say_voice(a, "Samantha", Some(230), &dir, "a2"),
        ),
        ("A Daniel", say_voice(a, "Daniel", None, &dir, "a3")),
        ("B Samantha", say_voice(b, "Samantha", None, &dir, "b1")),
        ("B Daniel", say_voice(b, "Daniel", None, &dir, "b3")),
    ];
    let _ = std::fs::remove_dir_all(&dir);
    let mut sounds = Vec::new();
    for (name, samples) in clips {
        let (text, extra_ms, sound) = press_with_sound(samples);
        println!(
            "{name}: final {text:?}; sound ready {extra_ms:.0} ms after the final; dim {}; words {:?}",
            sound.utterance.len(),
            sound
                .words
                .iter()
                .map(|w| format!("{} {}-{} ms", w.word, w.start_ms, w.end_ms))
                .collect::<Vec<_>>()
        );
        assert!(!sound.utterance.is_empty());
        sounds.push((name, sound));
    }
    println!("synthetic speech (macOS say), not the human's voice; utterance vector cosine:");
    for i in 0..sounds.len() {
        for j in i + 1..sounds.len() {
            println!(
                "  {:<16} vs {:<16} {:.3}",
                sounds[i].0,
                sounds[j].0,
                cosine(&sounds[i].1.utterance, &sounds[j].1.utterance)
            );
        }
    }
    let same = cosine(&sounds[0].1.utterance, &sounds[1].1.utterance);
    let different = cosine(&sounds[0].1.utterance, &sounds[3].1.utterance);
    assert!(
        same > different,
        "same phrase {same:.3} vs different {different:.3}"
    );
}
