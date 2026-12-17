//! The engine socket: `engine.sock` in the support folder, for local
//! programs (`reflex-mcp`) to use the running engine instead of starting a
//! second one.
//!
//! Opened by `reflex serve` while it holds the engine lock
//! ([`crate::lock`]); removed when it ends. The rules, all enforced here or
//! in the session:
//!
//! - The file is `0600`, and every connection is checked: the peer's user
//!   id must be this process's, or it is closed at once.
//! - One connection at a time; a second one is told so and closed.
//! - Only four messages are taken: `typed`, `replay`, `cancel` (stops only
//!   a request this connection started) and `get_settings`. Anything else
//!   (a confirm, a setting, a mode change, the talk key) is refused.
//! - A request is a dry run unless the engine was started with
//!   `--allow-socket-real` and the message says `"real": true` (and even
//!   then the engine's mode applies: in dry run it is a dry run). A replay
//!   is always a dry run.
//! - A confirmation is never answered from here: it is declined at once,
//!   the connection gets `confirm_declined` and the shell a notice.
//! - A request from here never replaces what the user is doing: it is
//!   refused while the talk key is held, a press or hands-free utterance is
//!   in progress, a prompt is open or a request runs; and a press or typed
//!   request of the user replaces it (the connection gets `replaced`).
//!
//! Messages to the connection, one JSON object per line: a `hello`
//! (`protocol`, `version`, `mode` always `dry_run`, `socket: true`,
//! `real_allowed`), then for each request the session's messages from the
//! moment the session begins that very request to its final status (`done`, `failed`, `stopped`,
//! `idle`), or one `refused` (`message`), or `replaced` (`message`) once the
//! user took over; `confirm_declined` (`description`, `reasons`);
//! `settings`; `error` (`message`).

use crate::events::{Input, RemoteRequest, RemoteWhat};
use crate::protocol::{encode, In, Out, State, PROTOCOL_VERSION};
use crate::session::{Barge, StopHandle};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

/// The socket's file name in the support folder.
pub const SOCKET_NAME: &str = "engine.sock";

/// Numbers the socket's requests.
static TURNS: AtomicU64 = AtomicU64::new(0);

/// The longest line taken from a connection, in bytes.
pub const MAX_LINE: usize = 16 * 1024;

/// Where to open the socket, and what it may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketConfig {
    /// The socket file.
    pub path: PathBuf,
    /// `--allow-socket-real`: a request that asks for real input gets it
    /// (when the engine is in real input). Off by default.
    pub allow_real: bool,
}

/// The socket's request in progress: where its messages go.
pub(crate) struct Turn {
    client: u64,
    /// Numbers the socket's requests: the session marks this one started.
    id: u64,
    tx: Sender<String>,
    /// The session began this very request ([`RemoteRequest::started`]):
    /// from here on the session's messages are the request's.
    started: bool,
    /// The user took over before the session got to it.
    withdrawn: Arc<AtomicBool>,
}

/// The socket's request in progress, shared with the writer, the
/// confirmer's thread and the shell's reader.
pub(crate) type Tap = Arc<Mutex<Option<Turn>>>;

fn lock_tap(tap: &Tap) -> std::sync::MutexGuard<'_, Option<Turn>> {
    tap.lock().unwrap_or_else(|e| e.into_inner())
}

/// A message of the session (called on the session's thread, in the order
/// it emits them): also to the connection whose request the session
/// began. Nothing before that; a prompt never reaches it; its final status
/// ends the turn.
pub(crate) fn forward(tap: &Tap, m: &Out) {
    let mut guard = lock_tap(tap);
    let Some(turn) = guard.as_mut() else { return };
    if !turn.started {
        return;
    }
    if let Some(out) = for_socket(m) {
        let _ = turn.tx.send(encode(&out));
    }
    if let Out::Status { state, .. } = m {
        if matches!(
            state,
            State::Done | State::Failed | State::Stopped | State::Idle
        ) {
            *guard = None;
        }
    }
}

