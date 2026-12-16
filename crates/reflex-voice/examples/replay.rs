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
//! - `--release-tail-ms N` (default 0): the release tail at each key up
//!   (`TranscriberConfig::release_tail_ms`); each press prints the tail the
//!   helper gave (0: speech had ended). A kept file ends at its key up, so
//!   with `--tail-ms 0` the helper sees what it saw live at key up;
//! - `--short-ms N`: only the presses of N ms or less;
//! - `--diag`: per press, the capture timing of the index (`first_sample_ms`,
//!   `start_ms`), where speech energy starts and ends in the clip, the level
//!   of its first 20 ms against the speech threshold (speech already at the
//!   first sample suggests a clipped first sound), and the final model's
//!   encoder frames (80 ms each) for the clip and for its speech;
//!   `SPEECH AT END` when speech energy reaches the end of the clip (the key
//!   went up while speaking), and how long the clip is quiet at its end;
//! - `--diag-only`: the `--diag` lines, without replaying.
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

/// `--diag` line for one kept file.
fn diag(path: &std::path::Path, e: &IndexEntry) -> String {
    let Ok(samples) = reflex_voice::audio::read_wav_16k(path) else {
        return "unreadable".into();
    };
    let det = reflex_voice::audio::SpeechDetector::default();
    let level = |f: &[f32]| {
        let ms =
            f.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / f.len().max(1) as f64;
        10.0 * ms.max(1e-12).log10()
    };
    let levels: Vec<f64> = samples.chunks_exact(320).map(level).collect();
    let floor = reflex_voice::score::percentile(&levels, 10.0).unwrap_or(-100.0);
    let threshold = (floor + det.above_floor_db).max(det.min_level_dbfs);
    let first = levels.first().copied().unwrap_or(-100.0);
    let bounds = det.bounds(&samples);
    // How long the clip has been quiet at its end (key up), as the helper's
    // release tail rule sees it: frames below the speech threshold, and
    // below it and 20 dB under the loudest frame.
    let peak = levels.iter().copied().fold(-200.0, f64::max);
    let quiet = |limit: f64| levels.iter().rev().take_while(|&&l| l < limit).count() * 20;
    let frames = |n: usize| n.div_ceil(1280);
    format!(
        "dur {} ms, first sample {:?} ms, engine {:?} ms, speech {}, first 20 ms {:.0} dB (threshold {:.0}){}, frames {} (speech {}), quiet at end {} ms ({} ms 20 dB under peak){}",
        e.duration_ms,
        e.first_sample_ms.map(|x| x.round()),
        e.start_ms.map(|x| x.round()),
        bounds.map_or("none".into(), |b| format!(
            "{:.0}-{:.0} ms",
            b.start_s * 1000.0,
            b.end_s * 1000.0
        )),
        first,
        threshold,
        if first >= threshold { " SPEECH AT START" } else { "" },
        frames(samples.len()),
        bounds.map_or(0, |b| frames(((b.end_s - b.start_s) * 16_000.0) as usize)),
        quiet(threshold),
        quiet(threshold.min(peak - 20.0)),
        // Speech still going when the key went up (the clip ends at key up).
        if bounds.is_some_and(|b| b.end_s * 1000.0 + 40.0 >= e.duration_ms as f64) {
            " SPEECH AT END"
        } else {
            ""
        },
    )
}

/// The two pooled vectors compared: the whole clip (`utterance`) and the
/// words only (mean of the word vectors, weighted by their length).
fn pooled(s: &reflex_voice::UtteranceSound) -> [Vec<f32>; 2] {
    let mut w = vec![0f32; s.utterance.len()];
    let mut total = 0f32;
    for word in &s.words {
        let len = (word.end_ms.saturating_sub(word.start_ms)).max(1) as f32;
        for (a, b) in w.iter_mut().zip(&word.vector) {
            *a += b * len;
        }
        total += len;
    }
    if total == 0.0 {
        w = s.utterance.clone();
    }
    [s.utterance.clone(), w]
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut d, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        d += x * y;
        na += x * x;
        nb += y * y;
    }
    d / (na.sqrt() * nb.sqrt()).max(1e-9)
}

