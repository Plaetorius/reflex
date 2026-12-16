//! Voice to action, end to end, with no microphone and no real input:
//! `reflex --dry serve` with `REFLEX_VOICE_TEST_DIR` pointing at WAV files
//! made at test time by `say` (synthetic voice, never committed). For each
//! file the test holds the talk key over the JSON-lines protocol for the
//! file's length, releases it, and checks the transcript, the routine, the
//! outcome and the time from key up to the decision. Then it answers a
//! confirm prompt by voice ("yes" confirms, "no" declines, "yes please
//! delete everything" answers nothing) when the engine opens one.
//!
//! Skipped, with a line saying why, when this is not macOS, when the speech
//! models are not in `~/Library/Caches/Reflex/models` (or
//! `REFLEX_MODELS_DIR`), when the speech helper is not built, or when `say`
//! is missing. The engine runs in dry run in a temporary support folder
//! (`REFLEX_HOME`): nothing is delivered to any app and the user's config,
//! routes and logs are not used. The run stops before the first key press
//! unless the engine says it is in dry run and that the test audio source
//! (not the microphone) is active.

#![cfg(target_os = "macos")]

use reflex_app::protocol::{Mode, Out, SpeechState, State};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What one phrase must give.
struct Case {
    said: &'static str,
    /// Words the transcript must hold (lower case).
    heard: &'static [&'static str],
    /// The routine id must contain one of these, or `None`: no routine may
    /// run.
    routine: Option<&'static [&'static str]>,
}

const CASES: &[Case] = &[
    Case {
        said: "open calendar",
        heard: &["open", "calendar"],
        routine: Some(&["calendar", "ical"]),
    },
    Case {
        said: "close brave",
        heard: &["close", "brave"],
        routine: Some(&["brave"]),
    },
    Case {
        said: "okay, close calendar",
        heard: &["close", "calendar"],
        routine: Some(&["calendar", "ical"]),
    },
    Case {
        // Names its app: a routine of an app that is not in front is only in
        // scope when the request names that app (plan v2, 7.4).
        said: "calendar week view",
        // The synthetic voice is often heard as "weak view"; the matcher
        // still finds the routine.
        heard: &["view"],
        routine: Some(&["week"]),
    },
    Case {
        said: "open obsidian",
        heard: &["open", "obsidian"],
        routine: Some(&["obsidian"]),
    },
    Case {
        said: "it's not close brave",
        heard: &["not", "close", "brave"],
        routine: None,
    },
];

/// A phrase whose routine asks first: a routine written for this test in
/// the temporary routes folder, with a step that declares `send` (a quit
/// no longer asks: the app itself asks about unsaved work).
const PROMPT_PHRASE: &str = "send the draft";

/// The routine behind [`PROMPT_PHRASE`]. Never delivered: the engine runs
/// in dry run.
const PROMPT_ROUTINE: &str = r#"id: e2e.send_draft
triggers:
  - "send the draft"
reversible: false
routes:
  - via: ui
    steps:
      - { press: cmd+return, risk: send }
source: learned
status: active
"#;

/// Spoken answers to a confirm prompt: [`PROMPT_PHRASE`] opens one, then the
/// answer is said with the talk key. `Some(yes)`: the prompt closes with
/// that answer. `None`: no answer, the prompt stays open and the line says
/// "say yes or no". A dry run asks no gate prompt (it shows it as a step),
/// so in dry run this part reports itself skipped.
const ANSWERS: &[(&str, Option<bool>)] = &[
    ("yes", Some(true)),
    ("no", Some(false)),
    ("yes please delete everything", None),
];

/// The longest a decision may take after key up.
const DECISION_BUDGET: Duration = Duration::from_secs(5);

fn skip(why: &str) {
    eprintln!("voice_e2e skipped: {why}");
}

fn models_dir() -> Option<PathBuf> {
    std::env::var_os("REFLEX_MODELS_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches/Reflex/models"))
        })
}

fn models_present(dir: &Path) -> bool {
    dir.join("parakeet-eou-120m-coreml/160ms").is_dir()
        && dir.join("parakeet-tdt-0.6b-v2-coreml").is_dir()
}

