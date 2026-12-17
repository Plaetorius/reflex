//! The engine behind the tools: a small trait, and the real ones: the
//! running engine's socket, or a `reflex serve` of our own.
//!
//! [`Engine`] is one engine: JSON objects in, JSON objects out, one per
//! line (the protocol in `crates/reflex-app/README.md`, "The serve
//! protocol", and "The engine socket"). [`Backend`] starts engines and
//! lists routines. [`SocketBackend`] uses the engine socket of the running
//! Reflex when there is one and falls back to [`ProcessBackend`] (`reflex
//! serve --no-speech`) otherwise. Tests put a fake behind both.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What waiting for the engine gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// One message from the engine (an object with a `type`).
    Msg(Value),
    /// Nothing came in time.
    Timeout,
    /// The engine is gone; why, when known.
    Closed(String),
}

/// One running engine. Shared between the request that runs and
/// `reflex_stop`, so both methods take `&self`.
pub trait Engine: Send + Sync {
    /// Sends one message (an object with a `type`).
    fn send(&self, msg: &Value) -> Result<(), String>;
    /// Waits up to `timeout` for the next message.
    fn recv(&self, timeout: Duration) -> Event;
    /// True for the running engine's socket: real input is asked for per
    /// request (`"real": true`), never with `set_mode`, and a confirmation
    /// is declined by the engine itself (`confirm_declined`).
    fn via_socket(&self) -> bool {
        false
    }
}

/// One routine, as the engine lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineInfo {
    /// The routine id ("notes.new_note").
    pub id: String,
    /// `active`, `draft`, ... as the store says.
    pub status: String,
    /// Its first trigger phrase, may be empty.
    pub trigger: String,
    /// What its first step does, may be empty.
    pub first_step: String,
}

/// The routines, and what the listing left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutineList {
    /// The routines listed.
    pub routines: Vec<RoutineInfo>,
    /// Lines about what was left out ("... and 120 generated \"open\"
    /// routines").
    pub notes: Vec<String>,
}

/// Starts engines and lists routines.
pub trait Backend: Send + Sync {
    /// Starts an engine. The first message it sends is its `hello`.
    fn start(&self) -> Result<Arc<dyn Engine>, String>;
    /// Lists routines. `all`: also the generated "open" and menu routines.
    fn routines(&self, all: bool) -> Result<RoutineList, String>;
}

/// The real backend: the `reflex` binary.
#[derive(Debug, Clone)]
pub struct ProcessBackend {
    /// The `reflex` binary.
    pub program: PathBuf,
    /// `mac` or `fixture`, passed as `--target`.
    pub target: String,
}

