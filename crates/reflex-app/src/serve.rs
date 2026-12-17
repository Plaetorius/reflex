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
//! word ([`voice_answer`]), before its countdown ends. A spoken yes obeys
//! the shell's rule for Return ([`yes_allowed`]): the shell reported the
//! prompt fully shown (`confirm_shown`), and [`CONFIRM_GUARD`] had passed,
//! at key down. A spoken no is always taken. A timeout, a cancel,
//! a closed pipe or the engine stopping are all a no.
//!
//! While a prompt is open the session thread is waiting for its answer, so
//! a talk-key press is handled here, not by the session: the transcriber
//! listens, and only the local speech model's final transcript is read. A
//! yes word answers yes, a no word answers no; anything else answers
//! nothing, starts no request and leaves the prompt open.

use crate::confirm::{ChannelConfirmer, ConfirmRequest};
use crate::events::{Input, Status, UiEvent};
use crate::protocol::{
    decode, encode, In, Out, OverlayInfo, TalkKeyInfo, CONFIRM_GUARD, PROTOCOL_VERSION,
};
use crate::session::{Parts, Session};
use reflex_types::{Confirmer, Transcriber, TranscriptUpdate};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the shell is told in the hello, and what the engine can do besides
/// the session.
pub struct ServeInfo {
    /// A phrase list is set for the transcriber: each final is paired with
    /// the `Heard` sent before it (see [`crate::events::RawPairing`]), and a
    /// spoken yes counts only from that raw text; a final with no `Heard`
    /// is never a yes. `false`: each final is its own raw text.
    pub phrases_active: bool,
    /// Gives the recognizer phrases that make sense only now: the yes and
    /// no words ([`ANSWER_PHRASES`]) while a prompt is open, an empty list
    /// once none is. `None`: no recognizer.
    pub context_phrases: Option<ContextSink>,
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
    /// Answers `get_settings` and `set_setting`. `None`: both are answered
    /// with an error.
    pub settings: Option<crate::settings::SettingsHost>,
    /// Reads and asks for the Automation consent (see
    /// [`crate::automation`]). `None`: every target is `unknown` and
    /// `request_automation` is an error.
    pub automation: Option<Arc<dyn crate::automation::AutomationProbe>>,
    /// The hands-free events (see [`crate::events::HandsFree`]): each
    /// listening change goes out as `listening`, each utterance to the
    /// session as [`Input::HandsFree`]. `None`: no hands-free.
    pub hands_free: Option<mpsc::Receiver<crate::events::HandsFree>>,
    /// Speech status changes after start (the helper died, restarts, is
    /// ready again, is off): each goes out as `speech` and a `notice`.
    pub speech_health: Option<mpsc::Receiver<crate::protocol::SpeechInfo>>,
    /// The engine socket to open (see [`crate::socket`]); `None`: none.
    /// Only an engine that holds the engine lock opens one.
    pub socket: Option<crate::socket::SocketConfig>,
}

/// An open prompt: its waiting confirmer, and what the shell said about
/// showing it.
struct Open {
    reply: Sender<bool>,
    shown: Option<Shown>,
}

/// The shell's latest report on how a prompt is shown.
#[derive(Debug, Clone, Copy)]
pub struct Shown {
    /// When the prompt became fully shown (or, if it is not, when the
    /// report came).
    pub since: Instant,
    /// Every word is on screen.
    pub fully: bool,
}