/// The length of a PCM WAV file, from its header.
fn wav_length(path: &Path) -> Duration {
    let b = std::fs::read(path).unwrap();
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut i = 12;
    let mut byte_rate = 0u32;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let size = u32_at(i + 4) as usize;
        if id == b"fmt " {
            byte_rate = u32_at(i + 16);
        }
        if id == b"data" && byte_rate > 0 {
            return Duration::from_secs_f64(size as f64 / byte_rate as f64);
        }
        i += 8 + size + (size & 1);
    }
    panic!("{} is not a PCM WAV file", path.display());
}

struct Engine {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<(Instant, Out)>,
    stderr: Arc<Mutex<Vec<String>>>,
}

impl Engine {
    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Holds the talk key for `len` and a little more (the next test file
    /// plays), then releases it. Returns the time of key up.
    fn press(&mut self, len: Duration) -> Instant {
        self.send(r#"{"type":"talk_down"}"#);
        std::thread::sleep(len + Duration::from_millis(400));
        self.send(r#"{"type":"talk_up"}"#);
        Instant::now()
    }

    fn next(&self, until: Instant) -> Option<(Instant, Out)> {
        self.out
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .ok()
    }

    fn stderr_has(&self, text: &str, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        loop {
            if self.stderr.lock().unwrap().iter().any(|l| l.contains(text)) {
                return true;
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, r#"{{"type":"quit"}}"#);
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
    }
}

fn start(home: &Path, wavs: &Path) -> Engine {
    let mut child = Command::new(env!("CARGO_BIN_EXE_reflex"))
        .args(["--dry", "serve"])
        .env("REFLEX_HOME", home)
        .env("REFLEX_VOICE_TEST_DIR", wavs)
        .env_remove("REFLEX_VOICE_TEST_WAV")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start reflex serve");
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, out) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(o) = serde_json::from_str::<Out>(&line) {
                if tx.send((Instant::now(), o)).is_err() {
                    break;
                }
            }
        }
    });
    let lines = Arc::new(Mutex::new(Vec::new()));
    let l = lines.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            l.lock().unwrap().push(line);
        }
    });
    Engine {
        child,
        stdin,
        out,
        stderr: lines,
    }
}