/// The line of a status sent to the socket: fixed words per state.
pub const LINE_DONE: &str = "Done (details at the keyboard).";
/// The line of a dry run's `done` sent to the socket.
pub const LINE_DRY_RUN: &str = "Dry run: nothing was done (details at the keyboard).";
/// The line of a `failed` sent to the socket.
pub const LINE_FAILED: &str = "Failed (details at the keyboard).";
/// The line of a `stopped` sent to the socket.
pub const LINE_STOPPED: &str = "Stopped.";
/// The line of an `idle` (nothing done) sent to the socket.
pub const LINE_IDLE: &str = "Nothing was done.";
/// The text of every `intended` sent to the socket.
pub const TEXT_INTENDED: &str = "Reflex chose what to do (shown at the keyboard).";
/// The text of every `step` sent to the socket.
pub const TEXT_STEP: &str = "A step (shown at the keyboard).";
/// The text of every `ask` sent to the socket.
pub const TEXT_ASK: &str = "Reflex asked for a missing detail (answer it at the keyboard).";
/// The text of a `reply` sent to the socket, unless it is a fixed reply
/// ([`FIXED_REPLIES`]).
pub const TEXT_REPLY: &str = "Reflex answered at the keyboard.";
/// The message of an `error` sent to the socket.
pub const TEXT_ERROR: &str = "The engine reported an error (shown at the keyboard).";
/// The description of every `confirm_declined` sent to the socket.
pub const TEXT_DECLINED: &str = "A step that needs the user's confirmation.";
/// Replies whose words are fixed (no screen, request or user text): sent
/// as they are.
pub const FIXED_REPLIES: &[&str] = &[
    crate::session::REMOTE_DRAWING_REFUSED,
    crate::session::REMOTE_PREFERENCES_REFUSED,
];

/// What the socket gets of a session message: only fixed words, never
/// text read from the screen, the user's words or settings. A window title,
/// an element's label, an app note, a question with a slot, a "not found …
/// I looked for" line or the user's last action never leave the engine
/// this way. `None`: withheld.
pub(crate) fn for_socket(m: &Out) -> Option<Out> {
    Some(match m {
        Out::Status {
            state,
            ms,
            dry_run,
            reason,
            ..
        } => {
            let line = match state {
                State::Done if *dry_run => LINE_DRY_RUN,
                State::Done => LINE_DONE,
                State::Failed => LINE_FAILED,
                State::Stopped => LINE_STOPPED,
                State::Idle => LINE_IDLE,
                _ => "",
            };
            Out::Status {
                state: *state,
                line: line.to_owned(),
                ms: *ms,
                dry_run: *dry_run,
                // A reason is free text unless it is an outcome kind.
                reason: reason
                    .as_deref()
                    .filter(|r| crate::outcome::ALL.contains(r))
                    .map(str::to_owned),
            }
        }
        Out::Intended { .. } => Out::Intended {
            text: TEXT_INTENDED.into(),
        },
        Out::Step { .. } => Out::Step {
            text: TEXT_STEP.into(),
        },
        Out::Ask { .. } => Out::Ask {
            text: TEXT_ASK.into(),
        },
        Out::Reply { id, text, speak } => Out::Reply {
            id: *id,
            text: if FIXED_REPLIES.contains(&text.as_str()) {
                text.clone()
            } else {
                TEXT_REPLY.into()
            },
            speak: *speak,
        },
        Out::Error { .. } => Out::Error {
            message: TEXT_ERROR.into(),
        },
        Out::Mode { mode } => Out::Mode { mode: *mode },
        Out::Bye => Out::Bye,
        // Everything else is withheld: notices (a declined step's
        // description, app and window names), what was heard, settings,
        // drawings, pointers and annotations (element labels and frames),
        // prompts, spend, permissions, speech, destinations, practice.
        _ => return None,
    })
}

/// A confirmation's reasons as the socket gets them: gate codes only
/// (`word:send`, `submit:unknown-effect`); the user's own danger words
/// become `extra`, anything else `other`.
pub(crate) fn socket_reasons(reasons: &[String]) -> Vec<String> {
    let code = |r: &str| {
        !r.is_empty()
            && r.len() <= 40
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.:-".contains(&b))
    };
    let mut out: Vec<String> = Vec::new();
    for r in reasons {
        let r = if r.starts_with("extra:") {
            "extra"
        } else if code(r) {
            r.as_str()
        } else {
            "other"
        };
        if !out.iter().any(|o| o == r) {
            out.push(r.to_owned());
        }
    }
    out
}

