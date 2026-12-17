//! `reflex serve` with a fake shell on the other end of two pipes, against
//! the headless fixture world. Each test speaks the protocol both ways.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::protocol::{
    encode, CommandKeyInfo, In, Mode, Out, OverlayInfo, Permissions, SpeechInfo, SpeechState,
    State, TalkKeyInfo, PROTOCOL_VERSION,
};
use reflex_app::serve::{serve, ServeInfo};
use reflex_app::setup::fixture_parts;
use reflex_types::ExecMode;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// One end of an in-memory pipe: bytes written here are read from the
/// matching [`PipeIn`]. Dropping it is end of input.
struct PipeOut(mpsc::Sender<Vec<u8>>);

impl Write for PipeOut {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(b.to_vec())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct PipeIn {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
}

impl std::io::Read for PipeIn {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(b) => self.buf = b,
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
}

fn pipe() -> (PipeIn, PipeOut) {
    let (tx, rx) = mpsc::channel();
    (
        PipeIn {
            rx,
            buf: Vec::new(),
        },
        PipeOut(tx),
    )
}

struct Peer {
    to_engine: PipeOut,
    from_engine: Receiver<Out>,
    engine: JoinHandle<Result<(), String>>,
    world: Arc<FixtureWorld>,
}

fn info() -> ServeInfo {
    ServeInfo {
        context_phrases: None,
        phrases_active: false,
        talk_key: TalkKeyInfo {
            name: "right_option".into(),
            keycode: 61,
        },
        command_key: Some(CommandKeyInfo {
            name: "option+space".into(),
            keycode: 49,
            modifiers: vec!["option".into()],
        }),
        overlay: OverlayInfo {
            position: "top".into(),
            linger_ms: 2500,
        },
        confirm_countdown: Duration::from_millis(300),
        notes: vec![],
        routes_dir: None,
        log_file: None,
        spend: Some(Box::new(|| "spent today $0.00".into())),
        speech_ready: None,
        speech: None,
        permissions: None,
        settings: None,
        automation: None,
        hands_free: None,
        speech_health: None,
        socket: None,
    }
}

fn start(mode: ExecMode) -> Peer {
    start_with(mode, info())
}

fn start_with(mode: ExecMode, info: ServeInfo) -> Peer {
    start_parts(mode, info, |_| {})
}

fn start_parts(
    mode: ExecMode,
    info: ServeInfo,
    tweak: impl FnOnce(&mut reflex_app::Parts) + Send + 'static,
) -> Peer {
    let (engine_in, to_engine) = pipe();
    let (from_engine_raw, engine_out) = pipe();
    let world = Arc::new(FixtureWorld::new());
    let w = world.clone();
    let engine = std::thread::spawn(move || {
        serve(
            BufReader::new(engine_in),
            engine_out,
            info,
            move |confirmer| {
                let mut parts = fixture_parts(w, mode, confirmer, Arc::new(MemoryRecorder::new()))?;
                tweak(&mut parts);
                Ok(parts)
            },
        )
    });
    let (tx, from_engine) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(from_engine_raw).lines() {
            let line = line.unwrap();
            let m: Out = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
            if tx.send(m).is_err() {
                return;
            }
        }
    });
    Peer {
        to_engine,
        from_engine,
        engine,
        world,
    }
}

impl Peer {
    fn send(&mut self, m: &In) {
        writeln!(self.to_engine, "{}", serde_json::to_string(m).unwrap()).unwrap();
    }
    fn raw(&mut self, line: &str) {
        writeln!(self.to_engine, "{line}").unwrap();
    }
    /// Messages up to and including the first that matches.
    fn until(&self, what: &str, pred: impl Fn(&Out) -> bool) -> Vec<Out> {
        let mut seen = Vec::new();
        loop {
            match self.from_engine.recv_timeout(Duration::from_secs(20)) {
                Ok(m) => {
                    let hit = pred(&m);
                    seen.push(m);
                    if hit {
                        return seen;
                    }
                }
                Err(_) => panic!("no {what}; saw {seen:?}"),
            }
        }
    }
    fn finished(&self) -> Vec<Out> {
        self.until("final status", |m| {
            matches!(
                m,
                Out::Status {
                    state: State::Done | State::Failed | State::Stopped,
                    ..
                }
            )
        })
    }
    fn quit(mut self) {
        self.send(&In::Quit);
        self.until("bye", |m| *m == Out::Bye);
        assert_eq!(self.engine.join().unwrap(), Ok(()));
    }
}

#[test]
fn hello_comes_first_then_a_typed_request_runs_and_quit_says_bye() {
    let mut p = start(ExecMode::DryRun);
    let hello = p.until("hello", |_| true);
    match &hello[0] {
        Out::Hello {
            protocol,
            mode,
            talk_key,
            spend,
            command_key,
            ..
        } => {
            let line = serde_json::to_string(&hello[0]).unwrap();
            assert!(
                line.contains(
                    r#""command_key":{"name":"option+space","keycode":49,"modifiers":["option"]}"#
                ),
                "{line}"
            );
            assert!(command_key.is_some());
            assert_eq!(*protocol, PROTOCOL_VERSION);
            assert_eq!(*mode, Mode::DryRun, "dry run is the default");
            assert_eq!(talk_key.keycode, 61);
            assert!(spend.is_some());
        }
        other => panic!("first message was {other:?}"),
    }
    p.send(&In::Hello {
        protocol: PROTOCOL_VERSION,
    });
    p.send(&In::Typed {
        text: "open the fixture conversation with maria garcia".into(),
    });
    let seen = p.finished();
    let intended = seen.iter().position(|m| matches!(m, Out::Intended { .. }));
    let done = seen.iter().position(|m| {
        matches!(
            m,
            Out::Status {
                state: State::Done,
                dry_run: true,
                ..
            }
        )
    });
    assert!(
        intended.is_some() && intended < done,
        "intended outcome first: {seen:?}"
    );
    assert!(p.world.action_log().is_empty(), "dry run delivered nothing");
    p.quit();
}

#[test]
fn a_confirmed_prompt_runs_and_the_prompt_is_closed() {
    let mut p = start(ExecMode::Drive);
    p.until("hello", |_| true);
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    let Some(Out::Confirm {
        id, description, ..
    }) = seen.last().cloned()
    else {
        unreachable!()
    };
    assert!(!description.is_empty());
    p.send(&In::Confirm { id, yes: true });
    let seen = p.finished();
    // The wire order is guaranteed: the prompt closes before any step of
    // what it allowed, and before the final status.
    let closed = seen.iter().position(|m| {
        *m == Out::ConfirmClosed {
            id,
            confirmed: true,
            reason: "answered".into(),
        }
    });
    let first_step = seen.iter().position(|m| matches!(m, Out::Step { .. }));
    assert!(closed.is_some(), "{seen:?}");
    assert!(first_step.is_none() || closed < first_step, "{seen:?}");
    assert_eq!(p.world.sent_messages().len(), 1);
    p.quit();
}

#[test]
fn an_unanswered_prompt_closes_as_a_no_and_a_late_yes_is_refused() {
    let mut p = start(ExecMode::Drive);
    p.until("hello", |_| true);
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    let Some(Out::Confirm {
        id, countdown_ms, ..
    }) = seen.last().cloned()
    else {
        unreachable!()
    };
    let seen = p.until("timeout", |m| matches!(m, Out::ConfirmClosed { .. }));
    assert_eq!(
        seen.last(),
        Some(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "timed_out".into()
        }),
        "after {countdown_ms} ms"
    );
    p.send(&In::Confirm { id, yes: true });
    let seen = p.until("refusal of the late yes", |m| {
        matches!(m, Out::Error { .. })
    });
    assert!(!seen.iter().any(|m| matches!(
        m,
        Out::ConfirmClosed {
            confirmed: true,
            ..
        }
    )));
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn cancel_declines_the_open_prompt() {
    let mut p = start(ExecMode::Drive);
    p.until("hello", |_| true);
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    let Some(Out::Confirm { id, .. }) = seen.last().cloned() else {
        unreachable!()
    };
    p.send(&In::Cancel);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "cancelled".into()
        }),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn bad_lines_are_answered_with_an_error_and_mode_and_spend_work() {
    let mut p = start(ExecMode::DryRun);
    p.until("hello", |_| true);
    p.raw("not json");
    p.until("error", |m| matches!(m, Out::Error { .. }));
    p.send(&In::Hello {
        protocol: PROTOCOL_VERSION + 1,
    });
    p.until(
        "version error",
        |m| matches!(m, Out::Error { message } if message.contains("protocol")),
    );
    p.send(&In::SetMode { mode: Mode::Real });
    p.until("mode", |m| *m == Out::Mode { mode: Mode::Real });
    p.send(&In::Spend);
    p.until("spend", |m| matches!(m, Out::Spend { .. }));
    p.quit();
}

