//! Re-transcribes a kept directory (see `reflex_voice::keep`) and compares
//! with the transcripts it was kept with.
//!
//! ```text
//! cargo run --release -p reflex-voice --example replay -- --dir DIR
//! ```
//!
//! Plays every WAV listed in `DIR/index.jsonl`, in order, through the real
//! helper as a key press (the file, then `--tail-ms` of silence, default
//! 600), and prints the kept transcript, the new one and the time from key up
//! to the final. Options: `--models DIR`, `--helper PATH`, `--limit N`,
//! `--hold-ms N` (hold every press N ms, whatever the file's length: what
//! the press does not cover is not heard), `--phrases FILE` (one phrase per line: the recognizer prefers them; each
//! press then also prints what the model heard and the best phrases).
//! Reads only; writes nothing. Never opens the microphone.

use reflex_voice::test_audio::{TestSource, TestWavs};
use reflex_voice::{Input, LocalTranscriber, Transcriber, TranscriberConfig, TranscriptUpdate};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}

/// Lower case, letters and digits only, single spaces.
fn norm(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn pct(v: &mut [u128], p: f64) -> u128 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(arg("--dir").ok_or("--dir DIR is required")?);
    let tail = Duration::from_millis(
        arg("--tail-ms")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(600),
    );
    let hold: Option<u64> = arg("--hold-ms").map(|s| s.parse()).transpose()?;
    let mut entries = reflex_voice::keep::read_index(&dir)?;
    if let Some(n) = arg("--limit") {
        entries.truncate(n.parse()?);
    }
    let files: Vec<PathBuf> = entries.iter().map(|e| dir.join(&e.file)).collect();
    let t = LocalTranscriber::new(TranscriberConfig {
        input: Input::Wavs(TestWavs::new(TestSource::Files(files))),
        models_dir: arg("--models").map(PathBuf::from),
        helper: arg("--helper").map(PathBuf::from),
        ..TranscriberConfig::default()
    })?;
    t.wait_ready(Duration::from_secs(600))?;
    if let Some(p) = arg("--phrases") {
        let list: Vec<String> = std::fs::read_to_string(p)?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        t.set_phrases(list);
        let deadline = Instant::now() + Duration::from_secs(60);
        while t.phrases_ready().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (n, ms) = t.phrases_ready().ok_or("phrases not ready after 60 s")?;
        println!("phrases: {n} ready in {ms:.0} ms");
    }
    let (mut same, mut empty) = (0, 0);
    let mut lat = Vec::new();
    for e in &entries {
        let rx = t.start()?;
        std::thread::sleep(hold.map_or(
            Duration::from_millis(e.duration_ms) + tail,
            Duration::from_millis,
        ));
        let up = Instant::now();
        t.stop();
        let mut text = Vec::new();
        let mut all = Vec::new();
        let mut after_up = None;
        let mut partial = String::new();
        for ev in rx {
            if let TranscriptUpdate::Partial(s) = &ev.update {
                partial = s.clone();
            }
            if let TranscriptUpdate::Final(s) = ev.update {
                after_up = Some(up.elapsed().as_millis());
                all.push(s.clone());
                if !s.is_empty() {
                    text.push(s);
                }
            }
        }
        if text.is_empty() && !partial.is_empty() {
            println!("     empty final after the partial {partial:?}");
        }
        if all.len() > 1 {
            // The app acts on the first final of a press.
            println!("     {} finals in one press: {all:?}", all.len());
        }
        let text = text.join(" ");
        if let Some(ms) = after_up {
            lat.push(ms);
        }
        let ok = norm(&text) == norm(&e.transcript);
        same += usize::from(ok);
        empty += usize::from(text.is_empty());
        println!(
            "{} {:>5} ms  {}  kept {:?}  now {:?}",
            if ok { "same" } else { "DIFF" },
            after_up.map_or("-".into(), |m| m.to_string()),
            e.file,
            e.transcript,
            text
        );
        if let Some(h) = t.last_hypotheses() {
            let top: Vec<String> = h
                .candidates
                .iter()
                .take(3)
                .map(|(p, s)| format!("{p:?} {s:.2}"))
                .collect();
            println!(
                "     heard {:?}  chosen {:?}  scored in {:.0} ms (encoder {:.0}, search {:.0})  top {}",
                h.heard,
                h.chosen,
                h.compute_ms,
                h.encode_ms,
                h.search_ms,
                top.join(", ")
            );
            if let Some(why) = &h.refused {
                println!("     phrase refused: {why}");
            }
        }
    }
    println!(
        "{} presses: {} same as kept ({:.1}%), {} empty; key up to final p50 {} ms, p95 {} ms, max {} ms",
        entries.len(),
        same,
        100.0 * same as f64 / entries.len().max(1) as f64,
        empty,
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.95),
        lat.last().copied().unwrap_or(0)
    );
    Ok(())
}