/// The `confirm_declined` line the socket gets: fixed words and gate codes.
fn declined_line(reasons: &[String]) -> String {
    json!({
        "type": "confirm_declined",
        "description": TEXT_DECLINED,
        "reasons": socket_reasons(reasons),
    })
    .to_string()
}

/// The settings the socket gets: an allow-list. A fresh value holds only
/// the switches and figures named here; every other field (the planner's
/// custom instructions, the app notes, the user's preferences, the
/// microphone's device id, the OpenAI-compatible server's label, address
/// and Keychain account, and any field added later) stays empty unless it
/// is added here on purpose.
pub(crate) fn socket_settings(s: crate::protocol::SettingsInfo) -> crate::protocol::SettingsInfo {
    crate::protocol::SettingsInfo {
        keep_audio: s.keep_audio,
        log_text: s.log_text,
        menus_enabled: s.menus_enabled,
        fallback_enabled: s.fallback_enabled,
        confirm_countdown_ms: s.confirm_countdown_ms,
        show_cursor: s.show_cursor,
        learn_enabled: s.learn_enabled,
        speed_mode: s.speed_mode,
        background_mode: s.background_mode,
        tier2_enabled: s.tier2_enabled,
        show_me: s.show_me,
        sound_match_enabled: s.sound_match_enabled,
        act_early: s.act_early,
        mic_muted: s.mic_muted,
        hands_free: s.hands_free,
        plan_memory: s.plan_memory,
        pick_auto_run: s.pick_auto_run,
        ocr_locate: s.ocr_locate,
        fallback_provider: s.fallback_provider,
        openai: s.openai.map(|o| crate::protocol::OpenAiInfo {
            label: String::new(),
            base_url: String::new(),
            model: o.model,
            output: o.output,
            input_usd_per_mtok: o.input_usd_per_mtok,
            output_usd_per_mtok: o.output_usd_per_mtok,
            local: o.local,
            key_account: String::new(),
            built_in: o.built_in,
        }),
        recordings: s.recordings,
        spend_today_usd: s.spend_today_usd,
        spend_month_usd: s.spend_month_usd,
        ..Default::default()
    }
}

/// A confirmation asked while the socket's request runs: true when it is
/// the socket's (the caller declines it at once); the connection is told,
/// without the step's description.
pub(crate) fn decline(tap: &Tap, _description: &str, reasons: &[String]) -> bool {
    let guard = lock_tap(tap);
    let Some(turn) = guard.as_ref() else {
        return false;
    };
    let _ = turn.tx.send(declined_line(reasons));
    true
}

/// The user pressed the talk key or typed a request: the socket's request
/// gives way (the caller replaces it if it runs; if the session has not
/// got to it yet, it never starts).
///
/// True when a socket request was waiting or running.
pub(crate) fn user_took_over(tap: &Tap) -> bool {
    let turn = lock_tap(tap).take();
    let had = turn.is_some();
    if let Some(turn) = turn {
        turn.withdrawn.store(true, Ordering::SeqCst);
        let _ = turn.tx.send(
            json!({
                "type": "replaced",
                "message": "the user started a request; this one gave way",
            })
            .to_string(),
        );
    }
    had
}

/// The session began the socket's request numbered `turn`.
fn mark_started(tap: &Tap, turn: u64) {
    if let Some(t) = lock_tap(tap).as_mut().filter(|t| t.id == turn) {
        t.started = true;
    }
}

/// What the socket needs from the engine.
pub(crate) struct Hooks {
    pub input: Sender<Input>,
    pub key_held: Arc<AtomicBool>,
    pub barge: Barge,
    pub stop: StopHandle,
    pub prompt_open: Arc<dyn Fn() -> bool + Send + Sync>,
    pub settings: Arc<Mutex<Option<crate::settings::SettingsHost>>>,
    pub replay_log: Option<PathBuf>,
    pub tap: Tap,
    /// User inputs queued and not handled yet
    /// ([`crate::Session::queued_handle`]).
    pub queued: Arc<std::sync::atomic::AtomicUsize>,
}