#[test]
fn closing_stdin_stops_the_engine() {
    let p = start(ExecMode::DryRun);
    p.until("hello", |_| true);
    let Peer {
        to_engine,
        from_engine,
        engine,
        ..
    } = p;
    drop(to_engine);
    let mut last = None;
    while let Ok(m) = from_engine.recv_timeout(Duration::from_secs(20)) {
        last = Some(m);
    }
    assert_eq!(last, Some(Out::Bye));
    assert_eq!(engine.join().unwrap(), Ok(()));
    let _ = encode(&Out::Bye);
}

#[test]
fn serve_works_with_no_speech_helper_models_or_microphone() {
    // What the engine sends when the helper is absent: a status, and a
    // readiness wait that fails.
    let mut i = info();
    i.speech = Some(SpeechInfo {
        state: SpeechState::Unavailable,
        line: "Speech: off".into(),
    });
    i.speech_ready = Some(Box::new(|| Err("the speech helper was not found".into())));
    let mut p = start_with(ExecMode::Drive, i);
    match &p.until("hello", |_| true)[0] {
        Out::Hello { speech, .. } => {
            assert_eq!(
                speech.as_ref().map(|s| s.state),
                Some(SpeechState::Unavailable)
            )
        }
        other => panic!("first message was {other:?}"),
    }
    p.until("speech status", |m| {
        matches!(
            m,
            Out::Speech {
                state: SpeechState::Unavailable,
                ..
            }
        )
    });
    // The talk key with no speech: a notice, not an error.
    p.send(&In::TalkDown);
    p.send(&In::TalkUp);
    p.send(&In::Typed {
        text: "open the fixture conversation with maria garcia".into(),
    });
    let seen = p.finished();
    assert!(
        !seen.iter().any(|m| matches!(m, Out::Error { .. })),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Done,
                ..
            }
        )),
        "typed requests work: {seen:?}"
    );
    assert!(!p.world.action_log().is_empty(), "delivered");
    p.quit();
}

/// Permissions the test sets, counting reads.
#[derive(Default)]
struct FakePermissions {
    now: std::sync::Mutex<(bool, bool)>,
    reads: std::sync::atomic::AtomicUsize,
}

impl reflex_app::doctor::PermissionSource for FakePermissions {
    fn read(&self) -> Permissions {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (accessibility, input_monitoring) = *self.now.lock().unwrap();
        Permissions {
            accessibility,
            input_monitoring,
        }
    }
}

#[test]
fn the_hello_carries_the_engine_permissions_and_check_permissions_reads_them_again() {
    let fake = Arc::new(FakePermissions::default());
    *fake.now.lock().unwrap() = (true, false);
    let mut i = info();
    i.permissions = Some(fake.clone());
    let mut p = start_with(ExecMode::Drive, i);
    match &p.until("hello", |_| true)[0] {
        Out::Hello { permissions, .. } => assert_eq!(
            *permissions,
            Some(Permissions {
                accessibility: true,
                input_monitoring: false
            })
        ),
        other => panic!("first message was {other:?}"),
    }
    // Changed in System Settings: the next check sees it (never cached),
    // even while a request is in progress.
    *fake.now.lock().unwrap() = (false, true);
    p.world.set_response_delay(Duration::from_millis(1500));
    p.send(&In::Typed {
        text: "open the fixture conversation with maria garcia".into(),
    });
    p.until("working", |m| {
        matches!(
            m,
            Out::Status {
                state: State::Working,
                ..
            }
        )
    });
    p.send(&In::CheckPermissions);
    let seen = p.until("permissions", |m| matches!(m, Out::Permissions { .. }));
    assert!(
        !seen.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Done | State::Failed,
                ..
            }
        )),
        "answered mid-request: {seen:?}"
    );
    assert_eq!(
        seen.last(),
        Some(&Out::Permissions {
            permissions: Permissions {
                accessibility: false,
                input_monitoring: true
            }
        })
    );
    assert_eq!(fake.reads.load(std::sync::atomic::Ordering::SeqCst), 2);
    p.finished();
    p.quit();
}

// ----- On-demand app lookup, as the shell sees it -----

/// A lookup that answers after `delay`.
struct SlowFinder {
    answer: reflex_store::AppLookup,
    delay: Duration,
}

impl reflex_app::lookup::AppFinder for SlowFinder {
    fn find(&self, _query: &str) -> reflex_store::AppLookup {
        std::thread::sleep(self.delay);
        self.answer.clone()
    }
}

/// An app bundle in a temporary folder the loader trusts.
fn found_app(dir: &std::path::Path) -> reflex_store::InstalledApp {
    let path = dir.join("Zorblax Beta.app");
    std::fs::create_dir_all(path.join("Contents")).unwrap();
    std::fs::write(
        path.join("Contents").join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.example.zorblax</string>
<key>CFBundleName</key><string>Zorblax Beta</string>
</dict></plist>"#,
    )
    .unwrap();
    reflex_store::InstalledApp {
        name: "Zorblax Beta".into(),
        bundle_id: "com.example.zorblax".into(),
        path,
    }
}

fn start_finding(answer: reflex_store::AppLookup, delay: Duration, dir: &std::path::Path) -> Peer {
    let places = reflex_store::AppPlaces {
        trusted: vec![dir.to_owned()],
        never: Vec::new(),
    };
    let mut p = start_parts(ExecMode::DryRun, info(), move |parts| {
        parts.app_finder = Some(Arc::new(SlowFinder { answer, delay }));
        parts.loader = Arc::new(
            reflex_app::setup::FixtureLoader::new()
                .unwrap()
                .with_app_places(places),
        );
    });
    p.until("hello", |m| matches!(m, Out::Hello { .. }));
    p.send(&In::Hello {
        protocol: PROTOCOL_VERSION,
    });
    p
}

fn notice(seen: &[Out], text: &str) -> Option<usize> {
    seen.iter()
        .position(|m| matches!(m, Out::Notice { text: t } if t == text))
}

#[test]
fn a_slow_lookup_says_so_and_every_request_ends_with_a_final_status() {
    let dir = tempfile::tempdir().unwrap();
    let app = found_app(dir.path());
    let mut p = start_finding(
        reflex_store::AppLookup::One(app),
        Duration::from_millis(2000),
        dir.path(),
    );
    // Found: "Looking for" while the lookup still runs (judged by order,
    // not by the clock), then the app opens.
    p.send(&In::Typed {
        text: "open zorb".into(),
    });
    let looking = p.until(
        "looking notice",
        |m| matches!(m, Out::Notice { text } if text == "Looking for zorb…"),
    );
    assert!(
        notice(&looking, "Found Zorblax Beta").is_none()
            && !looking.iter().any(|m| matches!(
                m,
                Out::Status {
                    state: State::Done | State::Failed | State::Stopped,
                    ..
                }
            )),
        "the notice comes before the answer: {looking:?}"
    );
    let seen = p.finished();
    assert!(notice(&seen, "Found Zorblax Beta").is_some(), "{seen:?}");
    assert!(
        matches!(
            seen.last(),
            Some(Out::Status {
                state: State::Done,
                dry_run: true,
                ..
            })
        ),
        "{seen:?}"
    );
    // The same request again: no lookup, so no "Looking for".
    p.send(&In::Typed {
        text: "open zorb".into(),
    });
    let seen = p.finished();
    assert!(notice(&seen, "Looking for zorb…").is_none(), "{seen:?}");
    assert!(matches!(
        seen.last(),
        Some(Out::Status {
            state: State::Done,
            ..
        })
    ));
    // No match without a lookup: a final status too.
    p.send(&In::Typed {
        text: "rearrange the zebra sock drawer".into(),
    });
    let seen = p.finished();
    assert!(
        matches!(
            seen.last(),
            Some(Out::Status {
                state: State::Failed,
                ..
            })
        ),
        "{seen:?}"
    );
    p.quit();
}

#[test]
fn a_lookup_that_finds_nothing_ends_with_a_final_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = start_finding(
        reflex_store::AppLookup::None,
        Duration::from_millis(300),
        dir.path(),
    );
    p.send(&In::Typed {
        text: "open zorblax".into(),
    });
    let seen = p.finished();
    assert!(notice(&seen, "Looking for zorblax…").is_some(), "{seen:?}");
    assert!(
        matches!(
            seen.last(),
            Some(Out::Status {
                state: State::Failed,
                ..
            })
        ),
        "{seen:?}"
    );
    // And the engine takes the next request.
    p.send(&In::Typed {
        text: "open the fixture conversation with maria garcia".into(),
    });
    let seen = p.finished();
    assert!(matches!(
        seen.last(),
        Some(Out::Status {
            state: State::Done,
            ..
        })
    ));
    p.quit();
}

