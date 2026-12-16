//! `reflex serve`: the engine as a child process of the Swift shell,
//! speaking the [`crate::protocol`] on stdin and stdout.
//!
//! Threads: the caller's thread reads the shell's lines; the session runs on
//! its own thread; one writer thread owns the output, so lines never
//! interleave; one thread turns the confirmer's questions into
//! [`Out::Confirm`] messages and closes each one when it times out.
//!
//! A prompt is confirmed only by an explicit `{"type":"confirm","yes":true}`
//! with its id, sent before its countdown ends. A timeout, a cancel, a closed
//! pipe or the engine stopping are all a no.

use crate::confirm::{ChannelConfirmer, ConfirmRequest};
use crate::events::{Input, UiEvent};
use crate::protocol::{decode, encode, In, Out, OverlayInfo, TalkKeyInfo, PROTOCOL_VERSION};
use crate::session::{Parts, Session};
use reflex_types::Confirmer;
use std::collections::HashMap;
use std::io::{BufRead, Write};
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
            In::TalkDown => Input::TalkDown,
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