/// The open socket: removes its file and stops taking connections when
/// dropped.
pub struct SocketGuard {
    path: PathBuf,
    closing: Arc<AtomicBool>,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees `closing`.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// This process's user id.
fn my_uid() -> u32 {
    // SAFETY: geteuid takes nothing and cannot fail.
    unsafe { libc::geteuid() }
}

/// The user id of the process at the other end of `s`.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
pub fn peer_uid(s: &UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: a valid socket descriptor and two out-pointers to locals.
    let rc = unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(uid)
}

/// The user id of the process at the other end of `s`.
#[cfg(target_os = "linux")]
pub fn peer_uid(s: &UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid socket descriptor, an out-pointer to a local of the
    // size given.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.uid)
}

/// The user id of the process at the other end of `s`.
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux"
)))]
pub fn peer_uid(_s: &UnixStream) -> std::io::Result<u32> {
    Err(std::io::Error::other("peer credentials are not read here"))
}

/// Removes a leftover socket file at `path` (the engine lock is held, so
/// no engine listens there). Refuses anything that is not a socket owned
/// by this user.
fn clear_stale(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(m) if m.file_type().is_socket() && m.uid() == my_uid() => std::fs::remove_file(path)
            .map_err(|e| format!("removing the old {}: {e}", path.display())),
        Ok(_) => Err(format!(
            "{} exists and is not this user's socket; left alone",
            path.display()
        )),
    }
}