/// A microphone that hears one phrase per press: the next of its list,
/// given as the final transcript at key up. A phrase is one or more finals
/// split by `" || "`; a final written `"heard=>final"` is sent after a
/// `Heard` with the first part. Never opens a real microphone.
struct Say {
    phrases: std::sync::Mutex<Vec<String>>,
    open: std::sync::Mutex<Option<mpsc::Sender<reflex_types::TranscriptEvent>>>,
    starts: std::sync::atomic::AtomicUsize,
}

impl Say {
    fn new(phrases: &[&str]) -> Arc<Say> {
        Arc::new(Say {
            phrases: std::sync::Mutex::new(phrases.iter().rev().map(|p| p.to_string()).collect()),
            open: std::sync::Mutex::new(None),
            starts: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

impl reflex_types::Transcriber for Say {
    fn start(
        &self,
    ) -> Result<mpsc::Receiver<reflex_types::TranscriptEvent>, reflex_types::VoiceError> {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        *self.open.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    fn stop(&self) {
        let Some(tx) = self.open.lock().unwrap().take() else {
            return;
        };
        let text = self.phrases.lock().unwrap().pop().unwrap_or_default();
        let mut updates = vec![reflex_types::TranscriptUpdate::EndOfUtterance];
        for part in text.split(" || ") {
            if let Some((heard, said)) = part.split_once("=>") {
                updates.push(reflex_types::TranscriptUpdate::Heard(heard.trim().into()));
                updates.push(reflex_types::TranscriptUpdate::final_text(said.trim()));
            } else {
                updates.push(reflex_types::TranscriptUpdate::final_text(part));
            }
        }
        for update in updates {
            let _ = tx.send(reflex_types::TranscriptEvent {
                at_unix_ms: 0,
                update,
            });
        }
    }
    fn last_utterance_audio(&self) -> Option<reflex_types::AudioClip> {
        None
    }
}

/// Serve with the [`Say`] microphone and a countdown long enough to speak.
fn start_speaking(mode: ExecMode, say: Arc<Say>) -> Peer {
    let mut i = info();
    i.confirm_countdown = Duration::from_secs(20);
    start_parts(mode, i, move |parts| parts.transcriber = Some(say))
}

/// A prompt opened by a typed request that sends a message.
fn open_prompt(p: &mut Peer) -> u64 {
    p.until("hello", |_| true);
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    match seen.last() {
        Some(Out::Confirm { id, .. }) => *id,
        _ => unreachable!(),
    }
}

/// The shell reports the prompt shown (`fully` or cut) and the guard time
/// passes.
fn shown(p: &mut Peer, id: u64, fully: bool) {
    p.send(&In::ConfirmShown { id, fully });
    std::thread::sleep(reflex_app::protocol::CONFIRM_GUARD + Duration::from_millis(150));
}

fn press(p: &mut Peer) {
    p.send(&In::TalkDown);
    p.send(&In::TalkUp);
}

#[test]
fn only_an_exact_yes_or_no_word_answers_a_prompt() {
    use reflex_app::serve::voice_answer;
    for yes in ["yes", "Yes.", " YES! ", "Confirm.", "do it", "Go ahead."] {
        assert_eq!(voice_answer(yes), Some(true), "{yes}");
    }
    // What a speech model writes for a filler or noise confirms nothing.
    for filler in ["okay", "OK.", "yeah", "Yep.", "uh", "mm"] {
        assert_eq!(voice_answer(filler), None, "{filler}");
    }
    for no in [
        "no", "No.", "nope", "Cancel!", "stop", "Don't.", "don’t", "dont",
    ] {
        assert_eq!(voice_answer(no), Some(false), "{no}");
    }
    for nothing in [
        "",
        "yes please delete everything",
        "yes please",
        "no way",
        "do",
        "okay close calendar",
        "yes no",
        "close brave",
    ] {
        assert_eq!(voice_answer(nothing), None, "{nothing}");
    }
}

#[test]
fn a_spoken_yes_answers_the_open_prompt() {
    let say = Say::new(&["Yes."]);
    let mut p = start_speaking(ExecMode::Drive, say.clone());
    let id = open_prompt(&mut p);
    shown(&mut p, id, true);
    press(&mut p);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: true,
            reason: "answered".into()
        }),
        "{seen:?}"
    );
    assert_eq!(p.world.sent_messages().len(), 1);
    assert_eq!(say.starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    p.quit();
}

#[test]
fn a_spoken_no_declines_the_open_prompt() {
    let mut p = start_speaking(ExecMode::Drive, Say::new(&["no"]));
    let id = open_prompt(&mut p);
    press(&mut p);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "answered".into()
        }),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn anything_else_said_answers_nothing_runs_nothing_and_keeps_the_prompt() {
    let say = Say::new(&[
        "yes please delete everything",
        "send hello to maria garcia in fixture",
    ]);
    let mut p = start_speaking(ExecMode::Drive, say.clone());
    let id = open_prompt(&mut p);
    press(&mut p);
    let seen = p.until(
        "say yes or no",
        |m| matches!(m, Out::Notice { text } if text == "say yes or no"),
    );
    assert!(
        !seen.iter().any(|m| matches!(m, Out::ConfirmClosed { .. })),
        "{seen:?}"
    );
    // A request said while the prompt is open is not run either.
    press(&mut p);
    p.until(
        "say yes or no",
        |m| matches!(m, Out::Notice { text } if text == "say yes or no"),
    );
    // The prompt is still open, and the keys still answer it.
    p.send(&In::Confirm { id, yes: false });
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "answered".into()
        }),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    assert_eq!(say.starts.load(std::sync::atomic::Ordering::SeqCst), 2);
    // No request was queued behind the prompt.
    p.send(&In::Spend);
    let seen = p.until("spend", |m| matches!(m, Out::Spend { .. }));
    assert!(
        !seen.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Listening,
                ..
            } | Out::Intended { .. }
        )),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn the_first_request_of_a_real_engine_is_real_typed_or_spoken() {
    for spoken in [false, true] {
        let mut p = start_speaking(
            ExecMode::Drive,
            Say::new(&["open the fixture conversation with maria garcia"]),
        );
        let hello = p.until("hello", |_| true);
        assert!(
            matches!(
                &hello[0],
                Out::Hello {
                    mode: Mode::Real,
                    ..
                }
            ),
            "{hello:?}"
        );
        if spoken {
            press(&mut p);
        } else {
            p.send(&In::Typed {
                text: "open the fixture conversation with maria garcia".into(),
            });
        }
        let seen = p.finished();
        assert!(
            seen.iter().any(|m| matches!(
                m,
                Out::Status {
                    state: State::Done,
                    dry_run: false,
                    ..
                }
            )),
            "spoken {spoken}: {seen:?}"
        );
        assert!(!p.world.action_log().is_empty(), "spoken {spoken}");
        p.quit();
    }
}

#[test]
fn a_spoken_yes_answers_only_the_prompt_open_at_key_down() {
    let say = Say::new(&["yes"]);
    let mut i = info();
    i.confirm_countdown = Duration::from_millis(1500);
    let s = say.clone();
    let mut p = start_parts(ExecMode::Drive, i, move |parts| parts.transcriber = Some(s));
    let a = open_prompt(&mut p);
    shown(&mut p, a, true);
    // Key down while prompt A is open, fully shown, past its guard time; A
    // times out while the key is held.
    p.send(&In::TalkDown);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id: a,
            confirmed: false,
            reason: "timed_out".into()
        }),
        "{seen:?}"
    );
    // Prompt B opens before the transcript arrives.
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    let Some(Out::Confirm { id: b, .. }) = seen.last().cloned() else {
        unreachable!()
    };
    assert_ne!(a, b);
    shown(&mut p, b, true);
    // Key up: "yes", meant for A. B is not answered by it.
    p.send(&In::TalkUp);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id: b,
            confirmed: false,
            reason: "timed_out".into()
        }),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|m| matches!(
            m,
            Out::ConfirmClosed {
                confirmed: true,
                ..
            }
        )),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    assert_eq!(say.starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    p.quit();
}

