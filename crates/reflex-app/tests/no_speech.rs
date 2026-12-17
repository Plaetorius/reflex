//! `reflex serve --no-speech` on the fixture target, in a temporary home:
//! the hello says speech is off, the destinations follow it, and a
//! `get_settings` sent right after the hello is answered. No real app, no
//! microphone, no network.

use reflex_app::protocol::{Out, SpeechState};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn no_speech_serve_answers_settings_right_after_the_hello() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_reflex"))
        .args(["--dry", "--target", "fixture", "--no-speech", "serve"])
        .env("REFLEX_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start reflex serve");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(o) = serde_json::from_str::<Out>(&line) {
                if tx.send(o).is_err() {
                    break;
                }
            }
        }
    });
    writeln!(stdin, r#"{{"type":"hello","protocol":1}}"#).unwrap();
    writeln!(stdin, r#"{{"type":"get_settings"}}"#).unwrap();
    let mut seen = Vec::new();
    let mut settings = None;
    while settings.is_none() {
        let o = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("no settings; seen {seen:?}"));
        if let Out::Settings { settings: s } = &o {
            settings = Some(s.clone());
        }
        seen.push(o);
    }
    writeln!(stdin, r#"{{"type":"quit"}}"#).unwrap();
    let _ = child.wait();

    let hello = seen
        .iter()
        .find_map(|o| match o {
            Out::Hello { speech, .. } => Some(speech.clone()),
            _ => None,
        })
        .expect("a hello");
    let speech = hello.expect("speech status");
    assert_eq!(speech.state, SpeechState::Off);
    assert!(speech.line.contains("--no-speech"), "{}", speech.line);
    assert!(
        seen.iter().any(|o| matches!(o, Out::Destinations { .. })),
        "destinations after the hello: {seen:?}"
    );
    let s = settings.unwrap();
    // Off by default.
    assert_eq!(s.hands_free, Some(false));
    assert_eq!(s.mic_muted, Some(false));
    assert_eq!(s.plan_memory, Some(false));
    assert_eq!(s.fallback_provider.as_deref(), Some("none"));
    // No microphone was ever opened: nothing said it listens.
    assert!(!seen
        .iter()
        .any(|o| matches!(o, Out::Listening { on: true })));
}
