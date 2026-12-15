//! `record`: the human reads each command aloud and the tool saves it as a
//! 16 kHz mono WAV plus a manifest line. Built only with the `record` feature.
//!
//! The microphone is opened when the human presses Enter to start a take and
//! closed when they press Enter to stop. Nothing is recorded in between takes.

use crate::manifest::{self, Entry};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reflex_voice::audio::{resample, to_mono, write_wav_16k, SpeechDetector, SAMPLE_RATE};
use reflex_voice::commands::Command;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

const PERMISSION_HELP: &str =
    "The microphone gave only digital silence. On macOS this almost always means the \
terminal app has no microphone permission. Open System Settings > Privacy & Security > Microphone, \
turn it on for your terminal (Terminal, iTerm, Ghostty...), quit and reopen the terminal, then run \
`reflex-voice-bench record` again. It resumes where you stopped.";

fn prompt(msg: &str) -> Option<String> {
    print!("{msg}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_lowercase()),
    }
}

/// Records one take: opens the mic, waits for Enter, closes the mic.
/// Returns 16 kHz mono samples.
fn take() -> Result<Vec<f32>, String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or("no input device found. Is a microphone connected, and does the terminal have microphone permission?")?;
    let config = device
        .default_input_config()
        .map_err(|e| format!("cannot query the microphone ({e}). {PERMISSION_HELP}"))?;
    let rate = config.sample_rate().0;
    let channels = usize::from(config.channels());
    let buf: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let err_fn = |e| eprintln!("microphone error: {e}");
    let stream_config: cpal::StreamConfig = config.clone().into();
    let b = Arc::clone(&buf);
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &stream_config,
            move |d: &[f32], _| b.lock().map(|mut v| v.extend_from_slice(d)).unwrap_or(()),
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            &stream_config,
            move |d: &[i16], _| {
                b.lock()
                    .map(|mut v| v.extend(d.iter().map(|&s| f32::from(s) / 32768.0)))
                    .unwrap_or(())
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream(
            &stream_config,
            move |d: &[u16], _| {
                b.lock()
                    .map(|mut v| v.extend(d.iter().map(|&s| (f32::from(s) - 32768.0) / 32768.0)))
                    .unwrap_or(())
            },
            err_fn,
            None,
        ),
        other => return Err(format!("unsupported microphone sample format {other:?}")),
    }
    .map_err(|e| format!("cannot open the microphone ({e}). {PERMISSION_HELP}"))?;
    stream
        .play()
        .map_err(|e| format!("cannot start the microphone ({e}). {PERMISSION_HELP}"))?;
    println!("  ● recording... speak, then press Enter to stop");
    let _ = prompt("");
    drop(stream); // closes the microphone
    let raw = buf.lock().map(|v| v.clone()).unwrap_or_default();
    Ok(resample(&to_mono(&raw, channels), rate, SAMPLE_RATE))
}

/// Runs the recording session. `only` re-records just those ids.
pub fn record(dir: &Path, commands: &[Command], only: &[String]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries = manifest::read(dir)?;
    let todo: Vec<&Command> = commands
        .iter()
        .filter(|c| {
            if only.is_empty() {
                !entries.iter().any(|e| e.id == c.id)
            } else {
                only.contains(&c.id)
            }
        })
        .collect();
    println!(
        "Audio goes to {}\n{} of {} commands recorded, {} to do.\n\
         For each command: press Enter, say it the way you would say it to your Mac, press Enter.\n\
         Speak naturally. Leave a short pause before stopping.\n",
        dir.display(),
        entries.len(),
        commands.len(),
        todo.len()
    );
    let detector = SpeechDetector::default();
    let total = commands.len();
    for c in todo {
        let n = commands.iter().position(|x| x.id == c.id).unwrap_or(0) + 1;
        loop {
            println!("[{n}/{total}] {}   \"{}\"", c.id, c.text);
            match prompt("  Enter = start recording, s = skip, q = quit: ").as_deref() {
                None | Some("q") => {
                    println!("Stopped. Run the same command again to resume.");
                    return Ok(());
                }
                Some("s") => break,
                _ => {}
            }
            let samples = take()?;
            let secs = samples.len() as f64 / f64::from(SAMPLE_RATE);
            if samples.iter().all(|&s| s == 0.0) {
                return Err(PERMISSION_HELP.to_string());
            }
            let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            let bounds = detector.bounds(&samples);
            println!(
                "  {secs:.1} s, peak {:.0} dBFS, speech {}",
                20.0 * f64::from(peak.max(1e-6)).log10(),
                bounds
                    .map(|b| format!("{:.2}-{:.2} s", b.start_s, b.end_s))
                    .unwrap_or_else(|| "NOT FOUND (too quiet?)".into())
            );
            if peak >= 0.99 {
                println!(
                    "  warning: the take clips; move back from the microphone or lower input gain"
                );
            }
            match prompt("  Enter = keep, r = record again, q = quit without keeping: ").as_deref()
            {
                None | Some("q") => {
                    println!("Stopped. This take was not saved.");
                    return Ok(());
                }
                Some("r") => continue,
                _ => {}
            }
            let file = format!("{}.wav", c.id);
            write_wav_16k(&dir.join(&file), &samples).map_err(|e| e.to_string())?;
            manifest::upsert(
                &mut entries,
                Entry {
                    id: c.id.clone(),
                    file,
                    text: c.text.clone(),
                    trigger: c.trigger.clone(),
                    source: "human".into(),
                    duration_s: secs,
                },
            );
            manifest::write(dir, &entries)?;
            break;
        }
    }
    println!(
        "Done: {} of {} recorded in {}",
        entries.len(),
        total,
        dir.display()
    );
    Ok(())
}
