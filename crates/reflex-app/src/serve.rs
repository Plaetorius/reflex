//! `reflex serve`: the engine as a child process of the Swift shell,
//! speaking the [`crate::protocol`] on stdin and stdout.
//!
//! Threads: the caller's thread reads the shell's lines; the session runs on
//! its own thread; one writer thread owns the output, so lines never
//! interleave; one thread turns the confirmer's questions into
//! [`Out::Confirm`] messages and closes each one when it times out.
//!
//! A prompt is confirmed only by an explicit `{"type":"confirm","yes":true}`
//! with its id, or by a talk-key press whose transcript is exactly a yes
//! word ([`voice_answer`]), before its countdown ends. A timeout, a cancel,
//! a closed pipe or the engine stopping are all a no.
//!
//! While a prompt is open the session thread is waiting for its answer, so
//! a talk-key press is handled here, not by the session: the transcriber
//! listens, and only the local speech model's final transcript is read. A
//! yes word answers yes, a no word answers no; anything else answers
//! nothing, starts no request and leaves the prompt open.

use crate::confirm::{ChannelConfirmer, ConfirmRequest};
use crate::events::{Input, Status, UiEvent};
use crate::protocol::{decode, encode, In, Out, OverlayInfo, TalkKeyInfo, PROTOCOL_VERSION};
use crate::session::{Parts, Session};
use reflex_types::{Confirmer, Transcriber, TranscriptUpdate};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the shell is told in the hello, and what the engine can do besides
/// the session.
pub struct ServeInfo {
    /// The talk key.
    pub talk_key: TalkKeyInfo,
    /// The command field's shortcut.
    pub command_key: Option<crate::protocol::CommandKeyInfo>,
    /// The overlay settings.
    pub overlay: OverlayInfo,
    /// The countdown of a prompt when the gate gives none.
    pub confirm_countdown: Duration,
    /// Notes for the hello.
    pub notes: Vec<String>,
    /// The user routes folder.
    pub routes_dir: Option<String>,
    /// The request log.
    pub log_file: Option<String>,
    /// Spend figures, when a fallback is configured.
    pub spend: Option<Box<dyn Fn() -> String + Send>>,
    /// Waits until speech is ready; its result is sent as a notice.
    pub speech_ready: Option<Box<dyn FnOnce() -> Result<u64, String> + Send>>,
    /// Reads the engine process's permissions, for the hello and for
    /// `check_permissions`. `None` sends none and answers with an error.
    pub permissions: Option<Arc<dyn crate::doctor::PermissionSource>>,
    /// Speech status at start, for the hello. `None` sends none.
    pub speech: Option<crate::protocol::SpeechInfo>,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<bool>>>>;

/// Spoken words that answer an open prompt with yes.
pub const YES_WORDS: &[&str] = &[
    "yes", "yeah", "yep", "confirm", "do it", "go ahead", "ok", "okay",
];

/// Spoken words that answer an open prompt with no.
pub const NO_WORDS: &[&str] = &["no", "nope", "cancel", "stop", "dont"];

/// What the line shows when a press while a prompt is open was not an
/// answer.
pub const SAY_YES_OR_NO: &str = "say yes or no";

/// The answer a transcript gives to an open prompt: `Some(true)` for
/// exactly one of [`YES_WORDS`], `Some(false)` for exactly one of
/// [`NO_WORDS`], `None` for anything else. Case and punctuation do not
/// count ("Yes." and "Don't!" answer); any other word does ("yes please"
/// answers nothing). A plain match: no model decides.
pub fn voice_answer(transcript: &str) -> Option<bool> {
    let mut plain = String::with_capacity(transcript.len());
    for c in transcript.chars() {
        if c.is_alphanumeric() {
            plain.extend(c.to_lowercase());
        } else if c == '\'' || c == '\u{2019}' {
            // "don't" and "don’t" are one word.
        } else {
            plain.push(' ');
        }
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if YES_WORDS.contains(&plain.as_str()) {
        Some(true)
    } else if NO_WORDS.contains(&plain.as_str()) {
        Some(false)
    } else {
        None
    }
}

/// A talk-key press taken while a prompt was open: what its key up or
/// cancel must reach.
struct AnswerPress {
    /// Set by a talk-key cancel: the press answers nothing.
    dropped: Arc<AtomicBool>,
}

/// Starts listening for a spoken answer. The transcript is read on its own
/// thread; when the transcriber closes the channel (after key up), the
/// prompt that was open at key down is answered if it still is, or the
/// line says [`SAY_YES_OR_NO`]. `None` when no prompt is open.
fn listen_for_answer(
    transcriber: &Arc<dyn Transcriber>,
    pending: &Pending,
    out: &Sender<Out>,
) -> Option<AnswerPress> {
    // The press answers the prompt open at key down, and only that one: a
    // prompt that opens later needs its own answer.
    let id = pending.lock().ok().and_then(|p| p.keys().max().copied())?;
    let rx = match transcriber.start() {
        Ok(rx) => rx,
        Err(e) => {
            let _ = out.send(Out::Notice {
                text: format!("speech: {e}; answer with Return or Esc"),
            });
            return None;
        }
    };
    let _ = out.send(Out::from(UiEvent::Status(Status::Listening)));
    let dropped = Arc::new(AtomicBool::new(false));
    let (pending, out, gone) = (pending.clone(), out.clone(), dropped.clone());
    std::thread::spawn(move || {
        let mut heard = Vec::new();
        for ev in rx {
            if let TranscriptUpdate::Final(t) = ev.update {
                heard.push(t);
            }
        }
        let answer = match gone.load(Ordering::SeqCst) {
            true => None,
            false => voice_answer(&heard.join(" ")),
        };
        let open = pending.lock().ok().and_then(|mut p| match answer {
            Some(_) => p.remove(&id).map(Some),
            None => p.contains_key(&id).then_some(None),
        });
        // The prompt closed while the key was held (and the request may
        // have ended, or a newer prompt be open): nothing is answered.
        let Some(reply) = open else {
            let busy = pending.lock().is_ok_and(|p| !p.is_empty());
            let state = if busy { Status::Working } else { Status::Idle };
            let _ = out.send(Out::from(UiEvent::Status(state)));
            return;
        };
        // Back to the request that waits for the answer.
        let _ = out.send(Out::from(UiEvent::Status(Status::Working)));
        match (reply, answer) {
            (Some(reply), Some(yes)) => close(&out, id, reply, yes, "answered"),
            _ if gone.load(Ordering::SeqCst) => {}
            _ => {
                let _ = out.send(Out::Notice {
                    text: SAY_YES_OR_NO.into(),
                });
            }
        }
    });
    Some(AnswerPress { dropped })
}

/// Closes one prompt: `confirm_closed` goes on the wire FIRST, and only
/// then is the waiting confirmer answered. The session thread is blocked on
/// that answer, so everything it sends afterwards (steps, the final status)
/// is queued behind `confirm_closed` on the one output channel: the wire
/// order is always prompt shown, prompt closed, steps, done.
///
/// A prompt still in `pending` always has its confirmer waiting: the
/// confirmer waits a little longer than the countdown, and the countdown
/// removes the prompt first. So the answer reaches it.
fn close(out: &Sender<Out>, id: u64, reply: Sender<bool>, yes: bool, reason: &str) {
    let _ = out.send(Out::ConfirmClosed {
        id,
        confirmed: yes,
        reason: reason.into(),
    });
    let _ = reply.send(yes);
}

fn close_all(pending: &Pending, out: &Sender<Out>, reason: &str) {
    let open: Vec<(u64, Sender<bool>)> = match pending.lock() {
        Ok(mut p) => p.drain().collect(),
        Err(_) => Vec::new(),
    };
    for (id, reply) in open {
        close(out, id, reply, false, reason);
    }
}

/// Key up (or, `dropped`, a cancel) of a press taken for an answer: the
/// microphone closes, and the transcript thread answers when its channel
/// closes.
fn end_answer(
    press: Option<AnswerPress>,
    transcriber: &Option<Arc<dyn Transcriber>>,
    dropped: bool,
) {
    if let Some(press) = press {
        if dropped {
            press.dropped.store(true, Ordering::SeqCst);
        }
        if let Some(t) = transcriber {
            t.stop();
        }
    }
}

/// Runs the engine until the shell sends `quit` or closes stdin. `build`
/// gets the confirmer that asks the shell and returns the session's parts.
pub fn serve<R, W>(
    reader: R,
    writer: W,
    info: ServeInfo,
    build: impl FnOnce(Arc<dyn Confirmer>) -> Result<Parts, String>,
) -> Result<(), String>
where
    R: BufRead,
    W: Write + Send + 'static,
{
    let (out_tx, out_rx) = mpsc::channel::<Out>();
    let writer_thread = std::thread::Builder::new()
        .name("reflex-serve-out".into())
        .spawn(move || {
            let mut w = writer;
            for m in out_rx {
                let bye = m == Out::Bye;
                if writeln!(w, "{}", encode(&m))
                    .and_then(|_| w.flush())
                    .is_err()
                    || bye
                {
                    return;
                }
            }
        })
        .map_err(|e| e.to_string())?;

    // The confirmer asks through a channel; this thread numbers each
    // question, sends it out and closes it when its countdown ends.
    let pending: Pending = Arc::default();
    let (ask_tx, ask_rx) = mpsc::channel::<ConfirmRequest>();
    let confirmer: Arc<dyn Confirmer> =
        Arc::new(ChannelConfirmer::new(ask_tx, info.confirm_countdown));
    {
        let (pending, out) = (pending.clone(), out_tx.clone());
        std::thread::spawn(move || {
            for (n, q) in ask_rx.into_iter().enumerate() {
                let id = n as u64 + 1;
                if let Ok(mut p) = pending.lock() {
                    p.insert(id, q.reply);
                }
                let _ = out.send(Out::Confirm {
                    id,
                    description: q.description,
                    reasons: q.reasons,
                    countdown_ms: q.countdown.as_millis() as u64,
                });
                // The confirmer itself waits a little longer than the
                // countdown, so once this removes the prompt no late yes can
                // reach it: the shell and the engine agree it was a no.
                let (pending, out, countdown) = (pending.clone(), out.clone(), q.countdown);
                std::thread::spawn(move || {
                    std::thread::sleep(countdown);
                    let timed_out = pending.lock().map(|mut p| p.remove(&id)).ok().flatten();
                    if let Some(reply) = timed_out {
                        close(&out, id, reply, false, "timed_out");
                    }
                });
            }
        });
    }

    let parts = match build(confirmer) {
        Ok(p) => p,
        Err(e) => {
            let _ = out_tx.send(Out::Error { message: e.clone() });
            let _ = out_tx.send(Out::Bye);
            let _ = writer_thread.join();
            return Err(e);
        }
    };
    let _ = out_tx.send(Out::Hello {
        protocol: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").into(),
        mode: parts.mode.into(),
        talk_key: info.talk_key,
        command_key: info.command_key.map(Box::new),
        overlay: info.overlay,
        spend: info.spend.as_ref().map(|f| f()),
        notes: info.notes,
        routes_dir: info.routes_dir,
        log_file: info.log_file,
        speech: info.speech,
        permissions: info.permissions.as_ref().map(|p| p.read()),
    });
    let transcriber = parts.transcriber.clone();
    let sink = {
        let out = out_tx.clone();
        Arc::new(move |e: UiEvent| {
            let _ = out.send(Out::from(e));
        })
    };
    let mut session = match Session::new(parts, sink) {
        Ok(s) => s,
        Err(e) => {
            let _ = out_tx.send(Out::Error {
                message: e.to_string(),
            });
            let _ = out_tx.send(Out::Bye);
            let _ = writer_thread.join();
            return Err(e.to_string());
        }
    };
    let (in_tx, in_rx) = mpsc::channel::<Input>();
    session.attach(in_tx.clone());
    let stop = session.stop_handle();
    let session_thread = std::thread::Builder::new()
        .name("reflex-session".into())
        .spawn(move || session.run(in_rx))
        .map_err(|e| e.to_string())?;

    if let Some(wait) = info.speech_ready {
        let out = out_tx.clone();
        std::thread::spawn(move || {
            let (state, text) = match wait() {
                Ok(ms) => (
                    crate::protocol::SpeechState::Ready,
                    format!("speech ready (models loaded in {ms} ms)"),
                ),
                Err(e) => (
                    crate::protocol::SpeechState::Unavailable,
                    format!("speech unavailable: {e}; typed requests work"),
                ),
            };
            let _ = out.send(Out::Speech {
                state,
                line: text.clone(),
            });
            let _ = out.send(Out::Notice { text });
        });
    }

    // A talk-key press that began while a prompt was open: its key up and
    // cancel are this loop's too, even if the prompt closed meanwhile.
    let mut answering: Option<AnswerPress> = None;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg = match decode(&line) {
            Ok(m) => m,
            Err(message) => {
                let _ = out_tx.send(Out::Error { message });
                continue;
            }
        };
        let input = match msg {
            In::Hello { protocol } => {
                if protocol != PROTOCOL_VERSION {
                    let _ = out_tx.send(Out::Error {
                        message: format!(
                            "protocol {protocol} is not supported: this engine speaks {PROTOCOL_VERSION}"
                        ),
                    });
                }
                continue;
            }
            In::Confirm { id, yes } => {
                let reply = pending.lock().ok().and_then(|mut p| p.remove(&id));
                match reply {
                    Some(reply) => close(&out_tx, id, reply, yes, "answered"),
                    None => {
                        let _ = out_tx.send(Out::Error {
                            message: format!("prompt {id} is already closed"),
                        });
                    }
                }
                continue;
            }
            In::Cancel => {
                close_all(&pending, &out_tx, "cancelled");
                stop.stop();
                continue;
            }
            // Answered here, on the reader's thread, so it works in any
            // state, a request in progress included. Read afresh each time.
            In::CheckPermissions => {
                let _ = out_tx.send(match &info.permissions {
                    Some(p) => Out::Permissions {
                        permissions: p.read(),
                    },
                    None => Out::Error {
                        message: "this engine does not read its permissions".into(),
                    },
                });
                continue;
            }
            In::Spend => {
                let line = info
                    .spend
                    .as_ref()
                    .map(|f| f())
                    .unwrap_or_else(|| "no fallback configured".into());
                let _ = out_tx.send(Out::Spend { line });
                continue;
            }
            In::Quit => break,
            In::Typed { text } => Input::Typed(text),
            In::TalkDown if answering.is_some() => continue,
            In::TalkDown if pending.lock().is_ok_and(|p| !p.is_empty()) => {
                // The session waits for this prompt's answer: the press is
                // an answer or nothing, never a new request.
                match &transcriber {
                    Some(t) => answering = listen_for_answer(t, &pending, &out_tx),
                    None => {
                        let _ = out_tx.send(Out::Notice {
                            text: "speech is not wired yet: answer with Return or Esc".into(),
                        });
                    }
                }
                continue;
            }
            In::TalkDown => Input::TalkDown,
            In::TalkUp if answering.is_some() => {
                end_answer(answering.take(), &transcriber, false);
                continue;
            }
            In::TalkCancel if answering.is_some() => {
                end_answer(answering.take(), &transcriber, true);
                continue;
            }
            In::TalkUp => Input::TalkUp,
            In::TalkCancel => Input::TalkCancel,
            In::SetMode { mode } => Input::SetMode(mode.into()),
            In::Reload => Input::Reload,
            In::Undo => Input::Undo,
            In::Edit { text } => Input::Edit(text),
        };
        if in_tx.send(input).is_err() {
            break;
        }
    }

    // The shell is gone or asked to quit: decline what is open, stop what
    // runs, let the session end, then say goodbye.
    close_all(&pending, &out_tx, "cancelled");
    stop.stop();
    let _ = in_tx.send(Input::Shutdown);
    let _ = session_thread.join();
    let _ = out_tx.send(Out::Bye);
    let _ = writer_thread.join();
    Ok(())
}
