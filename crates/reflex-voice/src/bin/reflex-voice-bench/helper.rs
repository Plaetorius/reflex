//! Options that run in the Swift Core ML helper process
//! (`swift/`, binary `reflex-voice-coreml`). See the protocol at the top of
//! `swift/Sources/ReflexVoiceCoreML.swift`.

use crate::option::{Ev, SpeechOption, Usage};
use reflex_types::TranscriptUpdate;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where `swift build` puts the helper when built as README.md says.
pub const DEFAULT_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/reflex-voice/swift/release/reflex-voice-coreml"
);

/// Which models the helper runs.
#[derive(Debug, Clone)]
pub enum HelperMode {
    /// Streaming EOU 120M for partials and end of utterance, TDT 0.6B v2 for finals.
    TwoModel {
        /// Directory with `streaming_encoder.mlmodelc`, `decoder.mlmodelc`,
        /// `joint_decision.mlmodelc`, `vocab.json` (160 ms export).
        eou_dir: PathBuf,
        /// Directory with `Preprocessor`, `Encoder`, `Decoder`,
        /// `JointDecision` `.mlmodelc` and `parakeet_vocab.json`.
        tdt_dir: PathBuf,
        /// Silence after the model's EOU token before it is confirmed.
        eou_debounce_ms: u32,
    },
    /// Parakeet Unified 0.6B streaming, partials and final from one session.
    Unified {
        /// Directory with the `parakeet_unified_*` bundles and `vocab.json`.
        dir: PathBuf,
    },
}

/// A speech option served by the Swift helper.
pub struct HelperOption {
    name: String,
    detail: String,
    child: Child,
    stdin: ChildStdin,
    rx: Option<Receiver<(Instant, Ev)>>,
    load_ms: f64,
}

fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(tag);
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// Parses one line of helper output into an event. Unknown lines are errors
/// so a protocol mismatch is loud.
pub fn parse_line(line: &str) -> Ev {
    let v: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Ev::Error(format!("helper sent non-JSON line {line:?}: {e}")),
    };
    let text = || {
        v.get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string()
    };
    match v.get("ev").and_then(|e| e.as_str()) {
        Some("partial") => Ev::Transcript(TranscriptUpdate::Partial(text())),
        Some("eou") => Ev::Transcript(TranscriptUpdate::EndOfUtterance),
        Some("final") => Ev::Transcript(TranscriptUpdate::Final(text())),
        Some("done") => Ev::Done,
        Some("trace") => Ev::Trace(v.clone()),
        Some("usage") => {
            let f = |k: &str| v.get(k).and_then(|x| x.as_f64());
            let u = |k: &str| v.get(k).and_then(|x| x.as_u64());
            Ev::Usage(Usage {
                user_s: f("user_s").unwrap_or(0.0),
                sys_s: f("sys_s").unwrap_or(0.0),
                max_rss_bytes: u("max_rss_bytes").unwrap_or(0),
                peak_phys_footprint_bytes: u("peak_phys_footprint_bytes"),
            })
        }
        Some("error") => Ev::Error(
            v.get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown helper error")
                .to_string(),
        ),
        // "ready" is consumed by `HelperOption::spawn`.
        Some("ready") => Ev::Error("helper sent a second ready".into()),
        _ => Ev::Error(format!("helper sent unknown line {line:?}")),
    }
}

fn require_dir(p: &Path, what: &str) -> Result<(), String> {
    if p.is_dir() {
        Ok(())
    } else {
        Err(format!(
            "{what} not found at {}. Run crates/reflex-voice/scripts/download-models.sh first.",
            p.display()
        ))
    }
}

impl HelperOption {
    /// Starts the helper and waits until its models are loaded.
    pub fn spawn(helper: &Path, mode: HelperMode) -> Result<Self, String> {
        if !helper.is_file() {
            return Err(format!(
                "Core ML helper not found at {}. Build it with: swift build -c release \
                 --package-path crates/reflex-voice/swift --scratch-path target/reflex-voice/swift",
                helper.display()
            ));
        }
        let mut cmd = Command::new(helper);
        let (name, detail) = match &mode {
            HelperMode::TwoModel {
                eou_dir,
                tdt_dir,
                eou_debounce_ms,
            } => {
                require_dir(eou_dir, "EOU model")?;
                require_dir(tdt_dir, "TDT v2 model")?;
                cmd.arg("--mode")
                    .arg("two-model")
                    .arg("--eou-dir")
                    .arg(eou_dir)
                    .arg("--tdt-dir")
                    .arg(tdt_dir)
                    .arg("--eou-debounce-ms")
                    .arg(eou_debounce_ms.to_string());
                (
                    "two-model".to_string(),
                    format!(
                        "partials + EOU: parakeet_realtime_eou_120m-v1 Core ML (FluidInference, 160 ms chunks, \
                         CPU+ANE) from {}; finals: parakeet-tdt-0.6b-v2 Core ML (FluidInference, CPU+ANE, \
                         preprocessor on CPU) from {}, run on each whole segment; EOU debounce {} ms; via \
                         FluidAudio 0.18.7 in the reflex-voice-coreml helper process",
                        eou_dir.display(),
                        tdt_dir.display(),
                        eou_debounce_ms
                    ),
                )
            }
            HelperMode::Unified { dir } => {
                require_dir(dir, "Parakeet Unified model")?;
                cmd.arg("--mode")
                    .arg("unified")
                    .arg("--unified-dir")
                    .arg(dir);
                (
                    "unified".to_string(),
                    format!(
                        "parakeet-unified-en-0.6b Core ML (FluidInference), streaming encoder [70,2,2] int8 \
                         (320 ms latency tier), CPU+ANE encoder, CPU decoder/joint; partials and final from \
                         one streaming session; via FluidAudio 0.18.7 in the reflex-voice-coreml helper; from {}",
                        dir.display()
                    ),
                )
            }
        };
        let started = Instant::now();
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", helper.display()))?;
        let stdin = child.stdin.take().ok_or("no helper stdin")?;
        let stdout = child.stdout.take().ok_or("no helper stdout")?;
        let stderr = child.stderr.take().ok_or("no helper stderr")?;

        // Keep the last lines of helper logging for error messages.
        let log_tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let tail = Arc::clone(&log_tail);
        std::thread::spawn(move || {
            let mut r = BufReader::new(stderr);
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                if let Ok(mut t) = tail.lock() {
                    t.push_back(line.trim_end().to_string());
                    if t.len() > 40 {
                        t.pop_front();
                    }
                }
                line.clear();
            }
        });