#[test]
fn a_spoken_yes_needs_the_prompt_fully_shown_for_the_guard_time_at_key_down() {
    use reflex_app::protocol::CONFIRM_GUARD;
    use reflex_app::serve::{yes_allowed, Shown, NOT_IN_FULL, PRESS_RETURN, SAY_YES_AGAIN};
    use std::time::Instant;
    let t = Instant::now();
    let later = t + CONFIRM_GUARD;
    assert_eq!(yes_allowed(None, later), Err(PRESS_RETURN));
    let cut = Shown {
        since: t,
        fully: false,
    };
    assert_eq!(yes_allowed(Some(cut), later), Err(NOT_IN_FULL));
    let full = Shown {
        since: t,
        fully: true,
    };
    assert_eq!(
        yes_allowed(Some(full), t + CONFIRM_GUARD - Duration::from_millis(1)),
        Err(SAY_YES_AGAIN)
    );
    assert_eq!(yes_allowed(Some(full), later), Ok(()));
}

/// A spoken yes that the prompt refuses: the line says why, the prompt
/// stays open, nothing is sent; Esc still closes it.
fn yes_is_refused(report: Option<bool>, wait: bool, why: &str) {
    let say = Say::new(&["yes"]);
    let mut p = start_speaking(ExecMode::Drive, say);
    let id = open_prompt(&mut p);
    if let Some(fully) = report {
        p.send(&In::ConfirmShown { id, fully });
        if wait {
            std::thread::sleep(reflex_app::protocol::CONFIRM_GUARD + Duration::from_millis(150));
        }
    }
    press(&mut p);
    let seen = p.until(why, |m| matches!(m, Out::Notice { text } if text == why));
    assert!(
        !seen.iter().any(|m| matches!(m, Out::ConfirmClosed { .. })),
        "{why}: {seen:?}"
    );
    p.send(&In::Confirm { id, yes: false });
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "answered".into()
        }),
        "{why}: {seen:?}"
    );
    assert!(p.world.sent_messages().is_empty(), "{why}");
    p.quit();
}

#[test]
fn a_spoken_yes_is_refused_without_a_shown_report() {
    yes_is_refused(None, true, reflex_app::serve::PRESS_RETURN);
}

#[test]
fn a_spoken_yes_is_refused_when_the_prompt_text_is_cut() {
    yes_is_refused(Some(false), true, reflex_app::serve::NOT_IN_FULL);
}

#[test]
fn a_spoken_yes_is_refused_within_the_guard_time() {
    // Key down right after the prompt was shown.
    yes_is_refused(Some(true), false, reflex_app::serve::SAY_YES_AGAIN);
}

#[test]
fn a_spoken_no_is_always_taken_even_on_a_cut_prompt_at_once() {
    let mut p = start_speaking(ExecMode::Drive, Say::new(&["nope"]));
    let id = open_prompt(&mut p);
    p.send(&In::ConfirmShown { id, fully: false });
    press(&mut p);
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "answered".into()
        }),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

/// The context phrases the recognizer got, in order.
type Contexts = Arc<std::sync::Mutex<Vec<Vec<String>>>>;

fn start_with_context(countdown: Duration) -> (Peer, Contexts) {
    let got: Contexts = Arc::default();
    let g = got.clone();
    let mut i = info();
    i.confirm_countdown = countdown;
    i.context_phrases = Some(Arc::new(move |l: Vec<String>| g.lock().unwrap().push(l)));
    (start_with(ExecMode::Drive, i), got)
}