/// The last request record of the log.
fn last_record(home: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(home.join("logs/requests.jsonl")).ok()?;
    text.lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
fn spoken_requests_reach_a_decision_in_dry_run() {
    if Command::new("say").arg("-v").arg("?").output().is_err() {
        return skip("`say` is not available");
    }
    let Some(models) = models_dir().filter(|d| models_present(d)) else {
        return skip(
            "speech models not found in ~/Library/Caches/Reflex/models \
             (crates/reflex-voice/scripts/download-models.sh eou tdt)",
        );
    };
    let phrase_model = reflex_app::cli::phrase_model_present(&models);
    if let Err(e) = reflex_voice::locate::locate_helper() {
        return skip(&format!("speech helper not built: {e}"));
    }

    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("routes")).unwrap();
    std::fs::write(home.path().join("routes/e2e.yaml"), PROMPT_ROUTINE).unwrap();
    let wavs = tempfile::tempdir().unwrap();
    let mut lengths = Vec::new();
    for (i, c) in CASES.iter().enumerate() {
        let file = wavs.path().join(format!("{:02}.wav", i + 1));
        let ok = Command::new("say")
            .arg("-o")
            .arg(&file)
            .arg("--data-format=LEI16@16000")
            .arg(c.said)
            .status()
            .unwrap()
            .success();
        assert!(ok, "say could not write {}", file.display());
        lengths.push(wav_length(&file));
    }

    // Then, in the order they are pressed: the prompt phrase and its answer.
    let mut answer_lengths = Vec::new();
    for (i, said) in ANSWERS
        .iter()
        .flat_map(|(a, _)| [PROMPT_PHRASE, a])
        .enumerate()
    {
        let file = wavs.path().join(format!("{:02}.wav", CASES.len() + i + 1));
        let ok = Command::new("say")
            .arg("-o")
            .arg(&file)
            .arg("--data-format=LEI16@16000")
            .arg(said)
            .status()
            .unwrap()
            .success();
        assert!(ok, "say could not write {}", file.display());
        answer_lengths.push(wav_length(&file));
    }

    let mut engine = start(home.path(), wavs.path());
    // Hello first: it must say dry run, or nothing is pressed.
    let until = Instant::now() + Duration::from_secs(60);
    let mut speech_ready = loop {
        let (_, o) = engine.next(until).expect("no hello from the engine");
        if let Out::Hello { mode, speech, .. } = o {
            assert_eq!(mode, Mode::DryRun, "the engine must run dry");
            break speech.is_some_and(|s| s.state == SpeechState::Ready);
        }
    };
    assert!(
        engine.stderr_has("test audio source active", Duration::from_secs(5)),
        "the test audio source is not active: no key is pressed (stderr: {:?})",
        engine.stderr.lock().unwrap()
    );
    // Models load in the background.
    let until = Instant::now() + Duration::from_secs(180);
    while !speech_ready {
        let (_, o) = engine.next(until).expect("speech never became ready");
        if let Out::Speech { state, line } = o {
            assert_ne!(state, SpeechState::Unavailable, "{line}");
            speech_ready = state == SpeechState::Ready;
        }
    }

    // The recognizer was given the command phrases (a count, never the
    // phrases), and uses them before the first press.
    let mut report = Vec::new();
    if phrase_model {
        assert!(
            engine.stderr_has("phrases ready: ", Duration::from_secs(120)),
            "the phrases were never in use (stderr: {:?})",
            engine.stderr.lock().unwrap()
        );
    } else {
        assert!(engine.stderr_has("phrases off: ", Duration::from_secs(5)));
    }
    for l in engine.stderr.lock().unwrap().iter() {
        if l.starts_with("phrases") {
            report.push(l.clone());
        }
    }

    let mut wrong = Vec::new();
    for (c, len) in CASES.iter().zip(&lengths) {
        let before = last_record(home.path());
        let up = engine.press(*len);
        // The intended outcome may already be shown before key up (it is
        // prepared on partials): the decision is the final status, the
        // first event that only comes after the end of the utterance.
        let mut decided: Option<Duration> = None;
        let mut status: Option<State> = None;
        let until = up + Duration::from_secs(30);
        while status.is_none() {
            let Some((at, o)) = engine.next(until) else {
                panic!("{:?}: no final status", c.said);
            };
            match o {
                // Dry run delivers nothing; a yes only lets it show the
                // rest of what would happen.
                Out::Confirm { id, .. } => {
                    decided.get_or_insert(at.saturating_duration_since(up));
                    engine.send(&format!(r#"{{"type":"confirm","id":{id},"yes":true}}"#));
                }
                Out::Status { state, .. }
                    if matches!(state, State::Done | State::Failed | State::Stopped) =>
                {
                    decided.get_or_insert(at.saturating_duration_since(up));
                    status = Some(state);
                }
                _ => {}
            }
        }
        // The record of this request.
        let until = Instant::now() + Duration::from_secs(5);
        let record = loop {
            if let Some(r) = last_record(home.path()).filter(|r| Some(r) != before.as_ref()) {
                break r;
            }
            assert!(Instant::now() < until, "{:?}: no request record", c.said);
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = record["request"].as_str().unwrap_or("").to_owned();
        let routine = record["routine"].as_str().map(str::to_owned);
        let outcome = record["outcome"].as_str().map(str::to_owned);
        let decided = decided.unwrap();
        report.push(format!(
            "{:<24} heard {:<28} routine {:<40} outcome {:<14} key-up to decision {} ms",
            format!("{:?}", c.said),
            format!("{text:?}"),
            routine.clone().unwrap_or_else(|| "-".into()),
            outcome.clone().unwrap_or_else(|| "-".into()),
            decided.as_millis()
        ));
        let heard = words(&text);
        let mut fail = |why: String| wrong.push(format!("{:?}: {why}", c.said));
        if !c.heard.iter().all(|w| heard.iter().any(|h| h == w)) {
            fail(format!("heard {text:?}"));
        }
        match c.routine {
            Some(parts) => {
                let r = routine.as_deref().unwrap_or("");
                if !parts.iter().any(|p| r.contains(p)) {
                    fail(format!("routine {routine:?}"));
                }
                if outcome.as_deref() != Some("dry_run") {
                    fail(format!("outcome {outcome:?}"));
                }
            }
            None => {
                if outcome.as_deref() == Some("dry_run") {
                    fail(format!("ran {routine:?}"));
                }
            }
        }
        if decided > DECISION_BUDGET {
            fail(format!(
                "{} ms from key up to decision",
                decided.as_millis()
            ));
        }
    }

    // Answering a prompt by voice.
    for ((said, expect), lens) in ANSWERS.iter().zip(answer_lengths.chunks(2)) {
        let mut fail = |why: String| wrong.push(format!("answer {said:?}: {why}"));
        let before = last_record(home.path());
        engine.press(lens[0]);
        let until = Instant::now() + Duration::from_secs(30);
        let mut step = None;
        let id = loop {
            let next = engine.next(until);
            if let Some((_, Out::Step { text })) = &next {
                step = Some(text.clone());
            }
            match next {
                Some((_, Out::Confirm { id, .. })) => break Some(id),
                Some((
                    _,
                    Out::Status {
                        state: State::Done | State::Failed | State::Stopped,
                        ..
                    },
                ))
                | None => break None,
                Some(_) => {}
            }
        };
        let Some(id) = id else {
            // A dry run shows a gate's prompt as a step ("would quit …
            // (asks to confirm: …)") and asks nothing: there is no prompt
            // to answer. The answers are then not pressed (each file plays
            // at the next press, in order).
            if step
                .as_deref()
                .is_some_and(|s| s.contains("asks to confirm"))
            {
                report.push(format!(
                    "answer {said:?}: skipped, a dry run asks no prompt ({})",
                    step.unwrap_or_default()
                ));
                break;
            }
            fail(format!(
                "{PROMPT_PHRASE:?} gave neither a prompt nor a step: {step:?}"
            ));
            break;
        };
        // As the shell does: the prompt is fully shown, and a yes waits
        // out the guard time.
        engine.send(&format!(
            r#"{{"type":"confirm_shown","id":{id},"fully":true}}"#
        ));
        std::thread::sleep(reflex_app::protocol::CONFIRM_GUARD + Duration::from_millis(150));
        let up = engine.press(lens[1]);
        let until = up + Duration::from_secs(30);
        let mut answered: Option<(bool, Duration)> = None;
        let mut told = false;
        let mut status = None;
        while status.is_none() {
            let Some((at, o)) = engine.next(until) else {
                fail("no final status".into());
                break;
            };
            match o {
                Out::ConfirmClosed {
                    id: closed,
                    confirmed,
                    ..
                } if closed == id => {
                    answered.get_or_insert((confirmed, at.saturating_duration_since(up)));
                }
                Out::Notice { text } if text == "say yes or no" => {
                    told = true;
                    // Not an answer: the prompt is still open; Esc closes it.
                    engine.send(&format!(r#"{{"type":"confirm","id":{id},"yes":false}}"#));
                }
                Out::Status { state, .. }
                    if matches!(state, State::Done | State::Failed | State::Stopped) =>
                {
                    status = Some(state);
                }
                _ => {}
            }
        }
        let outcome = last_record(home.path())
            .filter(|r| Some(r) != before.as_ref())
            .and_then(|r| r["outcome"].as_str().map(str::to_owned));
        report.push(format!(
            "answer {:<30} closed {:<20} outcome {:<14} key-up to answer {}",
            format!("{said:?}"),
            format!("{:?}", answered.map(|a| a.0)),
            outcome.clone().unwrap_or_else(|| "-".into()),
            answered.map_or("-".into(), |a| format!("{} ms", a.1.as_millis())),
        ));
        match expect {
            Some(yes) => {
                if answered.map(|a| a.0) != Some(*yes) {
                    fail(format!("closed {answered:?}"));
                }
                if answered.is_some_and(|a| a.1 > DECISION_BUDGET) {
                    fail(format!("answered after {:?}", answered.map(|a| a.1)));
                }
                if *yes != (outcome.as_deref() == Some("dry_run")) {
                    fail(format!("outcome {outcome:?}"));
                }
            }
            None => {
                if !told {
                    fail("no \"say yes or no\"".into());
                }
                if answered.map(|a| a.0) != Some(false) {
                    fail(format!("closed {answered:?}"));
                }
                if outcome.as_deref() == Some("dry_run") {
                    fail(format!("ran: outcome {outcome:?}"));
                }
            }
        }
    }
    eprintln!("voice_e2e:\n{}", report.join("\n"));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
