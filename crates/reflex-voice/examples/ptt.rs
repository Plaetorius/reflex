//! Push-to-talk in the terminal.
//!
//! ```text
//! cargo run --release -p reflex-voice --example ptt                   # Enter starts, Enter stops
//! cargo run --release -p reflex-voice --example ptt -- --seconds 4    # one press of 4 s
//! cargo run --release -p reflex-voice --example ptt -- --wav x.wav    # play a file instead of the microphone
//! REFLEX_VOICE_TEST_DIR=dir cargo run --release -p reflex-voice --example ptt -- --seconds 3 --presses 3
//! ```
//!
//! `--presses N` repeats a fixed press N times (default 1), for example with
//! `REFLEX_VOICE_TEST_DIR` (see `reflex_voice::test_audio`).
//! Other options: `--models DIR`, `--helper PATH`, `--fake` (the fake helper,
//! no model; build it first with `cargo build -p reflex-voice`).
//! Prints partials, the end-of-utterance mark and the final, with the time
//! since key down and since key up.

use reflex_voice::{
    HelperCommand, Input, LocalTranscriber, Transcriber, TranscriberConfig, TranscriptUpdate,
};
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds: Option<f64> = arg("--seconds").map(|s| s.parse()).transpose()?;
    let mut presses_left: u32 = arg("--presses")
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(1);
    let (input, clip_s) = match arg("--wav") {
        Some(p) => {
            let s = reflex_voice::audio::read_wav_16k(std::path::Path::new(&p))?;
            let secs = s.len() as f64 / 16_000.0;
            (Input::Samples(Arc::from(s)), Some(secs))
        }
        None => (Input::Microphone, None),
    };
    let created = Instant::now();
    let t = if std::env::args().any(|a| a == "--fake") {
        let exe = std::env::current_exe()?;
        let fake = exe
            .parent()
            .and_then(|d| d.parent())
            .map(|d| d.join("reflex-voice-fake-helper"))
            .ok_or("no fake helper path")?;
        LocalTranscriber::with_command(
            HelperCommand {
                program: fake,
                args: vec![],
            },
            input,
            80,
        )?
    } else {
        LocalTranscriber::new(TranscriberConfig {
            input,
            models_dir: arg("--models").map(PathBuf::from),
            helper: arg("--helper").map(PathBuf::from),
            ..TranscriberConfig::default()
        })?
    };
    eprintln!("loading speech models...");
    let load_ms = t.wait_ready(Duration::from_secs(600))?;
    eprintln!(
        "ready: helper load {load_ms} ms, {} ms since start; microphone permission: {:?}",
        created.elapsed().as_millis(),
        t.mic_permission()
    );

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        // A fixed press: --seconds N, or the wav length plus 0.6 s of silence.
        let fixed = seconds.or(clip_s.map(|s| s + 0.6));
        if fixed.is_none() {
            eprintln!("Enter to talk, q then Enter to quit");
            match lines.next() {
                Some(Ok(l)) if l.trim() == "q" => break,
                Some(Ok(_)) => {}
                _ => break,
            }
        }
        let down = Instant::now();
        let up: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let rx = t.start()?;
        println!("[key down]");
        let up2 = Arc::clone(&up);
        let printer = std::thread::spawn(move || {
            for e in rx {
                let since_down = down.elapsed().as_millis();
                let since_up = up2
                    .lock()
                    .ok()
                    .and_then(|u| u.map(|u| format!(", key up +{} ms", u.elapsed().as_millis())))
                    .unwrap_or_default();
                match e.update {
                    TranscriptUpdate::Partial(s) => {
                        println!("  partial  {since_down:>6} ms{since_up}  {s}")
                    }
                    TranscriptUpdate::EndOfUtterance => {
                        println!("  -- end of utterance {since_down:>6} ms{since_up}")
                    }
                    TranscriptUpdate::Heard(s) => {
                        println!("  heard    {since_down:>6} ms{since_up}  {s:?}")
                    }
                    TranscriptUpdate::Final { text: s, .. } => {
                        println!("  FINAL    {since_down:>6} ms{since_up}  {s:?}")
                    }
                }
            }
        });
        match fixed {
            Some(s) => std::thread::sleep(Duration::from_secs_f64(s)),
            None => {
                eprintln!("talking... Enter to stop");
                let _ = lines.next();
            }
        }
        *up.lock().map_err(|_| "lock")? = Some(Instant::now());
        t.stop();
        println!("[key up at {} ms]", down.elapsed().as_millis());
        let _ = printer.join();
        if let Some(c) = t.last_utterance_audio() {
            println!(
                "[clip: {:.2} s in memory]",
                c.samples.len() as f64 / f64::from(c.sample_rate)
            );
        }
        if let Some(c) = t.last_capture() {
            println!("[capture: {c}]");
        }
        if let Some(e) = t.take_error() {
            eprintln!("error: {e}");
        }
        if fixed.is_some() {
            presses_left = presses_left.saturating_sub(1);
            if presses_left == 0 {
                break;
            }
        }
    }
    Ok(())
}