/// The last context phrases once they are `want`, or what they are after
/// a generous wait: the sink is called from engine threads.
fn last_context(got: &Contexts, want: &[String]) -> Option<Vec<String>> {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let last = got.lock().unwrap().last().cloned();
        if last.as_deref() == Some(want) || std::time::Instant::now() >= until {
            return last;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_answer_words_are_context_only_while_a_prompt_is_open() {
    use reflex_app::serve::ANSWER_PHRASES;
    let words: Vec<String> = ANSWER_PHRASES.iter().map(|w| w.to_string()).collect();
    assert!(words.contains(&"yes".into()) && words.contains(&"don't".into()));

    // Answered.
    let (mut p, got) = start_with_context(Duration::from_secs(20));
    let id = open_prompt(&mut p);
    assert_eq!(last_context(&got, &words), Some(words.clone()));
    p.send(&In::Confirm { id, yes: false });
    p.finished();
    assert_eq!(last_context(&got, &[]), Some(vec![]), "answered");
    p.quit();

    // Timed out.
    let (mut p, got) = start_with_context(Duration::from_millis(300));
    open_prompt(&mut p);
    p.finished();
    assert_eq!(last_context(&got, &[]), Some(vec![]), "timed out");
    p.quit();

    // Cancelled.
    let (mut p, got) = start_with_context(Duration::from_secs(20));
    open_prompt(&mut p);
    p.send(&In::Cancel);
    p.finished();
    assert_eq!(last_context(&got, &[]), Some(vec![]), "cancelled");
    p.quit();

    // The engine stops with a prompt open.
    let (mut p, got) = start_with_context(Duration::from_secs(20));
    open_prompt(&mut p);
    assert_eq!(last_context(&got, &words), Some(words));
    p.quit();
    assert_eq!(last_context(&got, &[]), Some(vec![]), "engine stop");
}

#[test]
fn a_spoken_yes_counts_only_from_what_was_really_heard() {
    use reflex_app::events::Raw;
    use reflex_app::serve::spoken_answer;
    let k = |t: &str, h: &str| (t.to_owned(), Raw::Known(h.to_owned()));
    let u = |t: &str| (t.to_owned(), Raw::Unknown);
    // A phrase turned "don't confirm" into "confirm": no yes.
    assert_eq!(spoken_answer(&[k("confirm", "don't confirm")]), None);
    assert_eq!(spoken_answer(&[k("yes", "yes please")]), None);
    // Heard as said.
    assert_eq!(spoken_answer(&[k("yes", "yes")]), Some(true));
    assert_eq!(spoken_answer(&[k("Yes.", "yes")]), Some(true));
    // A no counts from either.
    assert_eq!(spoken_answer(&[k("no", "nope")]), Some(false));
    assert_eq!(spoken_answer(&[k("no", "know")]), Some(false));
    // Raw text unknown (missing hypotheses): never a yes, a no still.
    assert_eq!(spoken_answer(&[u("yes")]), None);
    assert_eq!(spoken_answer(&[u("no")]), Some(false));
    // Two finals in one press: every raw text must be known, and their
    // join must be exactly a yes word.
    assert_eq!(spoken_answer(&[k("", ""), k("yes", "yes")]), Some(true));
    assert_eq!(spoken_answer(&[u(""), k("yes", "yes")]), None);
    assert_eq!(
        spoken_answer(&[k("don't", "don't"), k("confirm", "confirm")]),
        None
    );
    assert_eq!(spoken_answer(&[k("yes", "yes"), k("yes", "yes")]), None);
    assert_eq!(spoken_answer(&[k("yes", "no"), k("", "")]), Some(false));
}

/// Serve with phrases active: each final's raw text is the `Heard` before
/// it, unknown without one.
fn start_with_phrases(say: Arc<Say>) -> Peer {
    let mut i = info();
    i.confirm_countdown = Duration::from_secs(20);
    i.phrases_active = true;
    start_parts(ExecMode::Drive, i, move |parts| {
        parts.transcriber = Some(say)
    })
}

/// The press answered nothing: the line says "say yes or no", the prompt
/// stays open until declined, nothing is sent.
fn answers_nothing(say: Arc<Say>) {
    let mut p = start_with_phrases(say);
    let id = open_prompt(&mut p);
    shown(&mut p, id, true);
    press(&mut p);
    let seen = p.until(
        "say yes or no",
        |m| matches!(m, Out::Notice { text } if text == "say yes or no"),
    );
    assert!(
        !seen.iter().any(|m| matches!(m, Out::ConfirmClosed { .. })),
        "{seen:?}"
    );
    p.send(&In::Confirm { id, yes: false });
    p.finished();
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

/// The press answered yes.
fn answers_yes(say: Arc<Say>) {
    let mut p = start_with_phrases(say);
    let id = open_prompt(&mut p);
    shown(&mut p, id, true);
    press(&mut p);
    let seen = p.finished();
    let yes = Out::ConfirmClosed {
        id,
        confirmed: true,
        reason: "answered".into(),
    };
    assert!(seen.contains(&yes), "{seen:?}");
    assert_eq!(p.world.sent_messages().len(), 1);
    p.quit();
}

#[test]
fn a_replaced_yes_does_not_answer_the_prompt() {
    answers_nothing(Say::new(&["don't confirm=>confirm"]));
}

#[test]
fn a_yes_with_no_heard_while_phrases_are_active_does_not_answer_the_prompt() {
    answers_nothing(Say::new(&["yes"]));
}

#[test]
fn a_yes_heard_as_said_answers_the_prompt_with_phrases_active() {
    answers_yes(Say::new(&["yes=>yes"]));
}

#[test]
fn two_finals_in_one_press_each_use_their_own_heard() {
    answers_yes(Say::new(&["=> || yes=>yes"]));
    // The first final's heard is not reused for the second.
    answers_nothing(Say::new(&["yes=> || yes"]));
}

/// A settings host on a temporary `config.yaml` with the default text.
fn settings_host(path: &std::path::Path) -> reflex_app::settings::SettingsHost {
    std::fs::write(path, reflex_app::config::DEFAULT_FILE).unwrap();
    let config = reflex_app::Config::default();
    reflex_app::settings::SettingsHost {
        config_path: Some(path.to_owned()),
        config: config.clone(),
        values: (&config).into(),
        fallback_config: config.fallback.clone(),
        log_text: None,
        keep_audio: None,
        mic_muted: None,
        hands_free: None,
        build_fallback: None,
        recordings: Box::new(|| Some(2)),
        spend: Box::new(|| Some((0.0, 0.5))),
    }
}

fn settings_of(seen: &[Out]) -> reflex_app::protocol::SettingsInfo {
    match seen.last() {
        Some(Out::Settings { settings }) => settings.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn settings_are_read_changed_kept_and_applied_to_the_next_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let log = dir.path().join("logs").join("requests.jsonl");
    let mut i = info();
    i.settings = Some(settings_host(&path));
    i.log_file = Some(log.display().to_string());
    // The headless fixture world: a send asks first.
    let mut p = start_with(ExecMode::Drive, i);
    // The History window reads the log the hello names.
    match &p.until("hello", |_| true)[0] {
        Out::Hello { log_file, .. } => assert_eq!(log_file.as_deref(), Some(log.to_str().unwrap())),
        other => panic!("{other:?}"),
    }
    // Lines exactly as the shell writes them (sorted keys).
    p.raw(r#"{"type":"get_settings"}"#);
    let seen = p.until("settings", |m| matches!(m, Out::Settings { .. }));
    let line = encode(seen.last().unwrap());
    // `tier2_enabled` only in a build with the tier 2 runtime.
    let tier2 = if reflex_app::tier2::AVAILABLE {
        r#""tier2_enabled":false,"#
    } else {
        ""
    };
    // `ocr_locate` only in a build that can read the screen.
    let ocr = if reflex_app::ocr_locate::AVAILABLE {
        r#""ocr_locate":false,"#
    } else {
        ""
    };
    let openai = reflex_app::fallback::OPENAI_BUILT_IN;
    assert_eq!(
        line,
        format!(
            r#"{{"type":"settings","settings":{{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":false,"confirm_countdown_ms":15000,"show_cursor":true,"learn_enabled":false,"speed_mode":"balanced","background_mode":false,{tier2}"show_me":false,"sound_match_enabled":false,"act_early":false,"mic_device":"","mic_muted":false,"hands_free":false,"instructions":"","app_notes":{{}},"plan_memory":false,"pick_auto_run":true,{ocr}"preferences":{{"nicknames":{{}},"defaults":{{}},"notes":[]}},"fallback_provider":"none","openai":{{"label":"lm-studio","base_url":"http://localhost:1234/v1","model":"","output":"lines","input_usd_per_mtok":null,"output_usd_per_mtok":null,"local":true,"key_account":"openai-compatible.lm-studio","built_in":{openai}}},"recordings":2,"spend_today_usd":0.0,"spend_month_usd":0.5}}}}"#
        )
    );
    let t0 = std::time::Instant::now();
    p.raw(r#"{"key":"confirm_countdown_ms","type":"set_setting","value":3000}"#);
    let s = settings_of(&p.until("settings", |m| matches!(m, Out::Settings { .. })));
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert_eq!(s.confirm_countdown_ms, 3000);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\nconfirm_countdown_ms: 3000\n"), "{text}");
    // Wrong key, wrong type, out of range: an error, then the same state.
    for bad in [
        r#"{"key":"talk_key","type":"set_setting","value":"fn"}"#,
        r#"{"key":"log_text","type":"set_setting","value":"no"}"#,
        r#"{"key":"confirm_countdown_ms","type":"set_setting","value":61000}"#,
    ] {
        p.raw(bad);
        let seen = p.until("settings", |m| matches!(m, Out::Settings { .. }));
        assert!(
            seen.iter()
                .any(|m| matches!(m, Out::Error { message } if message.contains("set_setting"))),
            "{bad}: {seen:?}"
        );
        assert_eq!(settings_of(&seen), s);
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    // The engine started with a 300 ms countdown: the next prompt has the
    // new one (the gate may ask for longer).
    p.send(&In::Typed {
        text: "send hello to maria garcia in fixture".into(),
    });
    let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
    match seen.last() {
        Some(Out::Confirm { countdown_ms, .. }) => assert!(*countdown_ms >= 3000, "{countdown_ms}"),
        _ => unreachable!(),
    }
    p.send(&In::Cancel);
    p.finished();
    p.quit();
}

#[test]
fn an_engine_without_settings_answers_with_an_error_the_shell_recognizes() {
    let mut p = start(ExecMode::DryRun);
    p.until("hello", |_| true);
    p.send(&In::GetSettings);
    let seen = p.until("error", |m| matches!(m, Out::Error { .. }));
    assert!(
        matches!(seen.last(), Some(Out::Error { message }) if message.contains("get_settings"))
    );
    p.quit();
}

#[test]
fn automation_is_read_without_a_prompt_and_asked_only_on_request() {
    use reflex_app::automation::{AutomationState as A, FakeAutomation, FINDER, SYSTEM_EVENTS};
    let fake = Arc::new(FakeAutomation::new());
    fake.set(SYSTEM_EVENTS, A::Denied);
    fake.set(FINDER, A::NotAsked);
    let mut i = info();
    i.automation = Some(fake.clone());
    let mut p = start_with(ExecMode::DryRun, i);
    p.until("hello", |_| true);
    p.raw(r#"{"type":"check_automation"}"#);
    let seen = p.until("automation", |m| matches!(m, Out::Automation { .. }));
    let line = encode(seen.last().unwrap());
    assert_eq!(
        line,
        r#"{"type":"automation","targets":[{"bundle_id":"com.apple.systemevents","name":"System Events","state":"denied"},{"bundle_id":"com.apple.finder","name":"Finder","state":"not_asked"}]}"#
    );
    assert!(fake.requests().is_empty(), "reading asked nothing");
    p.raw(r#"{"type":"request_automation","bundle_id":"com.apple.finder"}"#);
    let seen = p.until("automation", |m| matches!(m, Out::Automation { .. }));
    match seen.last().unwrap() {
        Out::Automation { targets } => assert_eq!(targets[1].state, A::Granted),
        other => panic!("{other:?}"),
    }
    assert_eq!(fake.requests(), vec![FINDER.to_owned()]);
    p.raw(r#"{"type":"request_automation","bundle_id":"com.example.other"}"#);
    p.until("error", |m| matches!(m, Out::Error { .. }));
    assert_eq!(fake.requests().len(), 1);
    p.quit();
}

#[test]
fn an_app_activation_from_the_shell_sets_the_front_phrases() {
    let given: Arc<std::sync::Mutex<Vec<Vec<String>>>> = Arc::default();
    let g = given.clone();
    let front = Arc::new(reflex_app::front::FrontPhrases::new(Arc::new(
        move |l: Vec<String>| g.lock().unwrap().push(l),
    )));
    let f = front.clone();
    let mut p = start_parts(ExecMode::DryRun, info(), move |parts| {
        parts.front_phrases = Some(f);
    });
    p.until("hello", |_| true);
    p.raw(&format!(
        r#"{{"type":"app_activated","bundle_id":"{}","pid":11}}"#,
        fixture_app::BUNDLE_ID
    ));
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while !front
        .current()
        .iter()
        .any(|x| x == "clear the fixture search")
    {
        assert!(std::time::Instant::now() < until, "{:?}", front.current());
        std::thread::sleep(Duration::from_millis(5));
    }
    p.raw(r#"{"type":"app_activated","bundle_id":"","pid":12}"#);
    while !front.current().is_empty() {
        assert!(std::time::Instant::now() < until, "{:?}", front.current());
        std::thread::sleep(Duration::from_millis(5));
    }
    p.quit();
}

#[test]
fn app_activations_from_the_shell_feed_the_history_and_skip_reflex() {
    let acts = Arc::new(reflex_app::everyday::Activations::in_memory());
    let a = acts.clone();
    let mut p = start_parts(ExecMode::DryRun, info(), move |parts| {
        parts.activations = Some(a);
    });
    p.until("hello", |_| true);
    p.raw(r#"{"type":"app_activated","bundle_id":"com.example.a","pid":11}"#);
    p.raw(r#"{"type":"app_activated","bundle_id":"dev.reflex.app","pid":12}"#);
    p.raw(r#"{"type":"app_activated","bundle_id":"com.example.b","pid":13}"#);
    // Answered by nothing: the next answer is the spend line.
    p.send(&In::Spend);
    let seen = p.until("spend", |m| matches!(m, Out::Spend { .. }));
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(acts.fed());
    assert_eq!(
        acts.previous_app()
            .map(|a| a.as_str().to_owned())
            .as_deref(),
        Some("com.example.a")
    );
    p.quit();
}

#[test]
fn practice_start_and_stop_answer_with_the_practice_state() {
    let mut p = start(ExecMode::DryRun);
    p.until("hello", |_| true);
    p.raw(r#"{"type":"practice_start"}"#);
    let seen = p.until("practice", |m| matches!(m, Out::Practice { .. }));
    match seen.last().unwrap() {
        Out::Practice {
            active,
            phrase,
            index,
            total,
            last_heard,
            last_ok,
        } => {
            assert!(*active && phrase.is_some(), "{seen:?}");
            assert_eq!(*index, 0, "0-based");
            assert!(*total > 0);
            assert!(last_heard.is_none() && last_ok.is_none());
        }
        _ => unreachable!(),
    }
    p.raw(r#"{"type":"practice_skip"}"#);
    let seen = p.until("practice", |m| matches!(m, Out::Practice { .. }));
    assert!(matches!(seen.last(), Some(Out::Practice { index: 1, .. })));
    p.raw(r#"{"type":"practice_stop"}"#);
    let seen = p.until("practice", |m| matches!(m, Out::Practice { .. }));
    assert!(matches!(
        seen.last(),
        Some(Out::Practice {
            active: false,
            phrase: None,
            ..
        })
    ));
    p.quit();
}

#[test]
fn a_typed_request_while_a_prompt_is_open_declines_it_and_replaces_the_request() {
    let mut p = start(ExecMode::Drive);
    let id = open_prompt(&mut p);
    // Barge-in: a new typed request while the first waits on its prompt.
    p.send(&In::Typed {
        text: "what time is it".into(),
    });
    let seen = p.finished();
    assert!(
        seen.contains(&Out::ConfirmClosed {
            id,
            confirmed: false,
            reason: "cancelled".into()
        }),
        "{seen:?}"
    );
    // One final status: the new request's. The replaced one shows none.
    let finals = seen
        .iter()
        .filter(|m| {
            matches!(
                m,
                Out::Status {
                    state: State::Done | State::Failed | State::Stopped,
                    ..
                }
            )
        })
        .count();
    assert_eq!(finals, 1, "{seen:?}");
    assert!(
        seen.iter().any(|m| matches!(m, Out::Reply { .. })),
        "{seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn replay_runs_a_logged_request_as_a_dry_run_and_says_when_its_words_were_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("requests.jsonl");
    let run = |id: &str, text: &str| reflex_types::RequestRecord {
        request_id: id.into(),
        request: text.into(),
        tier: reflex_types::Tier::Reflex,
        routine: None,
        app: None,
        route: None,
        request_end_unix_ms: 1_700_000_000_000,
        first_action_unix_ms: None,
        done_unix_ms: None,
        steps_run: 0,
        steps_skipped: 0,
        confirmations: 0,
        ok: true,
        source: None,
        dry_run: false,
        outcome: Some("done".into()),
    };
    let store = reflex_log::Store::new(&path);
    store
        .append(&reflex_log::Record::from_run(&run("kept", "mute fixture")))
        .unwrap();
    store
        .append(&reflex_log::Record::from_run(&run("blank", "")))
        .unwrap();
    let mut i = info();
    i.log_file = Some(path.display().to_string());
    let mut p = start_with(ExecMode::Drive, i);
    p.until("hello", |_| true);
    p.raw(r#"{"id":"kept","type":"replay"}"#);
    let seen = p.finished();
    assert!(
        seen.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Done,
                dry_run: true,
                ..
            }
        )),
        "{seen:?}"
    );
    assert!(p.world.action_log().is_empty(), "nothing sent");
    for id in ["blank", "missing"] {
        p.raw(&format!(r#"{{"id":"{id}","type":"replay"}}"#));
        let seen = p.until("reply", |m| matches!(m, Out::Reply { .. }));
        match seen.last() {
            Some(Out::Reply { text, .. }) => assert!(text.contains("can't be replayed"), "{text}"),
            _ => unreachable!(),
        }
    }
    assert!(p.world.action_log().is_empty());
    p.quit();
}

#[test]
fn hands_free_says_listening_runs_its_utterance_and_reports_turning_itself_off() {
    use reflex_app::events::HandsFree;
    use reflex_types::{TranscriptEvent, TranscriptUpdate};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let (tx, rx) = mpsc::channel();
    let mut i = info();
    let mut host = settings_host(&path);
    host.values.hands_free = true;
    i.settings = Some(host);
    i.hands_free = Some(rx);
    let mut p = start_with(ExecMode::DryRun, i);
    let seen = p.until("destinations", |m| matches!(m, Out::Destinations { .. }));
    assert!(matches!(seen[0], Out::Hello { .. }), "{seen:?}");
    // No fallback by default: data goes nowhere.
    assert_eq!(seen.last(), Some(&Out::Destinations { items: vec![] }));
    tx.send(HandsFree::Listening(true)).unwrap();
    p.until("listening", |m| *m == Out::Listening { on: true });
    let ev = |u| TranscriptEvent {
        at_unix_ms: 1,
        update: u,
    };
    tx.send(HandsFree::Transcript(ev(TranscriptUpdate::EndOfUtterance)))
        .unwrap();
    tx.send(HandsFree::Transcript(ev(TranscriptUpdate::final_text(
        "open the fixture conversation with maria garcia",
    ))))
    .unwrap();
    let done = p.finished();
    assert!(
        done.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Done,
                ..
            }
        )),
        "{done:?}"
    );
    // The run could not record: hands-free is off in the settings state.
    tx.send(HandsFree::Listening(false)).unwrap();
    tx.send(HandsFree::Stopped("microphone permission needed".into()))
        .unwrap();
    let seen = p.until("settings", |m| matches!(m, Out::Settings { .. }));
    assert!(seen.contains(&Out::Listening { on: false }), "{seen:?}");
    assert!(
        seen.iter().any(
            |m| matches!(m, Out::Notice { text } if text.contains("hands-free turned itself off"))
        ),
        "{seen:?}"
    );
    assert_eq!(settings_of(&seen).hands_free, Some(false));
    // A setting change sends the destinations again: the fallback on lists
    // where requests may go (routine pick, spoken forms).
    p.raw(r#"{"key":"fallback_provider","type":"set_setting","value":"anthropic"}"#);
    let seen = p.until("destinations", |m| matches!(m, Out::Destinations { .. }));
    match seen.last() {
        Some(Out::Destinations { items }) => {
            assert!(!items.is_empty(), "{items:?}");
            assert!(items.iter().all(|d| !d.local), "{items:?}");
            assert!(
                items
                    .iter()
                    .all(|d| d.sends.iter().all(|s| s != "accessibility tree")),
                "plan_steps is off: no tree is sent: {items:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    p.quit();
}

#[test]
fn speech_health_changes_reach_the_shell_as_speech_lines() {
    use reflex_app::protocol::{SpeechInfo, SpeechState};
    let (tx, rx) = mpsc::channel();
    let mut i = info();
    i.speech_health = Some(rx);
    let p = start_with(ExecMode::DryRun, i);
    p.until("hello", |_| true);
    tx.send(SpeechInfo {
        state: SpeechState::Loading,
        line: "Speech: restarting".into(),
    })
    .unwrap();
    let seen = p.until("notice", |m| matches!(m, Out::Notice { .. }));
    assert!(
        seen.contains(&Out::Speech {
            state: SpeechState::Loading,
            line: "Speech: restarting".into()
        }),
        "{seen:?}"
    );
    p.quit();
}

// ----- The engine socket -----

/// A program on the engine socket.
struct SocketPeer {
    w: std::os::unix::net::UnixStream,
    rx: Receiver<serde_json::Value>,
}

impl SocketPeer {
    /// Connects once the engine has opened the socket (just after its
    /// hello; a leftover file refuses until then).
    fn connect(path: &std::path::Path) -> SocketPeer {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let s = loop {
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e) if std::time::Instant::now() > deadline => panic!("no socket: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        let r = s.try_clone().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(r).lines() {
                let Ok(line) = line else { return };
                let v: serde_json::Value = serde_json::from_str(&line).unwrap();
                if tx.send(v).is_err() {
                    return;
                }
            }
        });
        SocketPeer { w: s, rx }
    }
    fn send(&mut self, v: serde_json::Value) {
        writeln!(self.w, "{v}").unwrap();
    }
    fn next(&self) -> serde_json::Value {
        self.rx
            .recv_timeout(Duration::from_secs(20))
            .expect("a message on the socket")
    }
    /// Messages up to and including the first of one of these types.
    fn until(&self, types: &[&str]) -> Vec<serde_json::Value> {
        let mut seen = Vec::new();
        loop {
            let v = self.next();
            let end = types.contains(&v["type"].as_str().unwrap_or(""))
                || (v["type"] == "status"
                    && types.contains(&"final")
                    && ["done", "failed", "stopped", "idle"]
                        .contains(&v["state"].as_str().unwrap_or("")));
            seen.push(v);
            if end {
                return seen;
            }
        }
    }
}

fn start_socket(mode: ExecMode, allow_real: bool) -> (Peer, tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    let mut i = info();
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real,
    });
    let p = start_with(mode, i);
    p.until("hello", |_| true);
    (p, dir, path)
}

fn has_notice(seen: &[Out], part: &str) -> bool {
    seen.iter()
        .any(|m| matches!(m, Out::Notice { text } if text.contains(part)))
}

fn socket_hello(s: &SocketPeer) -> serde_json::Value {
    let hello = s.next();
    assert_eq!(hello["type"], "hello", "{hello}");
    assert_eq!(hello["protocol"], PROTOCOL_VERSION);
    assert_eq!(hello["mode"], "dry_run");
    hello
}

#[test]
fn the_socket_is_mine_only_and_its_requests_are_dry_runs_by_default() {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let (p, _dir, path) = start_socket(ExecMode::Drive, false);
    let mut s = SocketPeer::connect(&path);
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(socket_hello(&s)["real_allowed"], false);
    // The engine is in real input; a request from the socket is not.
    s.send(serde_json::json!({"type": "typed", "text": "open the fixture conversation with maria garcia"}));
    let seen = s.until(&["final", "refused"]);
    let last = seen.last().unwrap();
    assert_eq!(last["state"], "done", "{seen:?}");
    assert_eq!(last["dry_run"], true, "{seen:?}");
    assert!(p.world.action_log().is_empty(), "nothing was sent");
    // The shell saw it too.
    p.finished();
    // Real input is refused without the engine's allow flag.
    s.send(serde_json::json!({"type": "typed", "text": "open the fixture conversation with maria garcia", "real": true}));
    let r = s.next();
    assert_eq!(r["type"], "refused", "{r}");
    assert!(r["message"]
        .as_str()
        .unwrap()
        .contains("--allow-socket-real"));
    assert!(p.world.action_log().is_empty());
    drop(s);
    p.quit();
    assert!(!path.exists(), "the socket is removed when the engine ends");
}

#[test]
fn only_typed_replay_cancel_and_get_settings_are_taken_from_the_socket() {
    let (p, _dir, path) = start_socket(ExecMode::Drive, true);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    for m in [
        serde_json::json!({"type": "confirm", "id": 1, "yes": true}),
        serde_json::json!({"type": "set_mode", "mode": "real"}),
        serde_json::json!({"type": "set_setting", "key": "plan_memory", "value": true}),
        serde_json::json!({"type": "talk_down"}),
        serde_json::json!({"type": "quit"}),
    ] {
        let kind = m["type"].as_str().unwrap().to_owned();
        s.send(m);
        let r = s.next();
        assert_eq!(r["type"], "error", "{kind}: {r}");
        assert!(
            r["message"].as_str().unwrap().contains("not taken"),
            "{kind}: {r}"
        );
    }
    s.send(serde_json::json!({"type": "cancel"}));
    assert_eq!(s.next()["type"], "error", "nothing of its own to stop");
    s.send(serde_json::json!({"type": "get_settings"}));
    assert_eq!(s.next()["type"], "error", "this engine has no settings");
    s.send(serde_json::json!({"type": "replay", "id": "r-1"}));
    let r = s.next();
    assert_eq!(r["type"], "refused", "no log: nothing to replay: {r}");
    s.send(serde_json::json!("not an object"));
    assert_eq!(s.next()["type"], "error");
    // A second program is turned away while one is connected.
    let other = SocketPeer::connect(&path);
    let r = other.next();
    assert_eq!(r["type"], "error");
    assert!(r["message"].as_str().unwrap().contains("another program"));
    p.quit();
}

#[test]
fn a_socket_request_that_needs_a_confirmation_is_declined_and_reported() {
    let (p, _dir, path) = start_socket(ExecMode::Drive, true);
    let mut s = SocketPeer::connect(&path);
    assert_eq!(socket_hello(&s)["real_allowed"], true);
    s.send(serde_json::json!({"type": "typed", "text": "send hello to maria garcia in fixture", "real": true}));
    let seen = s.until(&["final", "refused"]);
    assert!(
        seen.iter().any(|v| v["type"] == "confirm_declined"
            && v["description"] == reflex_app::socket::TEXT_DECLINED),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|v| v["type"] == "confirm"), "{seen:?}");
    let shell = p.finished();
    assert!(
        !shell.iter().any(|m| matches!(m, Out::Confirm { .. })),
        "the shell never shows a prompt it could answer: {shell:?}"
    );
    assert!(
        has_notice(&shell, "declined for another program"),
        "{shell:?}"
    );
    assert!(p.world.sent_messages().is_empty(), "nothing was sent");
    p.quit();
}

#[test]
fn a_socket_request_with_real_allowed_runs_for_real_only_when_it_asks() {
    let (p, _dir, path) = start_socket(ExecMode::Drive, true);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "typed", "text": "open the fixture conversation with maria garcia"}));
    let seen = s.until(&["final"]);
    assert_eq!(seen.last().unwrap()["dry_run"], true, "{seen:?}");
    assert!(p.world.action_log().is_empty());
    p.finished();
    s.send(serde_json::json!({"type": "typed", "text": "open the fixture conversation with maria garcia", "real": true}));
    let seen = s.until(&["final"]);
    assert_eq!(seen.last().unwrap()["dry_run"], false, "{seen:?}");
    assert!(!p.world.action_log().is_empty());
    p.quit();
}

#[test]
fn a_socket_request_never_starts_while_the_talk_key_is_held() {
    let mut i = info();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: true,
    });
    let say = Say::new(&["open the fixture conversation with maria garcia"]);
    let mut p = start_parts(ExecMode::Drive, i, move |parts| {
        parts.transcriber = Some(say)
    });
    p.until("hello", |_| true);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    p.send(&In::TalkDown);
    p.until("listening", |m| {
        matches!(
            m,
            Out::Status {
                state: State::Listening,
                ..
            }
        )
    });
    s.send(serde_json::json!({"type": "typed", "text": "send hello to maria garcia in fixture", "real": true}));
    let r = s.next();
    assert_eq!(r["type"], "refused", "{r}");
    assert!(r["message"].as_str().unwrap().starts_with("busy"), "{r}");
    p.send(&In::TalkUp);
    let seen = p.finished();
    assert!(
        seen.iter().any(|m| matches!(
            m,
            Out::Status {
                state: State::Done,
                dry_run: false,
                ..
            }
        )),
        "the user's own press ran: {seen:?}"
    );
    assert!(p.world.sent_messages().is_empty());
    p.quit();
}

#[test]
fn a_leftover_socket_file_is_replaced_and_anything_else_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    let mut i = info();
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: false,
    });
    let p = start_with(ExecMode::DryRun, i);
    p.until("hello", |_| true);
    let s = SocketPeer::connect(&path);
    socket_hello(&s);
    drop(s);
    p.quit();

    std::fs::write(&path, "not a socket").unwrap();
    let mut i = info();
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: false,
    });
    let p = start_with(ExecMode::DryRun, i);
    let seen = p.until("notice", |m| matches!(m, Out::Notice { .. }));
    assert!(has_notice(&seen, "engine socket is not open"), "{seen:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a socket");
    p.quit();
}

/// Asks on every step with a reason a yes may be remembered for.
struct SubmitGate;

impl reflex_types::SafetyGate for SubmitGate {
    fn assess(&self, _input: &reflex_types::GateInput) -> reflex_types::GateDecision {
        reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["submit:unknown-effect".into()],
            countdown_ms: 20_000,
        }
    }
}

#[test]
fn a_socket_request_never_uses_a_yes_the_user_gave_before() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    let mut i = info();
    i.confirm_countdown = Duration::from_secs(20);
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: true,
    });
    let mut p = start_parts(ExecMode::Drive, i, |parts| {
        parts.gate = Arc::new(SubmitGate);
        parts.confirm_memory = Some(Arc::new(reflex_app::confirms::ConfirmMemory::in_memory()));
    });
    p.until("hello", |_| true);
    // The user says yes to both, once: remembered.
    for text in ["mute fixture", "unmute fixture"] {
        p.send(&In::Typed { text: text.into() });
        let seen = p.until("confirm", |m| matches!(m, Out::Confirm { .. }));
        let Some(Out::Confirm { id, .. }) = seen.last().cloned() else {
            unreachable!()
        };
        p.send(&In::Confirm { id, yes: true });
        p.finished();
    }
    // The user's own second time runs without a prompt.
    p.send(&In::Typed {
        text: "mute fixture".into(),
    });
    let seen = p.finished();
    assert!(
        !seen.iter().any(|m| matches!(m, Out::Confirm { .. })),
        "{seen:?}"
    );
    assert!(p.world.model().muted());
    p.send(&In::Typed {
        text: "unmute fixture".into(),
    });
    p.finished();
    assert!(!p.world.model().muted());
    // The same request from the socket, real input allowed: declined.
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "typed", "text": "mute fixture", "real": true}));
    let got = s.until(&["final", "refused"]);
    assert!(
        got.iter().any(|v| v["type"] == "confirm_declined"),
        "{got:?}"
    );
    let shell = p.finished();
    assert!(!shell.iter().any(|m| matches!(m, Out::Confirm { .. })));
    assert!(!p.world.model().muted(), "the remembered yes was not used");
    p.quit();
}