/// Opens the socket and takes connections on a thread of its own.
pub(crate) fn open(config: SocketConfig, hooks: Hooks) -> Result<SocketGuard, String> {
    clear_stale(&config.path)?;
    let listener =
        UnixListener::bind(&config.path).map_err(|e| format!("{}: {e}", config.path.display()))?;
    if let Err(e) = std::fs::set_permissions(&config.path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(&config.path);
        return Err(format!("{}: {e}", config.path.display()));
    }
    let closing = Arc::new(AtomicBool::new(false));
    let guard = SocketGuard {
        path: config.path.clone(),
        closing: closing.clone(),
    };
    let hooks = Arc::new(hooks);
    let busy = Arc::new(AtomicBool::new(false));
    let clients = Arc::new(AtomicU64::new(0));
    let allow_real = config.allow_real;
    std::thread::Builder::new()
        .name("reflex-socket".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if closing.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut stream) = stream else { continue };
                // Another user's process: closed without a word.
                if !peer_uid(&stream).is_ok_and(|u| u == my_uid()) {
                    continue;
                }
                if busy.swap(true, Ordering::SeqCst) {
                    let _ = writeln!(
                        stream,
                        "{}",
                        json!({"type": "error", "message": "another program is connected to the engine"})
                    );
                    continue;
                }
                let id = clients.fetch_add(1, Ordering::SeqCst) + 1;
                let (hooks, busy) = (hooks.clone(), busy.clone());
                std::thread::spawn(move || {
                    client(stream, id, &hooks, allow_real);
                    busy.store(false, Ordering::SeqCst);
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(guard)
}

/// Serves one connection until it closes.
fn client(stream: UnixStream, id: u64, hooks: &Hooks, allow_real: bool) {
    let Ok(write_half) = stream.try_clone() else {
        return;
    };
    let (tx, rx) = mpsc::channel::<String>();
    let writer = std::thread::spawn(move || {
        let mut w = write_half;
        for line in rx {
            if writeln!(w, "{line}").and_then(|_| w.flush()).is_err() {
                return;
            }
        }
    });
    let _ = tx.send(
        json!({
            "type": "hello",
            "protocol": PROTOCOL_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "mode": "dry_run",
            "socket": true,
            "real_allowed": allow_real,
        })
        .to_string(),
    );
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_line(&mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(n) if n > MAX_LINE => {
                let _ = tx.send(error(&format!("a line is longer than {MAX_LINE} bytes")));
                break;
            }
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle(&line, id, &tx, hooks, allow_real) {
            let _ = tx.send(reply);
        }
    }
    // Gone: a request it started is stopped first (still marked as the
    // socket's while it ends), then the turn is cleared. Not begun yet: the
    // session drops it, `withdrawn` being set.
    let mut guard = lock_tap(&hooks.tap);
    if let Some(t) = guard.as_ref().filter(|t| t.client == id) {
        t.withdrawn.store(true, Ordering::SeqCst);
        if t.started {
            hooks.stop.stop();
        }
        guard.take();
    }
    drop(guard);
    drop(tx);
    let _ = writer.join();
}

fn error(message: &str) -> String {
    json!({"type": "error", "message": message}).to_string()
}

fn refused(message: &str) -> String {
    json!({"type": "refused", "message": message}).to_string()
}

/// One line from the connection; the reply to send at once, if any.
fn handle(
    line: &str,
    id: u64,
    tx: &Sender<String>,
    hooks: &Hooks,
    allow_real: bool,
) -> Option<String> {
    let mut v: Value = match serde_json::from_str(line.trim()) {
        Ok(v @ Value::Object(_)) => v,
        _ => return Some(error("bad message: not a JSON object")),
    };
    let obj = v.as_object_mut()?;
    let real = match obj.remove("real") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => b,
        Some(_) => return Some(error("bad message: real is true or false")),
    };
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let msg: In = match serde_json::from_value(v) {
        Ok(m) => m,
        Err(e) => return Some(error(&format!("bad message: {e}"))),
    };
    let what = match msg {
        In::Hello { .. } => return None,
        In::GetSettings => {
            let guard = hooks.settings.lock().unwrap_or_else(|e| e.into_inner());
            return Some(match guard.as_ref() {
                Some(h) => encode(&Out::Settings {
                    settings: socket_settings(h.snapshot()),
                }),
                None => error("get_settings: this engine has no settings"),
            });
        }
        In::Cancel => {
            let mine = lock_tap(&hooks.tap)
                .as_ref()
                .is_some_and(|t| t.client == id);
            if !mine {
                return Some(error("nothing from this connection to stop"));
            }
            hooks.stop.stop();
            return None;
        }
        In::Typed { text } if text.trim().is_empty() => {
            return Some(refused("the request is empty"))
        }
        In::Typed { text } => RemoteWhat::Text(text),
        In::Replay { id } => RemoteWhat::Replay(
            id.clone(),
            crate::replay::stored_text(hooks.replay_log.as_deref(), &id),
        ),
        _ => {
            return Some(error(&format!(
                "{kind} is not taken from the engine socket"
            )))
        }
    };
    let replay = matches!(what, RemoteWhat::Replay(..));
    if real && !replay && !allow_real {
        return Some(refused(
            "real input from the engine socket is off (the engine was not started with --allow-socket-real)",
        ));
    }
    if let Some(why) = busy(hooks) {
        return Some(refused(why));
    }
    let withdrawn = Arc::new(AtomicBool::new(false));
    let turn = TURNS.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut guard = lock_tap(&hooks.tap);
        if guard.is_some() {
            return Some(refused(
                "busy: a request from the engine socket is in progress",
            ));
        }
        *guard = Some(Turn {
            client: id,
            id: turn,
            tx: tx.clone(),
            started: false,
            withdrawn: withdrawn.clone(),
        });
    }
    // The session marks this very request started; a turn replaced
    // meanwhile is not touched.
    let tap = hooks.tap.clone();
    let started: Arc<dyn Fn() + Send + Sync> = Arc::new(move || mark_started(&tap, turn));
    let back = tx.clone();
    let declined: crate::session::DeclineReport =
        Arc::new(move |_description: String, reasons: Vec<String>| {
            let _ = back.send(declined_line(&reasons));
        });
    let (tap, back) = (hooks.tap.clone(), tx.clone());
    let refused_cb: crate::events::Refused = Arc::new(move |why: String| {
        let mut guard = lock_tap(&tap);
        if guard.as_ref().is_some_and(|t| t.id == turn) {
            guard.take();
        }
        let _ = back.send(refused(&why));
    });
    let req = RemoteRequest {
        what,
        real: real && !replay && allow_real,
        refused: refused_cb,
        withdrawn,
        started,
        declined,
    };
    if hooks.input.send(Input::Remote(req)).is_err() {
        lock_tap(&hooks.tap).take();
        return Some(refused("the engine is stopping"));
    }
    None
}