/// `--loo`: leave-one-out nearest neighbour on the pooled vectors, with the
/// labels (`said`) and, separately, with weak labels (the kept transcript
/// and this replay agree on a phrase of the list).
fn loo(
    entries: &[IndexEntry],
    replay: &[String],
    list: &[String],
    sounds: &[Option<reflex_voice::UtteranceSound>],
) {
    for (name, labels) in [
        (
            "labels",
            entries
                .iter()
                .map(|e| e.said.as_deref().map(content))
                .collect::<Vec<_>>(),
        ),
        (
            "weak labels",
            entries
                .iter()
                .zip(replay)
                .map(|(e, r)| {
                    let (k, r) = (content(&e.transcript), content(r));
                    e.said
                        .as_deref()
                        .map(content)
                        .or_else(|| (k == r && list.contains(&k)).then_some(k))
                })
                .collect(),
        ),
    ] {
        let items: Vec<(usize, String, [Vec<f32>; 2])> = labels
            .iter()
            .enumerate()
            .filter_map(|(i, l)| Some((i, l.clone()?, pooled(sounds.get(i)?.as_ref()?))))
            .collect();
        let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
        for (_, l, _) in &items {
            *counts.entry(l.as_str()).or_default() += 1;
        }
        println!(
            "== leave-one-out, {name}: {} presses, {} commands {:?}",
            items.len(),
            counts.len(),
            counts.values().collect::<Vec<_>>()
        );
        for (vi, vname) in [(0, "whole clip"), (1, "words only")] {
            for rule in ["best", "mean"] {
                let (mut right, mut tried, mut margins_right, mut margins_wrong) =
                    (0, 0, Vec::new(), Vec::new());
                for (i, (_, label, v)) in items.iter().enumerate() {
                    // Only commands with another example can be found.
                    if counts[label.as_str()] < 2 {
                        continue;
                    }
                    let mut per: std::collections::BTreeMap<&str, Vec<f32>> = Default::default();
                    for (j, (_, l, w)) in items.iter().enumerate() {
                        if i != j {
                            per.entry(l.as_str())
                                .or_default()
                                .push(cosine(&v[vi], &w[vi]));
                        }
                    }
                    let mut scored: Vec<(f32, &str)> = per
                        .iter()
                        .map(|(l, c)| {
                            let s = if rule == "best" {
                                c.iter().cloned().fold(f32::MIN, f32::max)
                            } else {
                                c.iter().sum::<f32>() / c.len() as f32
                            };
                            (s, *l)
                        })
                        .collect();
                    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
                    tried += 1;
                    let margin = scored.get(1).map_or(1.0, |s| scored[0].0 - s.0);
                    if vi == 0 && rule == "best" {
                        println!(
                            "     press {:>3}: nearest {:?} {:.3}, next {:?} {:.3}{}",
                            items[i].0 + 1,
                            scored[0].1,
                            scored[0].0,
                            scored.get(1).map_or("-", |s| s.1),
                            scored.get(1).map_or(0.0, |s| s.0),
                            if scored[0].1 == label { "" } else { "  WRONG" }
                        );
                    }
                    if scored[0].1 == label {
                        right += 1;
                        margins_right.push(margin);
                    } else {
                        margins_wrong.push(margin);
                    }
                }
                let range = |m: &[f32]| {
                    if m.is_empty() {
                        "-".to_string()
                    } else {
                        let lo = m.iter().cloned().fold(f32::MAX, f32::min);
                        let hi = m.iter().cloned().fold(f32::MIN, f32::max);
                        format!("{lo:.3}..{hi:.3}")
                    }
                };
                println!(
                    "   {vname}, {rule} per command: {right}/{tried} right; margin right {} wrong {}",
                    range(&margins_right),
                    range(&margins_wrong)
                );
            }
        }
    }
}