#[test]
fn a_hands_free_request_stops_a_running_socket_request() {
    // A socket request that runs until stopped: a held prompt would be
    // declined, so the long run is a lookup that never ends.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    let (hf_tx, hf_rx) = mpsc::channel();
    let mut i = info();
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: false,
    });
    i.hands_free = Some(hf_rx);
    let p = start_slow_socket(i);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "typed", "text": "open slowapp"}));
    // Wait until it runs (its `working` reached the socket).
    let got = s.until(&["status"]);
    assert_eq!(got.last().unwrap()["state"], "working", "{got:?}");
    for update in [
        reflex_types::TranscriptUpdate::EndOfUtterance,
        reflex_types::TranscriptUpdate::final_text(
            "open the fixture conversation with maria garcia",
        ),
    ] {
        hf_tx
            .send(reflex_app::events::HandsFree::Transcript(
                reflex_types::TranscriptEvent {
                    at_unix_ms: 0,
                    update,
                },
            ))
            .unwrap();
    }
    let got = s.until(&["replaced"]);
    assert!(got.last().unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("gave way"));
    let seen = p.until("the hands-free request's end", |m| {
        matches!(
            m,
            Out::Status {
                state: State::Done,
                ..
            }
        )
    });
    assert!(
        seen.iter().any(|m| matches!(m, Out::Intended { .. })),
        "{seen:?}"
    );
    // The socket's request was replaced (stopped, no final status of its
    // own): the only final status is the hands-free request's.
    let finals = seen
        .iter()
        .filter(|m| {
            matches!(
                m,
                Out::Status {
                    state: State::Done | State::Failed | State::Stopped,
                    ..
                }
            )
        })
        .count();
    assert_eq!(finals, 1, "{seen:?}");
    p.quit();
}

