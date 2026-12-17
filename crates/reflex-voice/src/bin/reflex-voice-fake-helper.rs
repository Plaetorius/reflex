//! A stand-in for the `reflex-voice-coreml` helper that loads no model and
//! opens no microphone. It speaks the same pipe protocol (see
//! `src/protocol.rs`), so the library and the app can be tested offline.
//!
//! It "recognises" a fixed script: one more word of `--script` per
//! `--ms-per-word` of non-silent audio received. `M` (microphone) produces
//! fake non-silent audio every 100 ms until `S`, which sends a `capture` line
//! (first sample 100 ms after key down) before the end of the utterance.
//! `S` with a release tail (`u32` ms) first sends a `tail` line and keeps
//! the fake audio coming that long; `S` with 0 during a tail, or `M`, ends
//! it at once. `T` (fed audio) answers with a `tail` line: 0 when the last
//! 100 ms fed were silent (speech had ended), else the tail asked.
//!
//! Options (all optional):
//! - `--script TEXT` (default "open slack")
//! - `--ms-per-word N` (default 100)
//! - `--load-ms N`: delay before `ready` (default 0)
//! - `--final-delay-ms N`: time to compute a final (default 20)
//! - `--mic-status S`: authorized, denied, not_determined, restricted
//!   (default authorized). Like the real helper, a press with
//!   `not_determined` fails with `permission_requested` (the macOS prompt is
//!   shown) and the status then becomes `--after-prompt S` (default denied:
//!   the user clicked "Don't Allow")
//! - `--die-on-begin K`: exit abruptly when the K-th key press of this process
//!   begins
//! - `--die-after-words N`: exit abruptly once N words were recognised in a
//!   press (the helper dying mid-utterance)
//! - `--die-after-ms N`: exit abruptly N ms after start, idle (its pipes
//!   close)
//! - `--orphan-pipe-after-ms N`: N ms after start, leave a `sleep 5` child
//!   holding its pipes open, then exit: a dead helper whose pipe does not
//!   close (found only by its exit status)
//! - `--model-eou-after-words N`: send a model end of utterance and a final
//!   once N words were recognised, then start a new segment
//! - `--eou-on-silence-ms N`: like the real streaming model in a long
//!   press, send an end of utterance and a final for the words of the
//!   current segment once N ms of silence follow them, then start a new
//!   segment (hands-free tests)
//! - `--encoder-id ID`: echoed in sound lines (default `fake-encoder-v1`)
//! - `--mic-device UID`: accepted and echoed on stderr at start
//!   (`fake helper: mic device UID`, or `... default` without it), so tests
//!   see what was passed
//! - `--mic-tail-timer-ms N`: how long a granted microphone tail runs before
//!   it ends by itself (default: the tail asked). Tests set it long so the
//!   tail ends only by a cancel or a key down.
//!
//! With phrases (`P` frame), context phrases (`C`) or front phrases (`F`), a final equal to one
//! ignoring case becomes that phrase, after a `hypotheses` line.
//! `--choose PHRASE`: that phrase, if listed, replaces any final (as the
//! real helper may when the audio fits it), to test the library's guard.
//! `--no-heard`: final lines without the raw transcript (an older helper).
//! `--final-text TEXT`: the final model's transcript at key up, in place of
//! the script (the two models disagreeing); partials still follow the
//! script, and the final line reports the last one.
//!
//! In live mode each key press ends with a sound line after `done`, with
//! deterministic vectors of `reflex_voice::fake::DIM` values: a word's vector
//! depends only on the word (`reflex_voice::fake::word_vector`), and the utterance vector is the mean of
//! its words' vectors. Each word spans `--ms-per-word` from the start.