/// `--loo`, second part: the transcriber's press verdict for each short
/// press (under 1200 ms), with exemplars from every other labelled press
/// (labels, else weak labels), default thresholds.
fn verdicts(
    entries: &[IndexEntry],
    replay: &[String],
    list: &[String],
    sounds: &[(
        Option<reflex_voice::UtteranceSound>,
        Option<reflex_voice::Hypotheses>,
    )],
) {
    use reflex_voice::exemplars::{
        verdict, Confidence, ExemplarConfig, Exemplars, PressOutcome, RecognizerSide,
    };
    let label = |i: usize| -> Option<String> {
        let e = &entries[i];
        let (k, r) = (content(&e.transcript), content(&replay[i]));
        e.said
            .as_deref()
            .map(content)
            .or_else(|| (k == r && list.contains(&k)).then_some(k))
    };
    let ok = PressOutcome {
        succeeded: true,
        ..PressOutcome::default()
    };
    println!("== press verdicts, short presses, exemplars from the other labelled presses");
    let mut tally: std::collections::BTreeMap<String, usize> = Default::default();
    for (i, e) in entries.iter().enumerate() {
        let Some((Some(sound), hyp)) = sounds.get(i) else {
            continue;
        };
        if e.duration_ms >= 1200 {
            continue;
        }
        let mut store = Exemplars::new(
            &sound.encoder,
            sound.utterance.len(),
            ExemplarConfig::default(),
        );
        for (j, (other, _)) in sounds.iter().enumerate() {
            if let (true, Some(l), Some(o)) = (i != j, label(j), other) {
                let _ = store.add(&l, &o.encoder, &o.utterance, ok, j as u64);
            }
        }
        let key = content(&replay[i]);
        let side = RecognizerSide {
            text: &replay[i],
            is_phrase: !key.is_empty() && list.contains(&key),
            low_confidence: false,
            lead: hyp.as_ref().and_then(|h| h.lead),
            short: true,
            best_candidate: hyp
                .as_ref()
                .filter(|h| h.chosen.is_none())
                .and_then(|h| h.candidates.first())
                .filter(|(_, s)| *s >= -8.0)
                .map(|(p, _)| p.as_str()),
        };
        let m = store.nearest(&sound.utterance, |c| list.contains(&c.to_string()));
        let v = verdict(&side, m, Some(&store));
        let truth = label(i);
        let named = v.command.as_deref().map(content);
        let outcome = match (&truth, v.confidence) {
            (None, _) => "no label",
            (Some(t), Confidence::High) if named.as_ref() == Some(t) => "high, right",
            (Some(_), Confidence::High) => "HIGH, WRONG",
            (Some(t), Confidence::Low) if named.as_ref() == Some(t) => "low, right",
            (Some(_), Confidence::Low) => "low, wrong",
        };
        *tally
            .entry(format!("{:?} / {outcome}", v.source))
            .or_default() += 1;
        println!(
            "{:>3} {:?} {:?} -> {:?}{}  [{outcome}]",
            i + 1,
            v.source,
            v.confidence,
            named,
            v.sound.as_ref().map_or(String::new(), |m| format!(
                "  sound {:?} {:.3} lead {:.3} n {}",
                m.command, m.similarity, m.lead, m.count
            )),
        );
    }
    for (k, n) in tally {
        println!("   {k}: {n}");
    }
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
// The options of one pass, passed as they are: a struct would only rename them.
#[allow(clippy::too_many_arguments)]
fn pass(
    t: &LocalTranscriber,
    entries: &[IndexEntry],
    tail: Duration,
    hold: Option<u64>,
    front: &[String],
    front_presses: &Option<Vec<usize>>,
    verbose: bool,
    sounds: &mut Vec<(
        Option<reflex_voice::UtteranceSound>,
        Option<reflex_voice::Hypotheses>,
    )>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    sounds.clear();
    let mut lat = Vec::new();
    let mut tails = 0usize;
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
            if let TranscriptUpdate::Final { text: s, .. } = ev.update {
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
        let tail_ms = t.last_release_tail_ms().unwrap_or(0);
        if tail_ms > 0 {
            tails += 1;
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
                "{:>3} {} {:>5} ms  tail {:>3}  {}  kept {:?}  now {:?}",
                n,
                if norm(&text) == norm(&e.transcript) {
                    "same"
                } else {
                    "DIFF"
                },
                after_up.map_or("-".into(), |m| m.to_string()),
                tail_ms,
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
                if h.short || h.lead.is_some() {
                    println!(
                        "     lead {}{}{}",
                        h.lead.map_or("-".into(), |l| format!("{l:.2}")),
                        if h.short { "  short" } else { "" },
                        if h.low_confidence {
                            "  LOW CONFIDENCE"
                        } else {
                            ""
                        }
                    );
                }
            }
        }
        out.push(text);
        sounds.push((
            t.wait_utterance_sound(Duration::from_secs(3)),
            t.last_hypotheses(),
        ));
    }
    println!(
        "{} presses, {tails} with a release tail; key up to final p50 {} ms, p95 {} ms, max {} ms",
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
    if let Some(n) = arg("--short-ms") {
        let n: u64 = n.parse()?;
        entries.retain(|e| e.duration_ms <= n);
    }
    if std::env::args().any(|a| a == "--diag" || a == "--diag-only") {
        for (i, e) in entries.iter().enumerate() {
            println!("{:>3} {}  {}", i + 1, e.file, diag(&dir.join(&e.file), e));
        }
        if std::env::args().any(|a| a == "--diag-only") {
            return Ok(());
        }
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
        release_tail_ms: arg("--release-tail-ms")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(0),
        short_mode_ms: arg("--short-mode-ms")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(0),
        ..TranscriberConfig::default()
    })?;
    t.wait_ready(Duration::from_secs(600))?;
    let mut sounds = Vec::new();
    let mut columns: Vec<(&str, Vec<String>)> = vec![(
        "kept",
        entries.iter().map(|e| e.transcript.clone()).collect(),
    )];
    if let Some(p) = arg("--phrases") {
        println!("== without phrases");
        columns.push((
            "no phrases",
            pass(&t, &entries, tail, hold, &[], &None, true, &mut sounds)?,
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
            pass(
                &t,
                &entries,
                tail,
                hold,
                &front,
                &front_presses,
                true,
                &mut sounds,
            )?,
        ));
    } else {
        columns.push((
            "now",
            pass(
                &t,
                &entries,
                tail,
                hold,
                &front,
                &front_presses,
                true,
                &mut sounds,
            )?,
        ));
    }
    if std::env::args().any(|a| a == "--loo") {
        let last = &columns.last().expect("a pass").1;
        let list: Vec<String> = arg("--phrases")
            .map(|p| lines(&p))
            .transpose()?
            .unwrap_or_default()
            .iter()
            .map(|p| content(p))
            .collect();
        let only: Vec<_> = sounds.iter().map(|s| s.0.clone()).collect();
        loo(&entries, last, &list, &only);
        verdicts(&entries, last, &list, &sounds);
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