/// Serve with an app lookup that takes a second and a half (it finds
/// nothing): "open slowapp" runs that long.
fn start_slow_socket(i: ServeInfo) -> Peer {
    let p = start_parts(ExecMode::DryRun, i, |parts| {
        parts.app_finder = Some(Arc::new(SlowFinder {
            answer: reflex_store::AppLookup::None,
            delay: Duration::from_millis(1500),
        }));
    });
    p.until("hello", |m| matches!(m, Out::Hello { .. }));
    p
}

#[test]
fn a_socket_request_is_stopped_when_its_connection_closes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    let mut i = info();
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: false,
    });
    let p = start_slow_socket(i);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "typed", "text": "open slowapp"}));
    let got = s.until(&["status"]);
    assert_eq!(got.last().unwrap()["state"], "working", "{got:?}");
    s.w.shutdown(std::net::Shutdown::Both).unwrap();
    let seen = p.until("the end of the socket's request", |m| {
        matches!(
            m,
            Out::Status {
                state: State::Done | State::Failed | State::Stopped,
                ..
            }
        )
    });
    assert!(
        matches!(
            seen.last(),
            Some(Out::Status {
                state: State::Stopped,
                ..
            })
        ),
        "{seen:?}"
    );
    p.quit();
}

#[test]
fn a_socket_request_to_draw_is_refused_and_no_screen_text_reaches_the_socket() {
    let (p, _dir, path) = start_socket(ExecMode::Drive, true);
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "typed", "text": "circle the latest message", "real": true}));
    let seen = s.until(&["final", "refused"]);
    assert!(
        seen.iter()
            .any(|v| v["type"] == "reply"
                && v["text"] == reflex_app::session::REMOTE_DRAWING_REFUSED),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|v| ["circle", "shape", "ask", "intended"]
                .contains(&v["type"].as_str().unwrap_or(""))),
        "{seen:?}"
    );
    let shell = p.finished();
    assert!(
        !shell
            .iter()
            .any(|m| matches!(m, Out::Circle { .. } | Out::Shape { .. })),
        "nothing drawn: {shell:?}"
    );
    // A request that names a conversation: the shell sees the names, the
    // socket only fixed words.
    s.send(serde_json::json!({"type": "typed", "text": "open the fixture conversation with maria garcia"}));
    let seen = s.until(&["final", "refused"]);
    let shell = p.finished();
    assert!(
        shell
            .iter()
            .any(|m| encode(m).to_lowercase().contains("maria")),
        "{shell:?}"
    );
    for v in &seen {
        assert!(!v.to_string().to_lowercase().contains("maria"), "{v}");
        assert!(!v.to_string().contains("fixture conversation"), "{v}");
    }
    assert!(seen.iter().any(|v| v["type"] == "step"), "{seen:?}");
    p.quit();
}

