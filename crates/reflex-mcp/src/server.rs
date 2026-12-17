//! The MCP server loop: reads JSON-RPC lines, answers `initialize`,
//! `ping`, `tools/list` and `tools/call`.
//!
//! The reading thread never blocks on a request: `reflex_run` runs on its
//! own thread and writes its response when the request ends, so
//! `reflex_stop` (or `notifications/cancelled`) can reach the engine while
//! it runs. One request runs at a time; a second `reflex_run` meanwhile is
//! refused. The engine is started on the first `reflex_run`, not before.

use crate::engine::{Backend, Engine};
use crate::jsonrpc::{self, Incoming};
use crate::tools::{self, Limits, Outcome, Report};
use serde_json::{json, Map, Value};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// The MCP versions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The longest line read; a longer one is refused without being parsed.
pub const MAX_LINE: usize = 1 << 20;

/// How the server was started.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// `--allow-real`: `reflex_run` may deliver real input when asked.
    pub allow_real: bool,
    /// How long the engine has to say hello.
    pub hello_wait: Duration,
    /// Time limits of a request.
    pub limits: Limits,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            allow_real: false,
            hello_wait: Duration::from_secs(30),
            limits: Limits::default(),
        }
    }
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

#[derive(Default)]
struct State {
    engine: Option<Arc<dyn Engine>>,
    /// The JSON-RPC id of the `reflex_run` in progress.
    running: Option<Value>,
}

struct Server {
    config: Config,
    backend: Arc<dyn Backend>,
    out: Out,
    state: Arc<Mutex<State>>,
    workers: Vec<JoinHandle<()>>,
}

/// Serves until `reader` ends, then waits for the request in progress (a
/// stop is sent to it) and stops the engine.
pub fn serve<R, W>(reader: R, writer: W, backend: Arc<dyn Backend>, config: Config)
where
    R: BufRead,
    W: Write + Send + 'static,
{
    let mut s = Server {
        config,
        backend,
        out: Arc::new(Mutex::new(Box::new(writer))),
        state: Arc::default(),
        workers: Vec::new(),
    };
    let mut reader = reader;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match read_line(&mut reader, &mut buf) {
            Ok(None) => break,
            Ok(Some(false)) => {
                write(
                    &s.out,
                    &jsonrpc::error(&Value::Null, jsonrpc::INVALID_REQUEST, "line too long"),
                );
                continue;
            }
            Ok(Some(true)) => {}
            Err(_) => break,
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        s.handle(line);
        s.workers.retain(|w| !w.is_finished());
    }
    // The client went away: stop what runs, wait for it, then the engine.
    let engine = s.state.lock().ok().and_then(|st| {
        st.running.as_ref()?;
        st.engine.clone()
    });
    if let Some(e) = engine {
        let _ = e.send(&json!({"type": "cancel"}));
    }
    for w in s.workers.drain(..) {
        let _ = w.join();
    }
    let engine = s.state.lock().ok().and_then(|mut st| st.engine.take());
    drop(engine);
}

/// Reads one line into `buf`, without its newline. `None` at the end,
/// `Some(false)` for a line over [`MAX_LINE`] (skipped to its end).
fn read_line(r: &mut impl BufRead, buf: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = r.fill_buf()?;
        if chunk.is_empty() {
            return Ok(match any {
                false => None,
                true => Some(!too_long),
            });
        }
        any = true;
        let (part, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        if !too_long {
            if buf.len() + part.len() > MAX_LINE {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(part);
            }
        }
        let used = done.unwrap_or(chunk.len());
        r.consume(used);
        if done.is_some() {
            return Ok(Some(!too_long));
        }
    }
}

fn write(out: &Out, line: &str) {
    if let Ok(mut w) = out.lock() {
        let _ = writeln!(w, "{line}").and_then(|_| w.flush());
    }
}

