//! The MCP server end to end, with a fake engine behind the backend trait:
//! JSON-RPC lines in on one pipe, out on another.

use reflex_mcp::{serve, Backend, Config, Engine, Event, RoutineInfo, RoutineList};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

// ----- The fake engine -----

/// Speaks a scripted `reflex serve`: a few request texts with known
/// answers, set_mode, cancel and confirm.
#[derive(Default)]
struct FakeEngine {
    queue: Mutex<VecDeque<Value>>,
    ready: Condvar,
    sent: Mutex<Vec<Value>>,
    real: Mutex<bool>,
    hanging: Mutex<bool>,
}

impl FakeEngine {
    fn push(&self, v: Value) {
        self.queue.lock().unwrap().push_back(v);
        self.ready.notify_all();
    }

    fn sent(&self) -> Vec<Value> {
        self.sent.lock().unwrap().clone()
    }

    fn typed(&self, text: &str) {
        let real = *self.real.lock().unwrap();
        self.push(json!({"type": "status", "state": "working", "line": "Working"}));
        self.push(json!({"type": "heard", "text": text}));
        match text {
            "open notes" => {
                self.push(json!({"type": "intended", "text": "open Notes"}));
                let step = if real { "open Notes" } else { "would open Notes" };
                self.push(json!({"type": "step", "text": step}));
                let line = if real {
                    ""
                } else {
                    "Dry run: open Notes (not done)"
                };
                self.push(json!({"type": "status", "state": "done", "line": line, "dry_run": !real}));
            }
            "delete the note" => {
                self.push(json!({"type": "intended", "text": "delete the note"}));
                self.push(json!({
                    "type": "confirm", "id": 7, "description": "Delete the note \"Plans\"",
                    "reasons": ["destructive"], "countdown_ms": 8000
                }));
                // The rest comes with the answer (see `send`).
            }
            "search notes" => {
                self.push(json!({"type": "ask", "text": "Search notes for what?"}));
                self.push(json!({"type": "status", "state": "failed", "line": "Failed: needs query", "reason": "needs query"}));
            }
            "what time is it" => {
                self.push(json!({"type": "reply", "id": 1, "text": "It is 10:04.", "speak": true}));
                self.push(json!({"type": "status", "state": "done", "line": "", "dry_run": false}));
            }
            "take forever" => *self.hanging.lock().unwrap() = true,
            _ => self.push(json!({"type": "status", "state": "failed", "line": "Failed: no match", "reason": "no match"})),
        }
    }
}

impl Engine for FakeEngine {
    fn send(&self, msg: &Value) -> Result<(), String> {
        self.sent.lock().unwrap().push(msg.clone());
        match msg["type"].as_str().unwrap_or("") {
            "typed" => self.typed(msg["text"].as_str().unwrap_or("")),
            "set_mode" => {
                let mode = msg["mode"].as_str().unwrap_or("").to_owned();
                *self.real.lock().unwrap() = mode == "real";
                self.push(json!({"type": "mode", "mode": mode}));
            }
            "confirm" => {
                let yes = msg["yes"].as_bool().unwrap_or(false);
                self.push(json!({"type": "confirm_closed", "id": msg["id"], "confirmed": yes, "reason": "answered"}));
                let state = if yes { "done" } else { "failed" };
                self.push(json!({"type": "status", "state": state, "line": "Failed: declined", "reason": "declined"}));
            }
            "cancel" => {
                let mut h = self.hanging.lock().unwrap();
                if *h {
                    *h = false;
                    self.push(json!({"type": "status", "state": "stopped", "line": "Stopped"}));
                }
            }
            "quit" => self.push(json!({"type": "bye"})),
            _ => {}
        }
        Ok(())
    }

    fn recv(&self, timeout: Duration) -> Event {
        let q = self.queue.lock().unwrap();
        let (mut q, _) = self
            .ready
            .wait_timeout_while(q, timeout, |q| q.is_empty())
            .unwrap();
        match q.pop_front() {
            Some(v) => Event::Msg(v),
            None => Event::Timeout,
        }
    }
}

#[derive(Default)]
struct FakeBackend {
    engine: Arc<FakeEngine>,
    starts: AtomicUsize,
    fail_start: bool,
}

