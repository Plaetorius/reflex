//! Re-transcribes a kept directory (see `reflex_voice::keep`) and compares
//! with the transcripts it was kept with, and with what the user meant to
//! say when the press is labelled.
//!
//! ```text
//! cargo run --release -p reflex-voice --example replay -- --dir DIR
//! ```
//!
//! Plays every WAV listed in `DIR/index.jsonl`, in order, through the real
//! helper as a key press (the file, then `--tail-ms` of silence, default
//! 100, about what a live press keeps after the last word), and prints the
//! kept transcript, the new one and the time from key up to the final.
//!
//! Options:
//! - `--models DIR`, `--helper PATH`, `--limit N`;
//! - `--hold-ms N`: hold every press N ms, whatever the file's length (what
//!   the press does not cover is not heard);
//! - `--phrases FILE` (one phrase per line): the recognizer prefers them.
//!   The directory is then played twice, without phrases and with them, and
//!   each press with phrases also prints what the model heard and the best
//!   phrases;
//! - `--front FILE` (one phrase per line): front-app phrases
//!   (`set_front_phrases`), for the presses of `--front-presses 7,8,9`
//!   (1-based; default every press).
//!
//! Labels: a press whose index line has `said` (practice mode), or whose
//! file is in `DIR/labels.jsonl`, is scored right or wrong against it for
//! the kept transcript and each replay. Case, punctuation and filler words
//! are ignored (`phrase_guard::FILLERS`).
//!
//! Reads only; writes nothing. Never opens the microphone.

use reflex_voice::keep::IndexEntry;
use reflex_voice::phrase_guard::{words, FILLERS};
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
    words(s).join(" ")
}

/// As [`norm`], without filler words: what a label is compared on.
fn content(s: &str) -> String {
    words(s)
        .into_iter()
        .filter(|w| !FILLERS.contains(&w.as_str()))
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

fn lines(path: &str) -> Result<Vec<String>, std::io::Error> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// One pass over the directory: the text of each press.
fn pass(
    t: &LocalTranscriber,
    entries: &[IndexEntry],
    tail: Duration,
    hold: Option<u64>,
    front: &[String],
    front_presses: &Option<Vec<usize>>,
    verbose: bool,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let mut lat = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let n = i + 1;
        let in_front = front_presses.as_ref().is_none_or(|l| l.contains(&n));
        t.set_front_phrases(if in_front { front.to_vec() } else { Vec::new() });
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
        let text = text.join(" ");
        if let Some(ms) = after_up {
            lat.push(ms);
        }
        if verbose {
            if text.is_empty() && !partial.is_empty() {
                println!("     empty final after the partial {partial:?}");
            }
            if all.len() > 1 {
                // The app acts on the first final of a press.
                println!("     {} finals in one press: {all:?}", all.len());
            }
            println!(
                "{:>3} {} {:>5} ms  {}  kept {:?}  now {:?}",
                n,
                if norm(&text) == norm(&e.transcript) {
                    "same"
                } else {
                    "DIFF"
                },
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
        out.push(text);
    }
    println!(
        "{} presses; key up to final p50 {} ms, p95 {} ms, max {} ms",
        entries.len(),
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.95),
        lat.last().copied().unwrap_or(0)
    );
    Ok(out)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(arg("--dir").ok_or("--dir DIR is required")?);
    let tail = Duration::from_millis(
        arg("--tail-ms")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(100),
    );
    let hold: Option<u64> = arg("--hold-ms").map(|s| s.parse()).transpose()?;
    let mut entries = reflex_voice::keep::read_index(&dir)?;
    if let Some(n) = arg("--limit") {
        entries.truncate(n.parse()?);
    }
    let front = arg("--front")
        .map(|p| lines(&p))
        .transpose()?
        .unwrap_or_default();
    let front_presses: Option<Vec<usize>> = arg("--front-presses")
        .map(|s| s.split(',').map(|n| n.trim().parse()).collect())
        .transpose()?;
    let files: Vec<PathBuf> = entries.iter().map(|e| dir.join(&e.file)).collect();
    // Each pass plays the files again from the first.
    let passes = 1 + usize::from(arg("--phrases").is_some());
    let played: Vec<PathBuf> = (0..passes).flat_map(|_| files.clone()).collect();
    let t = LocalTranscriber::new(TranscriberConfig {
        input: Input::Wavs(TestWavs::new(TestSource::Files(played))),
        models_dir: arg("--models").map(PathBuf::from),
        helper: arg("--helper").map(PathBuf::from),
        ..TranscriberConfig::default()
    })?;
    t.wait_ready(Duration::from_secs(600))?;
    let mut columns: Vec<(&str, Vec<String>)> = vec![(
        "kept",
        entries.iter().map(|e| e.transcript.clone()).collect(),
    )];
    if let Some(p) = arg("--phrases") {
        println!("== without phrases");
        columns.push((
            "no phrases",
            pass(&t, &entries, tail, hold, &[], &None, true)?,
        ));
        t.set_phrases(lines(&p)?);
        let deadline = Instant::now() + Duration::from_secs(60);
        while t.phrases_ready().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (n, ms) = t.phrases_ready().ok_or("phrases not ready after 60 s")?;
        println!("== with phrases: {n} ready in {ms:.0} ms");
        columns.push((
            "phrases",
            pass(&t, &entries, tail, hold, &front, &front_presses, true)?,
        ));
    } else {
        columns.push((
            "now",
            pass(&t, &entries, tail, hold, &front, &front_presses, true)?,
        ));
    }
    let labelled = entries.iter().filter(|e| e.said.is_some()).count();
    if labelled == 0 {
        return Ok(());
    }
    println!("== against the labels ({labelled} labelled presses)");
    let mut right = vec![0usize; columns.len()];
    for (i, e) in entries.iter().enumerate() {
        let Some(said) = &e.said else { continue };
        let marks: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(c, (name, texts))| {
                let ok = content(&texts[i]) == content(said);
                right[c] += usize::from(ok);
                format!(
                    "{name} {} {:?}",
                    if ok { "right" } else { "WRONG" },
                    texts[i]
                )
            })
            .collect();
        println!(
            "{:>3} said {:?}{}: {}",
            i + 1,
            said,
            if e.practice { " (practice)" } else { "" },
            marks.join("  |  ")
        );
    }
    let totals: Vec<String> = columns
        .iter()
        .zip(&right)
        .map(|((name, _), r)| format!("{name} {r}/{labelled}"))
        .collect();
    println!("right: {}", totals.join(", "));
    Ok(())
}