impl ProcessBackend {
    /// `reflex` next to this binary when there is one, else `reflex` on the
    /// `PATH`.
    pub fn default_program() -> PathBuf {
        if let Ok(me) = std::env::current_exe() {
            if let Some(dir) = me.parent() {
                let sibling = dir.join("reflex");
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
        PathBuf::from("reflex")
    }
}

impl Backend for ProcessBackend {
    fn start(&self) -> Result<Arc<dyn Engine>, String> {
        // `--dry` whatever config.yaml says: real input is only ever turned
        // on per request, with `set_mode`. `--no-speech`: never the
        // microphone.
        let mut child = Command::new(&self.program)
            .args(["--dry", "--target", &self.target, "--no-speech", "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", self.program.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin for the engine")?;
        let stdout = child.stdout.take().ok_or("no stdout for the engine")?;
        let stderr = child.stderr.take().ok_or("no stderr for the engine")?;
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        {
            let tail = tail.clone();
            std::thread::spawn(move || keep_tail(stderr, &tail));
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                // A line that is not an object is not part of the protocol.
                if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&line) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Arc::new(ProcessEngine {
            child: Mutex::new(child),
            stdin: Mutex::new(Some(stdin)),
            rx: Mutex::new(rx),
            stderr: tail,
        }))
    }

    fn routines(&self, all: bool) -> Result<RoutineList, String> {
        let mut args = vec!["--target", self.target.as_str(), "routes"];
        if all {
            args.push("--all");
        }
        let out = Command::new(&self.program)
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not start {}: {e}", self.program.display()))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err.lines().last().unwrap_or("").trim();
            return Err(format!("reflex routes failed: {last}"));
        }
        Ok(parse_routes(&String::from_utf8_lossy(&out.stdout)))
    }
}

const STDERR_LINES: usize = 20;

fn keep_tail(stderr: impl Read, tail: &Mutex<VecDeque<String>>) {
    for line in BufReader::new(stderr).lines() {
        let Ok(line) = line else { break };
        if let Ok(mut t) = tail.lock() {
            if t.len() == STDERR_LINES {
                t.pop_front();
            }
            t.push_back(line);
        }
    }
}

/// `reflex serve` as a child process.
struct ProcessEngine {
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    rx: Mutex<Receiver<Value>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl ProcessEngine {
    fn why_closed(&self) -> String {
        // Give the stderr reader a moment to catch the last line.
        std::thread::sleep(Duration::from_millis(50));
        let last = self
            .stderr
            .lock()
            .ok()
            .and_then(|t| t.iter().rev().find(|l| !l.trim().is_empty()).cloned());
        match last {
            Some(l) => format!("the engine stopped: {}", l.trim()),
            None => "the engine stopped".into(),
        }
    }
}

impl Engine for ProcessEngine {
    fn send(&self, msg: &Value) -> Result<(), String> {
        let mut guard = self.stdin.lock().map_err(|_| "engine input poisoned")?;
        let stdin = guard.as_mut().ok_or("the engine input is closed")?;
        writeln!(stdin, "{msg}")
            .and_then(|_| stdin.flush())
            .map_err(|_| self.why_closed())
    }

    fn recv(&self, timeout: Duration) -> Event {
        let rx = match self.rx.lock() {
            Ok(rx) => rx,
            Err(_) => return Event::Closed("engine output poisoned".into()),
        };
        match rx.recv_timeout(timeout) {
            Ok(v) => Event::Msg(v),
            Err(RecvTimeoutError::Timeout) => Event::Timeout,
            Err(RecvTimeoutError::Disconnected) => Event::Closed(self.why_closed()),
        }
    }
}

impl Drop for ProcessEngine {
    fn drop(&mut self) {
        // `quit`, then end of input; kill it if it does not go.
        let _ = self.send(&json!({"type": "quit"}));
        if let Ok(mut s) = self.stdin.lock() {
            s.take();
        }
        if let Ok(mut child) = self.child.lock() {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                }
            }
        }
    }
}

/// The engine socket's file name in the support folder.
pub const SOCKET_NAME: &str = "engine.sock";

/// The running engine's socket: `engine.sock` in the support folder
/// (`$REFLEX_HOME`, else `~/Library/Application Support/Reflex`). `None`
/// when the home folder is unknown.
pub fn default_socket() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("REFLEX_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join(SOCKET_NAME));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Reflex")
            .join(SOCKET_NAME),
    )
}

/// The running engine's socket when it is there, else a `reflex serve`
/// of our own.
pub struct SocketBackend {
    /// The socket file; `None`: always the fallback.
    pub socket: Option<PathBuf>,
    /// Started when no engine listens on the socket; also lists routines.
    pub fallback: Arc<dyn Backend>,
}

impl Backend for SocketBackend {
    fn start(&self) -> Result<Arc<dyn Engine>, String> {
        if let Some(path) = self.socket.as_deref().filter(|p| p.exists()) {
            match SocketEngine::connect(path) {
                Ok(e) => return Ok(Arc::new(e)),
                // A file left by an engine that is gone: nobody listens.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) => {}
                Err(e) => return Err(format!("the engine socket: {e}")),
            }
        }
        self.fallback.start()
    }

    fn routines(&self, all: bool) -> Result<RoutineList, String> {
        self.fallback.routines(all)
    }
}