impl Backend for FakeBackend {
    fn start(&self) -> Result<Arc<dyn Engine>, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if self.fail_start {
            return Err("already_running: another Reflex engine is already acting".into());
        }
        self.engine.push(json!({
            "type": "hello", "protocol": 1, "version": "0.1.0", "mode": "dry_run",
            "talk_key": {"name": "right_option", "keycode": 61},
            "overlay": {"position": "top", "linger_ms": 2500}, "notes": []
        }));
        Ok(self.engine.clone())
    }

    fn routines(&self, all: bool) -> Result<RoutineList, String> {
        let r = |id: &str, trigger: &str| RoutineInfo {
            id: id.into(),
            status: "active".into(),
            trigger: trigger.into(),
            first_step: "press something".into(),
        };
        let mut routines = vec![
            r("notes.new_note", "new note"),
            r("calendar.week", "show my week"),
        ];
        let mut notes = vec![];
        if all {
            routines.push(r("open.com.apple.Notes", "open notes"));
        } else {
            notes.push("and 1 generated \"open\" routines (--all lists them)".into());
        }
        Ok(RoutineList { routines, notes })
    }
}

// ----- Pipes -----

struct PipeOut(Sender<Vec<u8>>);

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
    rx: Receiver<Vec<u8>>,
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

struct Client {
    to_server: Option<PipeOut>,
    lines: Receiver<String>,
    server: Option<JoinHandle<()>>,
    backend: Arc<FakeBackend>,
}

impl Client {
    fn start(allow_real: bool) -> Client {
        Client::with(FakeBackend::default(), allow_real)
    }

    fn with(backend: FakeBackend, allow_real: bool) -> Client {
        let backend = Arc::new(backend);
        let (server_in, to_server) = pipe();
        let (from_server, server_out) = pipe();
        let config = Config {
            allow_real,
            hello_wait: Duration::from_secs(2),
            limits: reflex_mcp::tools::Limits {
                request: Duration::from_secs(5),
                mode: Duration::from_secs(2),
                after_stop: Duration::from_secs(2),
            },
        };
        let b: Arc<dyn Backend> = backend.clone();
        let server = std::thread::spawn(move || {
            serve(BufReader::new(server_in), server_out, b, config);
        });
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(from_server).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Client {
            to_server: Some(to_server),
            lines,
            server: Some(server),
            backend,
        }
    }

    fn raw(&mut self, line: &str) {
        let w = self.to_server.as_mut().unwrap();
        w.write_all(line.as_bytes()).unwrap();
        w.write_all(b"\n").unwrap();
    }

    fn send(&mut self, v: Value) {
        self.raw(&v.to_string());
    }

    fn next(&self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(10))
            .expect("a line from the server");
        serde_json::from_str(&line).expect("the server writes JSON")
    }

    fn nothing_more(&self) {
        assert!(self.lines.recv_timeout(Duration::from_millis(200)).is_err());
    }

    fn call(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let r = self.next();
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], id);
        r
    }

    fn tool(&mut self, id: i64, name: &str, args: Value) -> (String, bool) {
        let r = self.call(id, "tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        assert_eq!(res["content"][0]["type"], "text", "{r}");
        (
            res["content"][0]["text"].as_str().unwrap().to_owned(),
            res["isError"].as_bool().unwrap(),
        )
    }

    fn close(mut self) {
        self.to_server.take();
        self.server.take().unwrap().join().unwrap();
    }
}

// ----- Tests -----