impl Shown {
    /// The next report: a prompt that just became fully shown starts its
    /// guard time again.
    fn then(prev: Option<Shown>, fully: bool, now: Instant) -> Shown {
        match prev {
            Some(p) if p.fully && fully => p,
            _ => Shown { since: now, fully },
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, Open>>>;

/// Where the context phrases go (see [`ServeInfo::context_phrases`]).
pub type ContextSink = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// The words the recognizer should prefer while a prompt is open, as they
/// are spelled: [`YES_WORDS`] and [`NO_WORDS`] ("don't" with its
/// apostrophe).
pub const ANSWER_PHRASES: &[&str] = &[
    "yes", "confirm", "do it", "go ahead", "no", "nope", "cancel", "stop", "don't",
];

/// Tells the recognizer the context after a prompt opened or closed: the
/// answer words while any prompt is open, none once all are closed. Every
/// open and close path calls it.
fn sync_context(pending: &Pending, context: &Option<ContextSink>) {
    let Some(set) = context else { return };
    let open = pending.lock().is_ok_and(|p| !p.is_empty());
    set(match open {
        true => ANSWER_PHRASES.iter().map(|w| (*w).to_owned()).collect(),
        false => Vec::new(),
    });
}

/// Whether a spoken yes may answer a prompt, judged at key down, by the
/// same rule as Return in the shell: the shell reported it fully shown, and
/// [`CONFIRM_GUARD`] had passed. `Err` is what the line says instead. A
/// spoken no needs none of this.
pub fn yes_allowed(shown: Option<Shown>, key_down: Instant) -> Result<(), &'static str> {
    match shown {
        None => Err(PRESS_RETURN),
        Some(s) if !s.fully => Err(NOT_IN_FULL),
        Some(s) if key_down.saturating_duration_since(s.since) < CONFIRM_GUARD => {
            Err(SAY_YES_AGAIN)
        }
        Some(_) => Ok(()),
    }
}

/// A spoken yes for a prompt the shell has not reported as shown.
pub const PRESS_RETURN: &str = "press Return to confirm";
/// A spoken yes for a prompt whose text is cut.
pub const NOT_IN_FULL: &str = "the prompt is not shown in full: only no is possible";
/// A spoken yes whose key went down within the guard time.
pub const SAY_YES_AGAIN: &str = "say yes again";

/// Spoken words that answer an open prompt with yes. Kept to deliberate
/// words: "okay", "ok", "yeah" and "yep" are what a speech model writes for
/// a breath, a filler or noise, and must not confirm anything.
pub const YES_WORDS: &[&str] = &["yes", "confirm", "do it", "go ahead"];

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

/// The answer of a press from its finals, each with what was really heard
/// for it (a known phrase may have replaced it). Fails closed:
///
/// - a yes only when every final's raw text is known and the raw texts,
///   joined, are exactly a yes word ("don't confirm" turned into
///   "confirm" is no yes; one unknown raw text and there is no yes);
/// - a no from either the raw texts (when all are known) or the finals.
pub fn spoken_answer(finals: &[(String, crate::events::Raw)]) -> Option<bool> {
    use crate::events::Raw;
    let given = finals
        .iter()
        .map(|(t, _)| t.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let raw: Option<Vec<&str>> = finals
        .iter()
        .map(|(_, r)| match r {
            Raw::Known(h) => Some(h.as_str()),
            Raw::Unknown => None,
        })
        .collect();
    let heard = raw.map(|r| voice_answer(&r.join(" ")));
    match (heard, voice_answer(&given)) {
        (Some(Some(yes)), _) => Some(yes),
        (_, Some(false)) => Some(false),
        _ => None,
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
    context: &Option<ContextSink>,
    phrases_active: bool,
) -> Option<AnswerPress> {
    // The press answers the prompt open at key down, and only that one: a
    // prompt that opens later needs its own answer. Whether a yes may count
    // is judged now, at key down.
    let key_down = Instant::now();
    let (id, yes_ok) = pending.lock().ok().and_then(|p| {
        let (id, open) = p.iter().max_by_key(|(id, _)| **id)?;
        Some((*id, yes_allowed(open.shown, key_down)))
    })?;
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
    let context = context.clone();
    std::thread::spawn(move || {
        let mut finals = Vec::new();
        let mut pairing = crate::events::RawPairing::new(phrases_active);
        for ev in rx {
            let raw = pairing.feed(&ev.update);
            if let (TranscriptUpdate::Final { text: t, .. }, Some(raw)) = (ev.update, raw) {
                finals.push((t, raw));
            }
        }
        let said = match gone.load(Ordering::SeqCst) {
            true => None,
            false => spoken_answer(&finals),
        };
        // A yes the prompt could not take yet answers nothing.
        let refused = match (said, yes_ok) {
            (Some(true), Err(why)) => Some(why),
            _ => None,
        };
        let answer = said.filter(|_| refused.is_none());
        let open = pending.lock().ok().and_then(|mut p| match answer {
            Some(_) => p.remove(&id).map(|o| Some(o.reply)),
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
            (Some(reply), Some(yes)) => {
                close(&out, id, reply, yes, "answered");
                sync_context(&pending, &context);
            }
            _ if gone.load(Ordering::SeqCst) => {}
            _ => {
                let _ = out.send(Out::Notice {
                    text: refused.unwrap_or(SAY_YES_OR_NO).into(),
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

fn close_all(pending: &Pending, out: &Sender<Out>, reason: &str, context: &Option<ContextSink>) {
    let open: Vec<(u64, Open)> = match pending.lock() {
        Ok(mut p) => p.drain().collect(),
        Err(_) => Vec::new(),
    };
    for (id, o) in open {
        close(out, id, o.reply, false, reason);
    }
    sync_context(pending, context);
}

/// Key up (or, `dropped`, a cancel) of a press taken for an answer: the
/// microphone closes, and the transcript thread answers when its channel
/// closes.
fn end_answer(
    press: Option<AnswerPress>,
    transcriber: &Option<Arc<dyn Transcriber>>,
    discard: &Option<crate::practice::DiscardPress>,
    dropped: bool,
) {
    if let Some(press) = press {
        if dropped {
            press.dropped.store(true, Ordering::SeqCst);
        }
        if let Some(t) = transcriber {
            t.stop();
        }
        // A dropped press (part of a shortcut) is not kept.
        if dropped {
            if let Some(d) = discard {
                d();
            }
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
    // The engine socket's request in progress: the session's messages for
    // it go there too (from the sink, on the session's thread, in order).
    let tap: crate::socket::Tap = Arc::default();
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
    let context = info.context_phrases.clone();
    let phrases_active = info.phrases_active;
    let (ask_tx, ask_rx) = mpsc::channel::<ConfirmRequest>();
    let countdown_ms = Arc::new(std::sync::atomic::AtomicU64::new(
        info.confirm_countdown.as_millis().min(u64::MAX as u128) as u64,
    ));
    let confirmer: Arc<dyn Confirmer> =
        Arc::new(ChannelConfirmer::shared(ask_tx, countdown_ms.clone()));
    // Shared with the hands-free reader, which turns the setting off when
    // hands-free stops itself.
    let settings = Arc::new(std::sync::Mutex::new(info.settings));
    {
        let (pending, out, context) = (pending.clone(), out_tx.clone(), context.clone());
        let tap = tap.clone();
        std::thread::spawn(move || {
            for (n, q) in ask_rx.into_iter().enumerate() {
                let id = n as u64 + 1;
                // A request from the engine socket is never confirmed: no
                // prompt, a no at once, and the user is told.
                if crate::socket::decline(&tap, &q.description, &q.reasons) {
                    let _ = q.reply.send(false);
                    let _ = out.send(Out::Notice {
                        text: format!(
                            "declined for another program (confirm it yourself if you want it): {}",
                            q.description
                        ),
                    });
                    continue;
                }
                if let Ok(mut p) = pending.lock() {
                    p.insert(
                        id,
                        Open {
                            reply: q.reply,
                            shown: None,
                        },
                    );
                }
                sync_context(&pending, &context);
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
                let context = context.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(countdown);
                    let timed_out = pending.lock().map(|mut p| p.remove(&id)).ok().flatten();
                    if let Some(o) = timed_out {
                        close(&out, id, o.reply, false, "timed_out");
                        sync_context(&pending, &context);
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
        log_file: info.log_file.clone(),
        speech: info.speech,
        permissions: info.permissions.as_ref().map(|p| p.read()),
    });
    // Where data may go under this configuration, right after the hello.
    if let Some(items) = destinations_of(&settings) {
        let _ = out_tx.send(Out::Destinations { items });
    }
    // `replay` reads the request's words from the log the hello names.
    let replay_log = info.log_file.clone().map(std::path::PathBuf::from);
    let transcriber = parts.transcriber.clone();
    let activations = parts.activations.clone();
    let front = parts.front_phrases.clone();
    let discard = parts.discard_press.clone();
    let sink = {
        let (out, tap) = (out_tx.clone(), tap.clone());
        Arc::new(move |e: UiEvent| {
            let m = Out::from(e);
            crate::socket::forward(&tap, &m);
            let _ = out.send(m);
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
    // The planner's connection opens now, not at the first request.
    session.warm();
    let stop = session.stop_handle();
    let barge = session.barge_handle();
    // User inputs queued and not handled yet: the socket waits for them.
    let queued = session.queued_handle();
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

    if let Some(rx) = info.speech_health {
        let out = out_tx.clone();
        std::thread::spawn(move || {
            for s in rx {
                let _ = out.send(Out::Speech {
                    state: s.state,
                    line: s.line.clone(),
                });
                if out.send(Out::Notice { text: s.line }).is_err() {
                    return;
                }
            }
        });
    }
    // The talk key is down for a request (a repeated key down is no new
    // press, so no barge-in). Shared with the engine socket, which starts
    // nothing while it is down.
    let key_held = Arc::new(AtomicBool::new(false));
    let socket_guard = match info.socket {
        Some(config) => {
            let pending = pending.clone();
            let hooks = crate::socket::Hooks {
                input: in_tx.clone(),
                key_held: key_held.clone(),
                barge: barge.clone(),
                stop: stop.clone(),
                prompt_open: Arc::new(move || pending.lock().is_ok_and(|p| !p.is_empty())),
                settings: settings.clone(),
                replay_log: replay_log.clone(),
                tap: tap.clone(),
                queued: queued.clone(),
            };
            match crate::socket::open(config, hooks) {
                Ok(guard) => Some(guard),
                Err(e) => {
                    let _ = out_tx.send(Out::Notice {
                        text: format!("the engine socket is not open: {e}"),
                    });
                    None
                }
            }
        }
        None => None,
    };
    if let Some(rx) = info.hands_free {
        let (out, input, settings, pending, tap, barge, queued) = (
            out_tx.clone(),
            in_tx.clone(),
            settings.clone(),
            pending.clone(),
            tap.clone(),
            barge.clone(),
            queued.clone(),
        );
        std::thread::spawn(move || {
            for ev in rx {
                match ev {
                    crate::events::HandsFree::Listening(on) => {
                        let _ = out.send(Out::Listening { on });
                    }
                    // A prompt is never answered hands-free: its words are
                    // dropped, as is everything said while it is open.
                    crate::events::HandsFree::Transcript(_)
                        if pending.lock().is_ok_and(|p| !p.is_empty()) => {}
                    crate::events::HandsFree::Transcript(ev) => {
                        // As a press or a typed request: the socket's
                        // request gives way, and stops if it runs.
                        if crate::socket::user_took_over(&tap) && barge.busy() {
                            barge.replace();
                        }
                        queued.fetch_add(1, Ordering::SeqCst);
                        if input.send(Input::HandsFree(ev)).is_err() {
                            return;
                        }
                    }
                    crate::events::HandsFree::Stopped(why) => {
                        let snapshot = settings.lock().ok().and_then(|mut s| {
                            s.as_mut().map(|h| {
                                h.values.hands_free = false;
                                h.snapshot()
                            })
                        });
                        let _ = out.send(Out::Notice {
                            text: format!("hands-free turned itself off: {why}"),
                        });
                        if let Some(settings) = snapshot {
                            let _ = out.send(Out::Settings { settings });
                        }
                    }
                }
            }
        });
    }

    // A talk-key press that began while a prompt was open: its key up and
    // cancel are this loop's too, even if the prompt closed meanwhile.
    let mut answering: Option<AnswerPress> = None;
    // Reflex's own voice is playing (`speaking`): no press opens the mic.
    let mut speaking = false;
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
                let open = pending.lock().ok().and_then(|mut p| p.remove(&id));
                match open {
                    Some(o) => {
                        close(&out_tx, id, o.reply, yes, "answered");
                        sync_context(&pending, &context);
                    }
                    None => {
                        let _ = out_tx.send(Out::Error {
                            message: format!("prompt {id} is already closed"),
                        });
                    }
                }
                continue;
            }
            In::ConfirmShown { id, fully } => {
                // A report for a prompt already closed changes nothing.
                if let Ok(mut p) = pending.lock() {
                    if let Some(o) = p.get_mut(&id) {
                        o.shown = Some(Shown::then(o.shown, fully, Instant::now()));
                    }
                }
                continue;
            }
            In::Cancel => {
                close_all(&pending, &out_tx, "cancelled", &context);
                stop.stop();
                continue;
            }
            // Answered here, on the reader's thread, so it works in any
            // state, a request in progress included. Read afresh each time.
            In::CheckAutomation => {
                let targets = match &info.automation {
                    Some(p) => crate::automation::read_all(p.as_ref()),
                    None => crate::automation::read_all(&crate::automation::FakeAutomation::new()),
                };
                let _ = out_tx.send(Out::Automation { targets });
                continue;
            }
            In::RequestAutomation { bundle_id } => {
                match (&info.automation, crate::automation::target_name(&bundle_id)) {
                    (Some(p), Some(_)) => {
                        // The prompt waits for the user: off the reader's
                        // thread, so the shell is never left unanswered.
                        let (p, out) = (p.clone(), out_tx.clone());
                        std::thread::spawn(move || {
                            p.request(&bundle_id);
                            let targets = crate::automation::read_all(p.as_ref());
                            let _ = out.send(Out::Automation { targets });
                        });
                    }
                    (None, _) => {
                        let _ = out_tx.send(Out::Error {
                            message: "this engine cannot ask for the Automation permission".into(),
                        });
                    }
                    (_, None) => {
                        let _ = out_tx.send(Out::Error {
                            message: format!(
                                "request_automation: Reflex does not automate {bundle_id:?}"
                            ),
                        });
                    }
                }
                continue;
            }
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
            // Answered here at once, in any state; a change for the session
            // reaches it between requests.
            In::GetSettings => {
                let guard = settings.lock().unwrap_or_else(|e| e.into_inner());
                let _ = out_tx.send(match guard.as_ref() {
                    Some(h) => Out::Settings {
                        settings: h.snapshot(),
                    },
                    None => Out::Error {
                        message: "get_settings: this engine has no settings".into(),
                    },
                });
                continue;
            }
            In::SetSetting { key, value } => {
                let mut guard = settings.lock().unwrap_or_else(|e| e.into_inner());
                let Some(host) = guard.as_mut() else {
                    let _ = out_tx.send(Out::Error {
                        message: "set_setting: this engine has no settings".into(),
                    });
                    continue;
                };
                match host.set(&key, &value) {
                    Ok(applied) => {
                        if let Some(ms) = applied.countdown_ms {
                            countdown_ms.store(ms, Ordering::SeqCst);
                        }
                        if let Some(input) = applied.session {
                            let _ = in_tx.send(input);
                        }
                        if let Some(text) = applied.notice {
                            let _ = out_tx.send(Out::Notice { text });
                        }
                    }
                    Err(crate::settings::Refused::Bad(message)) => {
                        let _ = out_tx.send(Out::Error { message });
                    }
                    Err(crate::settings::Refused::Config(text)) => {
                        let _ = out_tx.send(Out::Notice { text });
                    }
                }
                let _ = out_tx.send(Out::Settings {
                    settings: host.snapshot(),
                });
                let _ = out_tx.send(Out::Destinations {
                    items: host.destinations(),
                });
                continue;
            }
            // Recorded here, on the reader's thread, in any state: the
            // history must not wait for a request to end.
            In::AppActivated { bundle_id, pid } => {
                if let Some(a) = &activations {
                    a.record(&bundle_id, pid);
                }
                // The recognizer prefers this app's commands from the next
                // press on; an empty bundle id: the front app is unknown.
                if let Some(f) = &front {
                    f.set_front(Some(&bundle_id));
                }
                continue;
            }
            In::Quit => break,
            In::Typed { text } => {
                // Barge-in: a new typed request replaces the one in
                // progress; its open prompt is declined.
                // Marked replaced before the prompt closes: a request that
                // ends on the declined prompt must already know it was
                // replaced, or it would show its own final status.
                crate::socket::user_took_over(&tap);
                if barge.busy() {
                    barge.replace();
                    close_all(&pending, &out_tx, "cancelled", &context);
                }
                Input::Typed(text)
            }
            In::Speaking { on } => {
                speaking = on;
                // A prompt's answer being heard by voice is dropped too.
                if on && answering.is_some() {
                    end_answer(answering.take(), &transcriber, &discard, true);
                }
                Input::Speaking(on)
            }
            // Reflex's own voice is playing: the microphone stays closed.
            In::TalkDown if speaking => continue,
            In::TalkDown if answering.is_some() => continue,
            In::TalkDown if pending.lock().is_ok_and(|p| !p.is_empty()) => {
                // The session waits for this prompt's answer: the press is
                // an answer or nothing, never a new request.
                match &transcriber {
                    Some(t) => {
                        answering =
                            listen_for_answer(t, &pending, &out_tx, &context, phrases_active)
                    }
                    None => {
                        let _ = out_tx.send(Out::Notice {
                            text: "speech is not wired yet: answer with Return or Esc".into(),
                        });
                    }
                }
                continue;
            }
            In::TalkDown => {
                // Barge-in: a new press replaces the request in progress
                // (no prompt is open here: a press then is its answer).
                if !key_held.swap(true, Ordering::SeqCst) {
                    crate::socket::user_took_over(&tap);
                    barge.replace();
                }
                Input::TalkDown
            }
            In::TalkUp if answering.is_some() => {
                end_answer(answering.take(), &transcriber, &discard, false);
                continue;
            }
            In::TalkCancel if answering.is_some() => {
                end_answer(answering.take(), &transcriber, &discard, true);
                continue;
            }
            In::TalkUp => {
                key_held.store(false, Ordering::SeqCst);
                Input::TalkUp
            }
            In::TalkCancel => {
                key_held.store(false, Ordering::SeqCst);
                Input::TalkCancel
            }
            In::SetMode { mode } => Input::SetMode(mode.into()),
            In::Reload => Input::Reload,
            In::Undo => Input::Undo,
            In::Edit { text } => Input::Edit(text),
            In::DrawingsClosed => Input::DrawingsClosed,
            In::Replay { id } => {
                let stored = crate::replay::stored_text(replay_log.as_deref(), &id);
                Input::Replay(id, stored)
            }
            In::PracticeStart { set: None } => Input::PracticeStart,
            In::PracticeStart {
                set: Some(crate::protocol::PracticeSet::ShortCommands),
            } => Input::PracticeShortCommands,
            In::PracticeSkip => Input::PracticeSkip,
            In::PracticeStop => Input::PracticeStop,
        };
        if input.is_user_request() {
            queued.fetch_add(1, Ordering::SeqCst);
        }
        if in_tx.send(input).is_err() {
            break;
        }
    }

    // The shell is gone or asked to quit: decline what is open, stop what
    // runs, let the session end, then say goodbye.
    drop(socket_guard);
    close_all(&pending, &out_tx, "cancelled", &context);
    stop.stop();
    let _ = in_tx.send(Input::Shutdown);
    let _ = session_thread.join();
    let _ = out_tx.send(Out::Bye);
    let _ = writer_thread.join();
    Ok(())
}

/// Where data may go, from the settings host; `None` without one.
fn destinations_of(
    settings: &std::sync::Mutex<Option<crate::settings::SettingsHost>>,
) -> Option<Vec<crate::protocol::DestinationInfo>> {
    let guard = settings.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(|h| h.destinations())
}