#[test]
fn get_settings_on_the_socket_keeps_instructions_notes_and_key_account_back() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let path = dir.path().join(reflex_app::socket::SOCKET_NAME);
    let mut i = info();
    i.settings = Some(settings_host(&config));
    i.socket = Some(reflex_app::socket::SocketConfig {
        path: path.clone(),
        allow_real: false,
    });
    std::fs::write(
        dir.path().join(reflex_app::prefs::PREFERENCES_FILE),
        "nicknames: {}\ndefaults: {}\nnotes:\n- Falcon project first\n",
    )
    .unwrap();
    let mut p = start_with(ExecMode::Drive, i);
    p.until("hello", |_| true);
    p.raw(r#"{"type":"set_setting","key":"instructions","value":"Always mention Project Falcon"}"#);
    p.until("settings", |m| matches!(m, Out::Settings { .. }));
    p.raw(r#"{"type":"set_setting","key":"app_note","value":{"bundle_id":"com.example.mail","text":"Falcon folder"}}"#);
    let shell = settings_of(&p.until("settings", |m| matches!(m, Out::Settings { .. })));
    assert!(shell.instructions.as_deref().unwrap().contains("Falcon"));
    assert!(!shell.app_notes.as_ref().unwrap().is_empty());
    assert!(!shell.openai.as_ref().unwrap().key_account.is_empty());
    assert_eq!(
        shell.preferences.as_ref().unwrap().notes,
        ["Falcon project first"]
    );
    let mut s = SocketPeer::connect(&path);
    socket_hello(&s);
    s.send(serde_json::json!({"type": "get_settings"}));
    let r = s.next();
    assert_eq!(r["type"], "settings", "{r}");
    let line = r.to_string();
    assert!(!line.contains("Falcon"), "{line}");
    assert!(
        !line.contains("instructions") && !line.contains("app_notes"),
        "{line}"
    );
    assert_eq!(r["settings"]["openai"]["key_account"], "", "{line}");
    assert_eq!(r["settings"]["openai"]["label"], "", "{line}");
    assert_eq!(r["settings"]["openai"]["base_url"], "", "{line}");
    assert!(r["settings"].get("mic_device").is_none(), "{line}");
    assert!(r["settings"].get("preferences").is_none(), "{line}");
    assert_eq!(
        r["settings"]["keep_audio"], false,
        "the rest is there: {line}"
    );
    p.quit();
}