/// Why a request from the socket may not start now.
fn busy(hooks: &Hooks) -> Option<&'static str> {
    if hooks.key_held.load(Ordering::SeqCst) {
        Some("busy: the talk key is held")
    } else if (hooks.prompt_open)() {
        Some("busy: a confirmation is open")
    } else if hooks.queued.load(Ordering::SeqCst) > 0 {
        Some("busy: a request of the user is queued")
    } else if hooks.barge.busy() {
        Some("busy: a request is in progress")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed() -> (Tap, mpsc::Receiver<String>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel();
        let withdrawn = Arc::new(AtomicBool::new(false));
        let tap: Tap = Arc::new(Mutex::new(Some(Turn {
            client: 1,
            id: 1,
            tx,
            started: false,
            withdrawn: withdrawn.clone(),
        })));
        (tap, rx, withdrawn)
    }

    fn status(state: State) -> Out {
        Out::Status {
            state,
            line: String::new(),
            ms: None,
            dry_run: true,
            reason: None,
        }
    }

    #[test]
    fn a_turn_gets_the_session_messages_from_its_start_to_its_final_status() {
        let (tap, rx, _) = armed();
        // Before the session began it, even a `working` is not its own.
        forward(&tap, &status(State::Working));
        forward(&tap, &status(State::Done));
        forward(&tap, &Out::Notice { text: "old".into() });
        // Another request's mark does not start it.
        lock_tap(&tap).as_mut().unwrap().id = 7;
        mark_started(&tap, 8);
        forward(&tap, &Out::Notice { text: "old".into() });
        mark_started(&tap, 7);
        forward(&tap, &status(State::Working));
        forward(
            &tap,
            &Out::Confirm {
                id: 1,
                description: "x".into(),
                reasons: vec![],
                countdown_ms: 1,
            },
        );
        forward(&tap, &Out::Step { text: "new".into() });
        forward(&tap, &status(State::Done));
        forward(
            &tap,
            &Out::Step {
                text: "after".into(),
            },
        );
        let got: Vec<String> = rx.try_iter().collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(
            got[0].contains("working") && got[1].contains(TEXT_STEP) && got[2].contains("done")
        );
        assert!(tap.lock().unwrap().is_none(), "the turn ended");
    }

    #[test]
    fn the_user_taking_over_withdraws_the_turn_and_says_so() {
        let (tap, rx, withdrawn) = armed();
        assert!(decline(&tap, "send a message", &["irreversible".into()]));
        user_took_over(&tap);
        assert!(withdrawn.load(Ordering::SeqCst));
        assert!(tap.lock().unwrap().is_none());
        let got: Vec<String> = rx.try_iter().collect();
        assert!(got[0].contains("confirm_declined") && got[0].contains("irreversible"));
        assert!(!got[0].contains("send a message"), "{}", got[0]);
        assert!(got[1].contains("replaced"));
        // No turn: nothing is declined for the socket.
        assert!(!decline(&tap, "send a message", &[]));
    }

    /// Text read from the screen, the user's words or settings, in every
    /// message that carries text.
    const SECRET: &str = "Quarterly numbers - Private";

    #[test]
    fn no_screen_or_user_text_reaches_the_socket() {
        use crate::protocol::Mode;
        let carrying = [
            Out::Status {
                state: State::Failed,
                line: format!("Failed: I can't find {SECRET}"),
                ms: None,
                dry_run: false,
                reason: Some(format!("I looked in {SECRET} for: x")),
            },
            Out::Status {
                state: State::Done,
                line: format!("Dry run: {SECRET} (not done)"),
                ms: Some(12),
                dry_run: true,
                reason: None,
            },
            Out::Intended {
                text: SECRET.into(),
            },
            Out::Step {
                text: format!("would click {SECRET}"),
            },
            Out::Ask {
                text: format!("Which one? 1. {SECRET} or 2. x?"),
            },
            Out::Reply {
                id: 3,
                text: format!("The app in front is {SECRET}"),
                speak: true,
            },
            Out::Error {
                message: SECRET.into(),
            },
        ];
        for m in &carrying {
            let out = for_socket(m).expect("replaced, not withheld");
            let line = encode(&out);
            assert!(!line.contains("Quarterly"), "{line}");
        }
        let withheld = [
            Out::Notice {
                text: format!("declined for another program: {SECRET}"),
            },
            Out::Heard {
                text: SECRET.into(),
                parts: vec![],
            },
            Out::Partial {
                text: SECRET.into(),
            },
            Out::Spend {
                line: SECRET.into(),
            },
            Out::Settings {
                settings: crate::protocol::SettingsInfo {
                    instructions: Some(SECRET.into()),
                    ..Default::default()
                },
            },
            Out::Confirm {
                id: 1,
                description: SECRET.into(),
                reasons: vec![],
                countdown_ms: 1,
            },
        ];
        for m in &withheld {
            assert_eq!(for_socket(m), None, "{m:?}");
        }
        // Fixed words pass: an outcome kind, the drawing refusal, the mode.
        let failed = Out::Status {
            state: State::Failed,
            line: "x".into(),
            ms: None,
            dry_run: false,
            reason: Some(crate::outcome::NO_MATCH.into()),
        };
        assert_eq!(
            for_socket(&failed),
            Some(Out::Status {
                state: State::Failed,
                line: LINE_FAILED.into(),
                ms: None,
                dry_run: false,
                reason: Some(crate::outcome::NO_MATCH.into()),
            })
        );
        let refusal = Out::Reply {
            id: 1,
            text: crate::session::REMOTE_DRAWING_REFUSED.into(),
            speak: true,
        };
        assert_eq!(for_socket(&refusal), Some(refusal.clone()));
        let mode = Out::Mode { mode: Mode::DryRun };
        assert_eq!(for_socket(&mode), Some(mode.clone()));
    }

    #[test]
    fn a_declined_step_reaches_the_socket_as_gate_codes_only() {
        let reasons: Vec<String> = [
            "word:send",
            "submit:unknown-effect",
            "extra:quarterly",
            "a model suggested this routine",
            "word:send",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            socket_reasons(&reasons),
            vec!["word:send", "submit:unknown-effect", "extra", "other"]
        );
        let line = declined_line(&reasons);
        assert!(
            line.contains(TEXT_DECLINED) && !line.contains("quarterly"),
            "{line}"
        );
    }

    #[test]
    fn settings_for_the_socket_keep_no_instructions_notes_or_key_account() {
        let s = crate::protocol::SettingsInfo {
            instructions: Some(SECRET.into()),
            app_notes: Some([("com.example.mail".to_owned(), SECRET.to_owned())].into()),
            openai: Some(crate::protocol::OpenAiInfo {
                label: "Local".into(),
                base_url: "http://127.0.0.1:1234/v1".into(),
                model: "m".into(),
                output: "lines".into(),
                input_usd_per_mtok: None,
                output_usd_per_mtok: None,
                local: true,
                key_account: "someone@example.com".into(),
                built_in: true,
            }),
            keep_audio: true,
            mic_device: Some("BuiltInMicrophoneDevice".into()),
            preferences: Some(Box::new(crate::prefs::Preferences {
                notes: vec![SECRET.into()],
                ..Default::default()
            })),
            ..Default::default()
        };
        let out = socket_settings(s);
        assert_eq!(out.instructions, None);
        assert_eq!(out.app_notes, None);
        assert_eq!(out.openai.as_ref().unwrap().key_account, "");
        assert_eq!(out.openai.as_ref().unwrap().label, "");
        assert_eq!(out.openai.as_ref().unwrap().base_url, "");
        assert_eq!(out.mic_device, None);
        assert_eq!(out.preferences, None);
        assert!(out.keep_audio, "the rest is kept");
        let line = encode(&Out::Settings { settings: out });
        assert!(
            !line.contains("Quarterly")
                && !line.contains("example.com")
                && !line.contains("127.0.0.1")
                && !line.contains("BuiltIn"),
            "{line}"
        );
    }

    #[test]
    fn a_leftover_file_is_removed_only_when_it_is_my_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s.sock");
        let l = UnixListener::bind(&sock).unwrap();
        drop(l);
        assert!(clear_stale(&sock).is_ok());
        assert!(!sock.exists());
        let file = dir.path().join("f.sock");
        std::fs::write(&file, "x").unwrap();
        assert!(clear_stale(&file).is_err());
        assert!(file.exists(), "a plain file is left alone");
        let link = dir.path().join("l.sock");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(clear_stale(&link).is_err());
        assert!(file.exists());
    }
}