use reflex_voice::fake::{word_vector as fake_word_vector, DIM as FAKE_DIM};
use reflex_voice::protocol::{self, encode_pcm16};
use serde_json::json;
use std::io::{BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

enum Cmd {
    Begin(f64),
    Audio(Vec<f32>),
    End,
    Phrases(Vec<String>),
    Context(Vec<String>),
    Front(Vec<String>),
    Failed(&'static str, String),
}

fn sound_line(encoder: &str, words: &[String], ms_per_word: f64) -> serde_json::Value {
    if words.is_empty() {
        return json!({"ev": "sound", "encoder": encoder, "compute_ms": 0.0});
    }
    let vectors: Vec<Vec<f32>> = words.iter().map(|w| fake_word_vector(w)).collect();
    let utterance: Vec<f32> = (0..FAKE_DIM)
        .map(|i| vectors.iter().map(|v| v[i]).sum::<f32>() / vectors.len() as f32)
        .collect();
    let list: Vec<serde_json::Value> = words
        .iter()
        .zip(&vectors)
        .enumerate()
        .map(|(k, (w, v))| {
            json!({"word": w, "start_ms": (k as f64 * ms_per_word) as u64,
                   "end_ms": ((k + 1) as f64 * ms_per_word) as u64, "vector": v})
        })
        .collect();
    json!({"ev": "sound", "encoder": encoder, "utterance": utterance, "words": list, "compute_ms": 0.0})
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn send(v: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}

fn num(name: &str, default: u64) -> u64 {
    arg(name).and_then(|s| s.parse().ok()).unwrap_or(default)
}

/// A frame's `u32` little-endian payload; 0 when empty.
fn u32_body(body: &[u8]) -> u32 {
    body.get(..4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .unwrap_or(0)
}

fn read_frame(r: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).ok()?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).ok()?;
    Some((head[0], body))
}

fn main() {
    let script: Vec<String> = arg("--script")
        .unwrap_or_else(|| "open slack".into())
        .split_whitespace()
        .map(String::from)
        .collect();
    let ms_per_word = num("--ms-per-word", 100).max(1) as f64;
    let final_delay = Duration::from_millis(num("--final-delay-ms", 20));
    let die_on_begin = num("--die-on-begin", 0);
    let die_after_words = num("--die-after-words", 0) as usize;
    let eou_after = num("--model-eou-after-words", 0) as usize;
    let eou_silence = (num("--eou-on-silence-ms", 0) * 16) as usize;
    let mic_status = arg("--mic-status").unwrap_or_else(|| "authorized".into());
    let live = std::env::args().any(|a| a == "--live");
    let encoder = arg("--encoder-id").unwrap_or_else(|| reflex_voice::fake::ENCODER.into());

    let die_after_ms = num("--die-after-ms", 0);
    if die_after_ms > 0 {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(die_after_ms));
            std::process::exit(3);
        });
    }
    let orphan_after_ms = num("--orphan-pipe-after-ms", 0);
    if orphan_after_ms > 0 {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(orphan_after_ms));
            // The child inherits stdin, stdout and stderr.
            let _ = std::process::Command::new("/bin/sleep").arg("5").spawn();
            std::process::exit(3);
        });
    }
    eprintln!(
        "fake helper: mic device {}",
        arg("--mic-device").unwrap_or_else(|| "default".into())
    );
    let (tx, rx) = mpsc::channel::<Cmd>();
    if live {
        send(json!({"ev": "mic", "status": mic_status}));
    }

    // Reader: frames are accepted from the start, as in the real helper.
    let mic_on = Arc::new(AtomicBool::new(false));
    // The microphone press number, so a tail timer of an earlier press
    // never ends a later one.
    let mic_lock = Arc::new(Mutex::new(0u64));
    {
        let tx = tx.clone();
        let mic_on = Arc::clone(&mic_on);
        let mic_lock = Arc::clone(&mic_lock);
        let mut mic_status = mic_status.clone();
        let after_prompt = arg("--after-prompt").unwrap_or_else(|| "denied".into());
        // Ends the microphone press in progress: capture line, then the end.
        let end_mic = |tx: &mpsc::Sender<Cmd>, mic_on: &AtomicBool, tail_ms: u32| {
            if mic_on.swap(false, Ordering::SeqCst) {
                // Fake audio starts 100 ms after key down.
                send(json!({"ev": "capture", "first_sample_ms": 100.0,
                    "start_ms": 0.0, "prepared": true, "tail_ms": f64::from(tail_ms),
                    "tail_complete": true, "release_tail_ms": tail_ms}));
                let _ = tx.send(Cmd::End);
            }
        };
        std::thread::spawn(move || {
            let mut r = BufReader::new(std::io::stdin());
            // Whether the last 100 ms of fed audio held sound.
            let mut recent: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
            let mut tail_on = false;
            let mut tail_granted = 0u32;
            while let Some((tag, body)) = read_frame(&mut r) {
                match tag {
                    protocol::BEGIN => {
                        let start = if body.len() == 8 {
                            let mut b = [0u8; 8];
                            b.copy_from_slice(&body);
                            u64::from_le_bytes(b) as f64
                        } else {
                            now_ms()
                        };
                        recent.clear();
                        let _ = tx.send(Cmd::Begin(start));
                    }
                    protocol::AUDIO => {
                        let s: Vec<f32> = body
                            .chunks_exact(4)
                            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                            .collect();
                        recent.extend(&s);
                        while recent.len() > 1600 {
                            recent.pop_front();
                        }
                        let _ = tx.send(Cmd::Audio(s));
                    }
                    protocol::TAIL => {
                        let asked = u32_body(&body);
                        let loud = recent.iter().any(|x| x.abs() > 0.01);
                        send(json!({"ev": "tail", "ms": if loud { asked } else { 0 }}));
                    }
                    protocol::END => {
                        let _ = tx.send(Cmd::End);
                    }
                    protocol::PHRASES => {
                        let list: Vec<String> = serde_json::from_slice(&body).unwrap_or_default();
                        let _ = tx.send(Cmd::Phrases(list));
                    }
                    protocol::CONTEXT => {
                        let list: Vec<String> = serde_json::from_slice(&body).unwrap_or_default();
                        let _ = tx.send(Cmd::Context(list));
                    }
                    protocol::FRONT => {
                        let list: Vec<String> = serde_json::from_slice(&body).unwrap_or_default();
                        let _ = tx.send(Cmd::Front(list));
                    }
                    protocol::MIC_START if live => {
                        send(json!({"ev": "mic", "status": mic_status}));
                        if mic_status == "not_determined" {
                            mic_status = after_prompt.clone();
                            send(json!({"ev": "mic", "status": mic_status}));
                            let _ = tx.send(Cmd::Failed(
                                "permission_requested",
                                "macOS is asking for microphone permission".into(),
                            ));
                            continue;
                        }
                        if mic_status != "authorized" {
                            let _ = tx.send(Cmd::Failed(
                                "not_permitted",
                                "microphone permission is not granted".into(),
                            ));
                            continue;
                        }
                        let mut press = mic_lock.lock().unwrap_or_else(|e| e.into_inner());
                        // A press still in its release tail ends first.
                        end_mic(&tx, &mic_on, tail_granted);
                        tail_on = false;
                        *press += 1;
                        let n = *press;
                        mic_on.store(true, Ordering::SeqCst);
                        let _ = tx.send(Cmd::Begin(now_ms()));
                        let (tx, mic_on, mic_lock) =
                            (tx.clone(), Arc::clone(&mic_on), Arc::clone(&mic_lock));
                        std::thread::spawn(move || loop {
                            std::thread::sleep(Duration::from_millis(100));
                            let press = mic_lock.lock().unwrap_or_else(|e| e.into_inner());
                            if *press != n || !mic_on.load(Ordering::SeqCst) {
                                return;
                            }
                            let _ = tx.send(Cmd::Audio(vec![0.5; 1600]));
                        });
                    }
                    protocol::MIC_STOP if live => {
                        let asked = u32_body(&body);
                        let press = mic_lock.lock().unwrap_or_else(|e| e.into_inner());
                        if asked == 0 || tail_on || !mic_on.load(Ordering::SeqCst) {
                            // Key up without a tail, or a cancel during one.
                            end_mic(&tx, &mic_on, if tail_on { tail_granted } else { 0 });
                            tail_on = false;
                            continue;
                        }
                        // The fake audio is always sound: the whole tail.
                        tail_on = true;
                        tail_granted = asked;
                        send(json!({"ev": "tail", "ms": asked}));
                        let timer = arg("--mic-tail-timer-ms")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(u64::from(asked));
                        let n = *press;
                        let (tx, mic_on, mic_lock) =
                            (tx.clone(), Arc::clone(&mic_on), Arc::clone(&mic_lock));
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(timer));
                            let press = mic_lock.lock().unwrap_or_else(|e| e.into_inner());
                            if *press == n {
                                end_mic(&tx, &mic_on, asked);
                            }
                        });
                    }
                    protocol::QUIT => std::process::exit(0),
                    _ => {}
                }
            }
            std::process::exit(0);
        });
    }

    std::thread::sleep(Duration::from_millis(num("--load-ms", 0)));
    send(json!({"ev": "ready", "load_ms": num("--load-ms", 0)}));

    let mut begins = 0u64;
    let mut start = 0.0f64;
    let mut samples: Vec<f32> = Vec::new();
    let mut speech_ms = 0.0f64;
    let mut seg_from = 0usize; // first word of the current segment
    let mut shown = 0usize; // words shown so far
    let mut finals = 0u32;
    let mut silent_run = 0usize; // silent samples since the last sound
    let mut phrases: Vec<String> = Vec::new();
    let mut context: Vec<String> = Vec::new();
    let mut front: Vec<String> = Vec::new();
    let force = arg("--choose");
    let no_heard = std::env::args().any(|a| a == "--no-heard");
    let final_text = arg("--final-text");
    let at = |start: f64, n: usize| (start + n as f64 / 16.0) as u64;
    for cmd in rx {
        match cmd {
            Cmd::Begin(s) => {
                begins += 1;
                if begins == die_on_begin {
                    std::process::exit(3);
                }
                start = s;
                samples.clear();
                speech_ms = 0.0;
                seg_from = 0;
                shown = 0;
                finals = 0;
                silent_run = 0;
            }
            Cmd::Audio(s) => {
                speech_ms += s.iter().filter(|x| x.abs() > 0.01).count() as f64 / 16.0;
                for x in &s {
                    silent_run = if x.abs() > 0.01 { 0 } else { silent_run + 1 };
                }
                samples.extend_from_slice(&s);
                let words = ((speech_ms / ms_per_word) as usize).min(script.len());
                if words > shown {
                    shown = words;
                    if die_after_words > 0 && shown >= die_after_words {
                        send(json!({"ev": "partial", "text": script[seg_from..shown].join(" ")}));
                        std::process::exit(3);
                    }
                    let text = script[seg_from..shown].join(" ");
                    send(
                        json!({"ev": "partial", "text": text, "at_unix_ms": at(start, samples.len())}),
                    );
                    if eou_after > 0 && shown - seg_from >= eou_after && shown < script.len() {
                        send(json!({"ev": "eou", "at_unix_ms": at(start, samples.len())}));
                        std::thread::sleep(final_delay);
                        send(
                            json!({"ev": "final", "text": text, "at_unix_ms": at(start, samples.len()), "audio_ms": samples.len() / 16}),
                        );
                        seg_from = shown;
                        finals += 1;
                    }
                }
                if eou_silence > 0 && silent_run >= eou_silence && shown > seg_from {
                    let text = script[seg_from..shown].join(" ");
                    let end = at(start, samples.len());
                    send(json!({"ev": "eou", "at_unix_ms": end}));
                    std::thread::sleep(final_delay);
                    send(
                        json!({"ev": "final", "text": text, "heard": text, "partial": text, "at_unix_ms": end}),
                    );
                    seg_from = shown;
                    finals += 1;
                }
            }
            Cmd::End => {
                if live {
                    let pcm: Vec<i16> = samples
                        .iter()
                        .map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16)
                        .collect();
                    send(
                        json!({"ev": "clip", "started_unix_ms": start as u64, "pcm16": encode_pcm16(&pcm)}),
                    );
                }
                if finals == 0 || shown > seg_from {
                    let end = at(start, samples.len());
                    send(json!({"ev": "eou", "at_unix_ms": end}));
                    std::thread::sleep(final_delay);
                    let partial = script[seg_from..shown].join(" ");
                    let mut text = final_text.clone().unwrap_or_else(|| partial.clone());
                    let heard = text.clone();
                    if !phrases.is_empty() || !context.is_empty() || !front.is_empty() {
                        // A phrase equal to what was heard, ignoring case,
                        // replaces it (the real helper scores the audio).
                        let chosen = context
                            .iter()
                            .chain(&front)
                            .chain(&phrases)
                            .find(|p| {
                                p.eq_ignore_ascii_case(&text)
                                    || force.as_deref() == Some(p.as_str())
                            })
                            .cloned();
                        send(json!({"ev": "hypotheses", "heard": text, "chosen": chosen,
                            "candidates": chosen.iter().map(|c| json!({"text": c, "score": 0.0})).collect::<Vec<_>>(),
                            "compute_ms": 0.0}));
                        if let Some(c) = chosen {
                            text = c;
                        }
                    }
                    if no_heard {
                        send(json!({"ev": "final", "text": text, "at_unix_ms": end}));
                    } else {
                        send(
                            json!({"ev": "final", "text": text, "heard": heard, "partial": partial, "at_unix_ms": end, "audio_ms": samples.len() / 16}),
                        );
                    }
                }
                send(json!({"ev": "done"}));
                if live {
                    send(sound_line(&encoder, &script[..shown], ms_per_word));
                }
            }
            Cmd::Context(list) => context = list,
            Cmd::Front(list) => front = list,
            Cmd::Phrases(list) => {
                send(json!({"ev": "phrases", "count": list.len(), "build_ms": 0.0}));
                phrases = list;
            }
            Cmd::Failed(kind, message) => {
                send(json!({"ev": "error", "kind": kind, "message": message}));
                send(json!({"ev": "done"}));
                if live {
                    send(sound_line(&encoder, &[], ms_per_word));
                }
            }
        }
    }
}