/// A connection to the running engine's socket.
pub struct SocketEngine {
    stream: Mutex<UnixStream>,
    rx: Mutex<Receiver<Value>>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl SocketEngine {
    /// Connects to the socket at `path`.
    pub fn connect(path: &Path) -> std::io::Result<SocketEngine> {
        let stream = UnixStream::connect(path)?;
        let read = stream.try_clone()?;
        let last_error = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        let errors = last_error.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(read).lines() {
                let Ok(line) = line else { break };
                if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&line) {
                    if v.get("type").and_then(Value::as_str) == Some("error") {
                        if let Ok(mut e) = errors.lock() {
                            *e = v.get("message").and_then(Value::as_str).map(str::to_owned);
                        }
                    }
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(SocketEngine {
            stream: Mutex::new(stream),
            rx: Mutex::new(rx),
            last_error,
        })
    }

    fn why_closed(&self) -> String {
        match self.last_error.lock().ok().and_then(|e| e.clone()) {
            Some(e) => format!("the engine closed the socket: {e}"),
            None => "the engine closed the socket".into(),
        }
    }
}

impl Engine for SocketEngine {
    fn send(&self, msg: &Value) -> Result<(), String> {
        let mut s = self.stream.lock().map_err(|_| "socket poisoned")?;
        writeln!(s, "{msg}")
            .and_then(|_| s.flush())
            .map_err(|_| self.why_closed())
    }

    fn recv(&self, timeout: Duration) -> Event {
        let rx = match self.rx.lock() {
            Ok(rx) => rx,
            Err(_) => return Event::Closed("socket poisoned".into()),
        };
        match rx.recv_timeout(timeout) {
            Ok(v) => Event::Msg(v),
            Err(RecvTimeoutError::Timeout) => Event::Timeout,
            Err(RecvTimeoutError::Disconnected) => Event::Closed(self.why_closed()),
        }
    }

    fn via_socket(&self) -> bool {
        true
    }
}

impl Drop for SocketEngine {
    fn drop(&mut self) {
        // Closing the connection stops a request it started.
        if let Ok(s) = self.stream.lock() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Reads the output of `reflex routes`: the lines under `routines:`, each
/// `  <id> <status> "<first trigger>" -> <first step>`, and the
/// "... and N" lines as notes.
pub fn parse_routes(out: &str) -> RoutineList {
    let mut list = RoutineList::default();
    let mut inside = false;
    for line in out.lines() {
        if line == "routines:" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        if !line.starts_with("  ") {
            inside = false;
            continue;
        }
        let rest = line.trim();
        if let Some(note) = rest.strip_prefix("... ") {
            list.notes.push(note.to_owned());
            continue;
        }
        let mut words = rest.splitn(2, char::is_whitespace);
        let id = words.next().unwrap_or("").to_owned();
        let rest = words.next().unwrap_or("").trim_start();
        let mut words = rest.splitn(2, char::is_whitespace);
        let status = words.next().unwrap_or("").to_owned();
        let rest = words.next().unwrap_or("").trim_start();
        let (trigger, first_step) = match (rest.strip_prefix('"'), rest.rfind("\" -> ")) {
            (Some(_), Some(end)) if end >= 1 => {
                (rest[1..end].to_owned(), rest[end + 5..].trim().to_owned())
            }
            _ => (String::new(), rest.to_owned()),
        };
        if !id.is_empty() {
            list.routines.push(RoutineInfo {
                id,
                status,
                trigger,
                first_step,
            });
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_routes_listing() {
        let out = "\
builtin: 3 files
4 app maps, 9 routines (8 active), 2 entities
skipped: none
menu routines:
  com.apple.Notes: 12
routines:
  notes.new_note                       active   \"new note\" -> press menu File > New Note
  notes.search                         active   \"search notes for {query}\" -> focus search
  odd.one                              draft
  ... and 120 generated \"open\" routines (--all lists them)
";
        let l = parse_routes(out);
        assert_eq!(l.routines.len(), 3);
        assert_eq!(l.routines[0].id, "notes.new_note");
        assert_eq!(l.routines[0].status, "active");
        assert_eq!(l.routines[0].trigger, "new note");
        assert_eq!(l.routines[0].first_step, "press menu File > New Note");
        assert_eq!(l.routines[1].trigger, "search notes for {query}");
        assert_eq!(l.routines[2].trigger, "");
        assert_eq!(l.notes.len(), 1);
        assert!(l.notes[0].starts_with("and 120"));
    }
}