        let (tx, rx) = std::sync::mpsc::channel::<(Instant, Ev)>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || read_events(stdout, tx, ready_tx));
        let ready = ready_rx
            .recv_timeout(Duration::from_secs(600))
            .unwrap_or_else(|_| Err("helper exited or timed out before it was ready".into()));
        if let Err(e) = ready {
            let _ = child.kill();
            let tail = log_tail
                .lock()
                .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"));
            return Err(format!(
                "{e}\nhelper log tail:\n{}",
                tail.unwrap_or_default()
            ));
        }
        Ok(HelperOption {
            name,
            detail,
            child,
            stdin,
            rx: Some(rx),
            load_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn send(&mut self, tag: u8, payload: &[u8]) -> Result<(), String> {
        self.stdin
            .write_all(&frame(tag, payload))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("helper pipe closed: {e}"))
    }
}

fn read_events(stdout: impl Read, tx: Sender<(Instant, Ev)>, ready: Sender<Result<(), String>>) {
    let mut r = BufReader::new(stdout);
    let mut line = String::new();
    let mut is_ready = false;
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let now = Instant::now();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_ready {
            if trimmed.contains("\"ready\"") {
                is_ready = true;
                let _ = ready.send(Ok(()));
            } else {
                let msg = match parse_line(trimmed) {
                    Ev::Error(e) => e,
                    other => format!("unexpected event before ready: {other:?}"),
                };
                let _ = ready.send(Err(msg));
                return;
            }
            continue;
        }
        if tx.send((now, parse_line(trimmed))).is_err() {
            break;
        }
    }
    if !is_ready {
        let _ = ready.send(Err("helper exited before it was ready".into()));
    } else {
        let _ = tx.send((Instant::now(), Ev::Error("helper exited".into())));
    }
}

impl SpeechOption for HelperOption {
    fn name(&self) -> &str {
        &self.name
    }
    fn detail(&self) -> String {
        self.detail.clone()
    }
    fn load_ms(&self) -> f64 {
        self.load_ms
    }
    fn events(&mut self) -> Receiver<(Instant, Ev)> {
        self.rx.take().expect("events() is called once")
    }
    fn begin(&mut self) -> Result<(), String> {
        self.send(b'B', &[])
    }
    fn push_audio(&mut self, samples: &[f32]) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(samples.len() * 4);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.send(b'A', &bytes)
    }
    fn end(&mut self) -> Result<(), String> {
        self.send(b'E', &[])
    }
    fn request_usage(&mut self) -> bool {
        self.send(b'U', &[]).is_ok()
    }
    fn usage_scope(&self) -> &'static str {
        "reflex-voice-coreml helper process (all model work runs there)"
    }
}

impl Drop for HelperOption {
    fn drop(&mut self) {
        let _ = self.send(b'Q', &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_tag_len_payload() {
        assert_eq!(frame(b'B', &[]), vec![b'B', 0, 0, 0, 0]);
        assert_eq!(frame(b'A', &[1, 2, 3]), vec![b'A', 3, 0, 0, 0, 1, 2, 3]);
    }

    #[test]
    fn parses_helper_lines() {
        assert_eq!(
            parse_line(r#"{"ev":"partial","text":"open sl"}"#),
            Ev::Transcript(TranscriptUpdate::Partial("open sl".into()))
        );
        assert_eq!(
            parse_line(r#"{"ev":"eou"}"#),
            Ev::Transcript(TranscriptUpdate::EndOfUtterance)
        );
        assert_eq!(
            parse_line(r#"{"ev":"final","text":"open slack"}"#),
            Ev::Transcript(TranscriptUpdate::Final("open slack".into()))
        );
        assert_eq!(parse_line(r#"{"ev":"done"}"#), Ev::Done);
        assert!(matches!(
            parse_line(r#"{"ev":"trace","audio_ms":160.0}"#),
            Ev::Trace(v) if v["audio_ms"] == 160.0
        ));
        assert_eq!(
            parse_line(
                r#"{"ev":"usage","user_s":1.5,"sys_s":0.25,"max_rss_bytes":100,"peak_phys_footprint_bytes":200}"#
            ),
            Ev::Usage(Usage {
                user_s: 1.5,
                sys_s: 0.25,
                max_rss_bytes: 100,
                peak_phys_footprint_bytes: Some(200)
            })
        );
        assert!(matches!(parse_line("garbage"), Ev::Error(_)));
        assert!(matches!(parse_line(r#"{"ev":"what"}"#), Ev::Error(_)));
        assert_eq!(
            parse_line(r#"{"ev":"error","message":"boom"}"#),
            Ev::Error("boom".into())
        );
    }
}