/// A tool result.
fn tool_result(text: String, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

impl Server {
    fn handle(&mut self, line: &str) {
        match jsonrpc::parse(line) {
            Incoming::Invalid { id, code, message } => {
                write(&self.out, &jsonrpc::error(&id, code, &message))
            }
            Incoming::Response => {}
            Incoming::Notification { method, params } => self.notification(&method, &params),
            Incoming::Request { id, method, params } => {
                if let Some(answer) = self.request(&id, &method, &params) {
                    write(&self.out, &answer);
                }
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
        if method == "notifications/cancelled" {
            let id = params.get("requestId");
            let engine = self.state.lock().ok().and_then(|st| {
                (st.running.is_some() && st.running.as_ref() == id)
                    .then(|| st.engine.clone())
                    .flatten()
            });
            if let Some(e) = engine {
                let _ = e.send(&json!({"type": "cancel"}));
            }
        }
        // `notifications/initialized` and anything else: nothing to do.
    }

    /// The response line, or `None` when it will be written later.
    fn request(&mut self, id: &Value, method: &str, params: &Value) -> Option<String> {
        Some(match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                jsonrpc::result(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {"name": "reflex-mcp", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": "Reflex runs plain-word requests on this Mac through its \
                            local routines. reflex_run is a dry run unless real=true and the server \
                            allows real input; a step that needs confirmation is always declined."
                    }),
                )
            }
            "ping" => jsonrpc::result(id, json!({})),
            "tools/list" => jsonrpc::result(
                id,
                json!({"tools": tools::definitions(self.config.allow_real)}),
            ),
            "tools/call" => return self.call(id, params),
            _ => jsonrpc::error(
                id,
                jsonrpc::METHOD_NOT_FOUND,
                &format!("method not found: {}", tools::short(method, 60)),
            ),
        })
    }

    fn call(&mut self, id: &Value, params: &Value) -> Option<String> {
        let Some(p) = jsonrpc::params_object(params) else {
            return Some(bad_params(id, "params must be an object"));
        };
        let name = match p.get("name") {
            Some(Value::String(n)) => n.clone(),
            _ => return Some(bad_params(id, "name must be a string")),
        };
        let args = match p.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(o)) => o.clone(),
            Some(_) => return Some(bad_params(id, "arguments must be an object")),
        };
        let result = match name.as_str() {
            tools::RUN => return self.run(id, &args),
            tools::LIST => self.list(&args),
            tools::STOP => self.stop(&args),
            other => {
                return Some(bad_params(
                    id,
                    &format!("unknown tool: {}", tools::short(other, 60)),
                ))
            }
        };
        Some(jsonrpc::result(id, result))
    }

    fn list(&self, args: &Map<String, Value>) -> Value {
        let app = match tools::list_args(args) {
            Ok(a) => a,
            Err(e) => return tool_result(format!("bad arguments: {e}"), true),
        };
        match self.backend.routines(app.is_some()) {
            Ok(list) => tool_result(tools::routines_text(&list, app.as_deref()), false),
            Err(e) => tool_result(format!("could not list routines: {e}"), true),
        }
    }

    fn stop(&self, args: &Map<String, Value>) -> Value {
        if let Err(e) = tools::stop_args(args) {
            return tool_result(format!("bad arguments: {e}"), true);
        }
        let engine = self.state.lock().ok().and_then(|st| {
            st.running.as_ref()?;
            st.engine.clone()
        });
        match engine {
            None => tool_result("outcome: nothing_running\n".into(), false),
            Some(e) => match e.send(&json!({"type": "cancel"})) {
                Ok(()) => tool_result(
                    "outcome: stop_sent\nThe running reflex_run call reports how it ended.\n"
                        .into(),
                    false,
                ),
                Err(err) => tool_result(format!("outcome: engine_error\nline: {err}\n"), true),
            },
        }
    }

    fn run(&mut self, id: &Value, args: &Map<String, Value>) -> Option<String> {
        let args = match tools::run_args(args) {
            Ok(a) => a,
            Err(e) => {
                let r = Report::with_line(Outcome::Refused, false, format!("bad arguments: {e}"));
                return Some(jsonrpc::result(id, tool_result(r.text(), true)));
            }
        };
        if args.real && !self.config.allow_real {
            let r = Report::with_line(
                Outcome::Refused,
                false,
                "real input is not allowed: this server was started without --allow-real. \
                 Nothing was sent. Run it as a dry run, or ask the user.",
            );
            return Some(jsonrpc::result(id, tool_result(r.text(), true)));
        }
        {
            let Ok(mut st) = self.state.lock() else {
                return Some(jsonrpc::error(
                    id,
                    jsonrpc::INTERNAL_ERROR,
                    "state poisoned",
                ));
            };
            if st.running.is_some() {
                let r = Report::with_line(
                    Outcome::Refused,
                    false,
                    "a request is already running; wait for it or call reflex_stop",
                );
                return Some(jsonrpc::result(id, tool_result(r.text(), true)));
            }
            st.running = Some(id.clone());
        }
        let (state, out, backend, config, id) = (
            self.state.clone(),
            self.out.clone(),
            self.backend.clone(),
            self.config,
            id.clone(),
        );
        self.workers.push(std::thread::spawn(move || {
            let report = run_on_engine(&state, &*backend, config, &args);
            if let Ok(mut st) = state.lock() {
                st.running = None;
            }
            let result = tool_result(report.text(), report.outcome.is_error());
            write(&out, &jsonrpc::result(&id, result));
        }));
        None
    }
}

fn bad_params(id: &Value, message: &str) -> String {
    jsonrpc::error(id, jsonrpc::INVALID_PARAMS, message)
}

/// Gets the engine (starting it if needed) and runs the request on it.
fn run_on_engine(
    state: &Mutex<State>,
    backend: &dyn Backend,
    config: Config,
    args: &tools::RunArgs,
) -> Report {
    let existing = state.lock().ok().and_then(|st| st.engine.clone());
    let engine = match existing {
        Some(e) => e,
        None => {
            let started = backend
                .start()
                .and_then(|e| tools::await_hello(&*e, config.hello_wait).map(|_| e));
            match started {
                Ok(e) => {
                    if let Ok(mut st) = state.lock() {
                        st.engine = Some(e.clone());
                    }
                    e
                }
                Err(why) => {
                    return Report::with_line(
                        Outcome::EngineError,
                        false,
                        format!("could not start the Reflex engine: {why}"),
                    )
                }
            }
        }
    };
    let done = tools::run(&*engine, args, config.limits);
    if done.drop_engine {
        if let Ok(mut st) = state.lock() {
            st.engine = None;
        }
    }
    done.report
}