#[test]
fn handshake() {
    let mut c = Client::start(false);
    let r = c.call(
        1,
        "initialize",
        json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r["result"]["serverInfo"]["name"], "reflex-mcp");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    // A version it does not know: it offers its own.
    let r = c.call(2, "initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    // Notifications are never answered.
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    c.nothing_more();
    let r = c.call(3, "ping", json!(null));
    assert_eq!(r["result"], json!({}));
    // Nothing started the engine.
    assert_eq!(c.backend.starts.load(Ordering::SeqCst), 0);
    c.close();
}

#[test]
fn lists_tools() {
    let mut c = Client::start(false);
    let r = c.call(1, "tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["reflex_run", "reflex_list_routines", "reflex_stop"]);
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
    }
    assert!(tools[0]["description"]
        .as_str()
        .unwrap()
        .contains("without --allow-real"));
    c.close();
}

#[test]
fn a_dry_run() {
    let mut c = Client::start(false);
    let (text, err) = c.tool(1, "reflex_run", json!({"text": "  open\nnotes "}));
    assert!(!err, "{text}");
    assert!(text.starts_with("outcome: dry_run\n"), "{text}");
    assert!(text.contains("mode: dry run"));
    assert!(text.contains("intended: open Notes"));
    assert!(text.contains("- would open Notes"));
    let sent = c.backend.engine.sent();
    // Only the request: no mode change, the text cleaned.
    assert_eq!(sent, vec![json!({"type": "typed", "text": "open notes"})]);
    // A spoken answer, nothing run.
    let (text, err) = c.tool(2, "reflex_run", json!({"text": "what time is it"}));
    assert!(!err);
    assert!(text.starts_with("outcome: replied\n"), "{text}");
    assert!(text.contains("reply: It is 10:04."));
    // A question for a missing detail.
    let (text, _) = c.tool(3, "reflex_run", json!({"text": "search notes"}));
    assert!(text.starts_with("outcome: needs_slot\n"), "{text}");
    assert!(text.contains("question: Search notes for what?"));
    // One engine for all of them.
    assert_eq!(c.backend.starts.load(Ordering::SeqCst), 1);
    c.close();
}

#[test]
fn real_is_refused_without_the_flag() {
    let mut c = Client::start(false);
    let (text, err) = c.tool(1, "reflex_run", json!({"text": "open notes", "real": true}));
    assert!(err);
    assert!(text.starts_with("outcome: refused\n"), "{text}");
    assert!(text.contains("--allow-real"));
    assert!(text.contains("Nothing was sent"));
    // Refused before any engine was started or spoken to.
    assert_eq!(c.backend.starts.load(Ordering::SeqCst), 0);
    assert!(c.backend.engine.sent().is_empty());
    c.close();
}

#[test]
fn real_with_the_flag_switches_and_switches_back() {
    let mut c = Client::start(true);
    let (text, err) = c.tool(1, "reflex_run", json!({"text": "open notes", "real": true}));
    assert!(!err, "{text}");
    assert!(text.starts_with("outcome: done\n"), "{text}");
    assert!(text.contains("mode: real input"));
    let sent = c.backend.engine.sent();
    assert_eq!(
        sent,
        vec![
            json!({"type": "set_mode", "mode": "real"}),
            json!({"type": "typed", "text": "open notes"}),
            json!({"type": "set_mode", "mode": "dry_run"}),
        ]
    );
    // Without `real`, a dry run, even on a server that allows real input.
    let (text, _) = c.tool(2, "reflex_run", json!({"text": "open notes"}));
    assert!(text.starts_with("outcome: dry_run\n"), "{text}");
    c.close();
}

#[test]
fn a_confirmation_is_declined() {
    let mut c = Client::start(true);
    let (text, err) = c.tool(
        1,
        "reflex_run",
        json!({"text": "delete the note", "real": true}),
    );
    assert!(!err, "{text}");
    assert!(text.starts_with("outcome: needs_confirmation\n"), "{text}");
    assert!(text
        .contains("needs confirmation at the keyboard: Delete the note \"Plans\" (destructive)"));
    let sent = c.backend.engine.sent();
    assert!(sent.contains(&json!({"type": "confirm", "id": 7, "yes": false})));
    assert!(!sent
        .iter()
        .any(|m| m["type"] == "confirm" && m["yes"] == true));
    // Back in dry run afterwards.
    assert_eq!(
        sent.last().unwrap(),
        &json!({"type": "set_mode", "mode": "dry_run"})
    );
    c.close();
}

#[test]
fn malformed_lines_are_answered_and_the_server_goes_on() {
    let mut c = Client::start(false);
    c.raw("{not json");
    let r = c.next();
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Value::Null);
    c.raw("[1,2]");
    assert_eq!(c.next()["error"]["code"], -32600);
    c.raw(r#"{"jsonrpc":"2.0","id":5}"#);
    let r = c.next();
    assert_eq!(r["error"]["code"], -32600);
    assert_eq!(r["id"], 5);
    c.raw("");
    let r = c.call(6, "ping", json!({}));
    assert_eq!(r["result"], json!({}));
    let r = c.call(7, "resources/list", json!({}));
    assert_eq!(r["error"]["code"], -32601);
    c.close();
}

#[test]
fn unknown_tool_and_bad_arguments() {
    let mut c = Client::start(false);
    let r = c.call(1, "tools/call", json!({"name": "rm_rf", "arguments": {}}));
    assert_eq!(r["error"]["code"], -32602);
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown tool"));
    let r = c.call(2, "tools/call", json!({"arguments": {}}));
    assert_eq!(r["error"]["code"], -32602);
    let (text, err) = c.tool(3, "reflex_run", json!({"text": 42}));
    assert!(err);
    assert!(text.contains("text must be a string"), "{text}");
    let (text, err) = c.tool(4, "reflex_run", json!({"text": "open\u{0007}notes"}));
    assert!(err);
    assert!(text.contains("control character"), "{text}");
    let (text, err) = c.tool(5, "reflex_run", json!({"text": "x".repeat(5000)}));
    assert!(err);
    assert!(text.contains("longer than"), "{text}");
    let (text, err) = c.tool(6, "reflex_run", json!({"text": "x", "extra": 1}));
    assert!(err);
    assert!(text.contains("unknown argument"), "{text}");
    assert!(c.backend.engine.sent().is_empty());
    c.close();
}

#[test]
fn lists_routines() {
    let mut c = Client::start(false);
    let (text, err) = c.tool(1, "reflex_list_routines", json!({}));
    assert!(!err);
    assert!(text.starts_with("2 routines\n"), "{text}");
    assert!(text.contains("- notes.new_note [active]: \"new note\" -> press something"));
    assert!(text.contains("generated \"open\" routines"));
    let (text, _) = c.tool(2, "reflex_list_routines", json!({"app": "Notes"}));
    assert!(text.starts_with("2 routines matching \"Notes\""), "{text}");
    assert!(text.contains("open.com.apple.Notes"));
    assert!(!text.contains("calendar.week"));
    c.close();
}

#[test]
fn stop_ends_the_running_request() {
    let mut c = Client::start(false);
    let (text, _) = c.tool(1, "reflex_stop", json!({}));
    assert!(text.starts_with("outcome: nothing_running"), "{text}");
    c.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                  "params": {"name": "reflex_run", "arguments": {"text": "take forever"}}}));
    // Wait until the request reached the engine.
    for _ in 0..200 {
        if !c.backend.engine.sent().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // A second request meanwhile is refused.
    c.send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                  "params": {"name": "reflex_run", "arguments": {"text": "open notes"}}}));
    let r = c.next();
    assert_eq!(r["id"], 3);
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("already running"));
    c.send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
                  "params": {"name": "reflex_stop", "arguments": {}}}));
    let mut got = std::collections::HashMap::new();
    for _ in 0..2 {
        let r = c.next();
        got.insert(r["id"].as_i64().unwrap(), r);
    }
    let stop = got[&4]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(stop.starts_with("outcome: stop_sent"), "{stop}");
    let run = got[&2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(run.starts_with("outcome: stopped\n"), "{run}");
    c.close();
}

#[test]
fn an_engine_that_cannot_start() {
    let backend = FakeBackend {
        fail_start: true,
        ..FakeBackend::default()
    };
    let mut c = Client::with(backend, false);
    let (text, err) = c.tool(1, "reflex_run", json!({"text": "open notes"}));
    assert!(err);
    assert!(text.starts_with("outcome: engine_error\n"), "{text}");
    assert!(text.contains("already_running"), "{text}");
    c.close();
}

/// The binary itself, with a `reflex` that does not exist: the protocol
/// still works and a run says the engine could not start.
#[test]
fn the_binary_speaks_on_stdio() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_reflex-mcp"))
        .args(["--reflex", "./no-such-reflex-binary", "--target", "fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "not json",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"reflex_run","arguments":{"text":"open notes"}}}"#,
    ];
    for l in input {
        writeln!(stdin, "{l}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "reflex-mcp");
    assert_eq!(lines[1]["error"]["code"], -32700);
    let text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("outcome: engine_error\n"), "{text}");
}
