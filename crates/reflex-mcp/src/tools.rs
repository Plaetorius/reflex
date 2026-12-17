//! The three tools: their schemas, their arguments (untrusted), and what a
//! request run through the engine comes to.

use crate::engine::{Engine, Event, RoutineList};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Runs a request.
pub const RUN: &str = "reflex_run";
/// Lists routines.
pub const LIST: &str = "reflex_list_routines";
/// Stops the running request.
pub const STOP: &str = "reflex_stop";

/// The longest request text taken, in characters.
pub const MAX_TEXT: usize = 1000;
/// The longest app filter taken, in characters.
pub const MAX_APP: usize = 200;
/// The most routines put in one result.
pub const MAX_ROUTINES: usize = 300;

/// The tool list for `tools/list`.
pub fn definitions(allow_real: bool) -> Value {
    let real_note = if allow_real {
        "This server allows real input: with real=true the request acts on this Mac."
    } else {
        "This server was started without --allow-real: real=true is refused."
    };
    json!([
        {
            "name": RUN,
            "description": format!(
                "Run one Reflex request on this Mac, in plain words (\"open notes\", \
                 \"new note\"). Dry run by default: it says what would happen and sends \
                 nothing. {real_note} A step that needs confirmation is always declined: \
                 the result says it needs confirmation at the keyboard. The result is plain \
                 text; its first line is `outcome: <kind>`."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "The request, in plain words.", "maxLength": MAX_TEXT},
                    "real": {"type": "boolean", "description": "Deliver real input. Only with a server started with --allow-real.", "default": false}
                },
                "required": ["text"],
                "additionalProperties": false
            }
        },
        {
            "name": LIST,
            "description": "List Reflex routines: id, status, first trigger phrase and first step. \
                            With `app`, only routines whose id or trigger contains it, the \
                            generated \"open\" and menu routines included.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": {"type": "string", "description": "Filter, e.g. \"notes\".", "maxLength": MAX_APP}
                },
                "additionalProperties": false
            }
        },
        {
            "name": STOP,
            "description": "Stop the Reflex request in progress, if any.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }
    ])
}

/// Checks a text argument: one line, no control characters, at most `max`
/// characters, not empty. Tabs and line breaks become spaces.
pub fn clean_text(s: &str, max: usize, what: &str) -> Result<String, String> {
    if s.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters"));
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\r' | '\t' => out.push(' '),
            // Bidi overrides and isolates can hide what a text says.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                return Err(format!("{what} contains a control character"))
            }
            c if c.is_control() => return Err(format!("{what} contains a control character")),
            c => out.push(c),
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() {
        return Err(format!("{what} is empty"));
    }
    Ok(out)
}

/// The arguments of `reflex_run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    /// The request, cleaned.
    pub text: String,
    /// Real input asked for.
    pub real: bool,
}

/// Reads the arguments of `reflex_run`.
pub fn run_args(args: &Map<String, Value>) -> Result<RunArgs, String> {
    only_keys(args, &["text", "real"])?;
    let text = match args.get("text") {
        Some(Value::String(s)) => clean_text(s, MAX_TEXT, "text")?,
        Some(_) => return Err("text must be a string".into()),
        None => return Err("text is required".into()),
    };
    let real = match args.get("real") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("real must be true or false".into()),
    };
    Ok(RunArgs { text, real })
}

/// Reads the arguments of `reflex_list_routines`: the app filter.
pub fn list_args(args: &Map<String, Value>) -> Result<Option<String>, String> {
    only_keys(args, &["app"])?;
    match args.get("app") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => clean_text(s, MAX_APP, "app").map(Some),
        Some(_) => Err("app must be a string".into()),
    }
}

/// Reads the arguments of `reflex_stop`: none.
pub fn stop_args(args: &Map<String, Value>) -> Result<(), String> {
    only_keys(args, &[])
}

fn only_keys(args: &Map<String, Value>, known: &[&str]) -> Result<(), String> {
    match args.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("unknown argument: {}", short(k, 40))),
        None => Ok(()),
    }
}

/// At most `n` characters of `s`, with "…" when cut.
pub fn short(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// How a request ended, as the first line of the result says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Real input reached the goal.
    Done,
    /// Dry run: what would happen was shown, nothing was sent.
    DryRun,
    /// Reflex answered in words; nothing ran.
    Replied,
    /// A step needed a yes; it was declined.
    NeedsConfirmation,
    /// Reflex asked a question for a missing detail; nothing ran.
    NeedsSlot,
    /// The request failed.
    Failed,
    /// It was stopped.
    Stopped,
    /// The engine dropped it ("never mind", nothing heard).
    Dropped,
    /// Refused before anything was sent.
    Refused,
    /// No end came in time; a stop was sent.
    Timeout,
    /// The engine could not be started or went away.
    EngineError,
}

impl Outcome {
    /// Its name on the first line.
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::DryRun => "dry_run",
            Outcome::Replied => "replied",
            Outcome::NeedsConfirmation => "needs_confirmation",
            Outcome::NeedsSlot => "needs_slot",
            Outcome::Failed => "failed",
            Outcome::Stopped => "stopped",
            Outcome::Dropped => "dropped",
            Outcome::Refused => "refused",
            Outcome::Timeout => "timeout",
            Outcome::EngineError => "engine_error",
        }
    }

    /// True for the kinds reported with `isError`.
    pub fn is_error(self) -> bool {
        matches!(
            self,
            Outcome::Failed | Outcome::Refused | Outcome::Timeout | Outcome::EngineError
        )
    }
}

/// What one request came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The kind.
    pub outcome: Outcome,
    /// Real input was on for it.
    pub real: bool,
    /// The status line or the reason, when there is one.
    pub line: Option<String>,
    /// The intended outcomes.
    pub intended: Vec<String>,
    /// The steps ("would ..." in dry run).
    pub steps: Vec<String>,
    /// Answers from Reflex.
    pub replies: Vec<String>,
    /// The question asked.
    pub question: Option<String>,
    /// The prompt declined: its description and reasons.
    pub declined: Option<(String, Vec<String>)>,
    /// Notices and engine errors.
    pub notices: Vec<String>,
}

impl Report {
    /// An empty report of this kind.
    pub fn new(outcome: Outcome, real: bool) -> Report {
        Report {
            outcome,
            real,
            line: None,
            intended: Vec::new(),
            steps: Vec::new(),
            replies: Vec::new(),
            question: None,
            declined: None,
            notices: Vec::new(),
        }
    }

    /// A report that is only a line.
    pub fn with_line(outcome: Outcome, real: bool, line: impl Into<String>) -> Report {
        Report {
            line: Some(line.into()),
            ..Report::new(outcome, real)
        }
    }

    /// The plain text of the tool result.
    pub fn text(&self) -> String {
        let mut t = format!("outcome: {}\n", self.outcome.name());
        t.push_str(match self.real {
            true => "mode: real input\n",
            false => "mode: dry run (nothing was sent)\n",
        });
        if let Some((desc, reasons)) = &self.declined {
            t.push_str("needs confirmation at the keyboard: ");
            t.push_str(desc);
            if !reasons.is_empty() {
                t.push_str(&format!(" ({})", reasons.join("; ")));
            }
            t.push('\n');
            t.push_str(
                "The step was declined: an MCP caller cannot confirm a risky step. \
                 Ask the user to run this request in Reflex themselves.\n",
            );
            if self.real && !self.steps.is_empty() {
                t.push_str("Steps before it may have run (listed below).\n");
            }
        }
        if let Some(q) = &self.question {
            t.push_str(&format!("question: {q}\n"));
            t.push_str("Answer with reflex_run and the missing detail as its text.\n");
        }
        for i in &self.intended {
            t.push_str(&format!("intended: {i}\n"));
        }
        if !self.steps.is_empty() {
            t.push_str("steps:\n");
            for s in &self.steps {
                t.push_str(&format!("- {s}\n"));
            }
        }
        for r in &self.replies {
            t.push_str(&format!("reply: {r}\n"));
        }
        for n in &self.notices {
            t.push_str(&format!("notice: {n}\n"));
        }
        if let Some(l) = self.line.as_ref().filter(|l| !l.is_empty()) {
            t.push_str(&format!("line: {l}\n"));
        }
        t
    }
}

/// How long the parts of a run may take.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The whole request.
    pub request: Duration,
    /// A mode change to be answered.
    pub mode: Duration,
    /// The end after a stop was sent.
    pub after_stop: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            request: Duration::from_secs(120),
            mode: Duration::from_secs(5),
            after_stop: Duration::from_secs(5),
        }
    }
}

/// Waits for the engine's `hello` and checks it: protocol 1, dry run.
pub fn await_hello(engine: &dyn Engine, wait: Duration) -> Result<(), String> {
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match engine.recv(left) {
            Event::Msg(m) if kind(&m) == "error" => {
                return Err(format!("the engine refused: {}", str_of(&m, "message")))
            }
            Event::Msg(m) if kind(&m) == "hello" => {
                let protocol = m.get("protocol").and_then(Value::as_u64);
                if protocol != Some(1) {
                    return Err(format!(
                        "the engine speaks protocol {}, this server knows 1",
                        protocol.map_or_else(|| "?".into(), |p| p.to_string())
                    ));
                }
                if str_of(&m, "mode") != "dry_run" {
                    return Err("the engine did not start in dry run".into());
                }
                return Ok(());
            }
            Event::Msg(_) => continue,
            Event::Timeout => return Err("the engine did not say hello in time".into()),
            Event::Closed(why) => return Err(why),
        }
    }
}

fn strings(m: &Value, key: &str) -> Vec<String> {
    m.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn kind(m: &Value) -> &str {
    str_of(m, "type")
}

fn str_of<'a>(m: &'a Value, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The result of a run, and whether the engine should be dropped (it went
/// away, or could not be put back in dry run).
pub struct RunResult {
    /// What it came to.
    pub report: Report,
    /// Drop this engine: start a new one next time.
    pub drop_engine: bool,
}

/// Runs one request. `real` was already allowed by the caller.
pub fn run(engine: &dyn Engine, args: &RunArgs, limits: Limits) -> RunResult {
    let real = args.real;
    let mut report = Report::new(Outcome::Failed, real);
    if engine.via_socket() {
        // The running engine: real input is asked for with the request; the
        // engine decides (dry run unless it allows it), and its mode is
        // never changed from here.
        let mut msg = json!({"type": "typed", "text": args.text});
        if real {
            msg["real"] = Value::Bool(true);
        }
        let drop_engine = match engine.send(&msg) {
            Err(e) => {
                report.outcome = Outcome::EngineError;
                report.line = Some(e);
                true
            }
            Ok(()) => follow(engine, limits, &mut report),
        };
        return RunResult {
            report,
            drop_engine,
        };
    }
    if real {
        if let Err(e) = set_mode(engine, "real", limits.mode, &mut report) {
            // Never leave it half switched.
            let back = set_mode(engine, "dry_run", limits.mode, &mut report).is_ok();
            let mut r = Report::with_line(Outcome::EngineError, false, e);
            r.notices = report.notices;
            return RunResult {
                report: r,
                drop_engine: !back,
            };
        }
    }
    let mut drop_engine = false;
    if let Err(e) = engine.send(&json!({"type": "typed", "text": args.text})) {
        report.outcome = Outcome::EngineError;
        report.line = Some(e);
        drop_engine = true;
    } else {
        drop_engine |= follow(engine, limits, &mut report);
    }
    if real && !drop_engine {
        let mut sink = Report::new(Outcome::Done, false);
        if let Err(e) = set_mode(engine, "dry_run", limits.mode, &mut sink) {
            report
                .notices
                .push(format!("could not set the engine back to dry run: {e}"));
            drop_engine = true;
        }
    }
    RunResult {
        report,
        drop_engine,
    }
}

/// Sends `set_mode` and waits for the engine's `mode` saying it.
fn set_mode(engine: &dyn Engine, mode: &str, wait: Duration, r: &mut Report) -> Result<(), String> {
    engine.send(&json!({"type": "set_mode", "mode": mode}))?;
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match engine.recv(left) {
            Event::Msg(m) if kind(&m) == "mode" && str_of(&m, "mode") == mode => return Ok(()),
            Event::Msg(m) if kind(&m) == "mode" => {
                return Err(format!("the engine stayed in {}", str_of(&m, "mode")))
            }
            Event::Msg(m) if kind(&m) == "notice" => r.notices.push(str_of(&m, "text").into()),
            Event::Msg(m) if kind(&m) == "error" => {
                return Err(format!("the engine refused: {}", str_of(&m, "message")))
            }
            Event::Msg(_) => {}
            Event::Timeout => return Err(format!("no answer to set_mode {mode}")),
            Event::Closed(why) => return Err(why),
        }
    }
}

/// Reads the engine's messages until the request ends. True when the
/// engine went away.
fn follow(engine: &dyn Engine, limits: Limits, r: &mut Report) -> bool {
    let mut deadline = Instant::now() + limits.request;
    let mut stop_sent = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let m = match engine.recv(left) {
            Event::Msg(m) => m,
            Event::Timeout if !stop_sent => {
                // Too long: stop it, and give it a moment to say so.
                let _ = engine.send(&json!({"type": "cancel"}));
                stop_sent = true;
                deadline = Instant::now() + limits.after_stop;
                continue;
            }
            Event::Timeout => {
                r.outcome = Outcome::Timeout;
                r.line = Some("the request did not end in time; a stop was sent".into());
                return false;
            }
            Event::Closed(why) => {
                r.outcome = Outcome::EngineError;
                r.line = Some(why);
                return true;
            }
        };
        match kind(&m) {
            "intended" => r.intended.push(str_of(&m, "text").into()),
            "step" => r.steps.push(str_of(&m, "text").into()),
            "notice" => r.notices.push(str_of(&m, "text").into()),
            "reply" => r.replies.push(str_of(&m, "text").into()),
            "ask" => r.question = Some(str_of(&m, "text").into()),
            "error" => r
                .notices
                .push(format!("engine error: {}", str_of(&m, "message"))),
            // The running engine declined it itself (a request from its
            // socket is never confirmed).
            "confirm_declined" => {
                r.declined = Some((str_of(&m, "description").into(), strings(&m, "reasons")));
            }
            "refused" => {
                r.outcome = Outcome::Refused;
                r.line = Some(str_of(&m, "message").into());
                return false;
            }
            "replaced" => {
                r.outcome = Outcome::Stopped;
                r.line = Some(str_of(&m, "message").into());
                return false;
            }
            "confirm" => {
                // Never a yes from here: decline at once.
                if let Some(id) = m.get("id").and_then(Value::as_u64) {
                    let _ = engine.send(&json!({"type": "confirm", "id": id, "yes": false}));
                }
                r.declined = Some((str_of(&m, "description").into(), strings(&m, "reasons")));
            }
            "bye" => {
                r.outcome = Outcome::EngineError;
                r.line = Some("the engine quit".into());
                return true;
            }
            "status" => {
                let line = str_of(&m, "line");
                let reason = m.get("reason").and_then(Value::as_str);
                let end = match str_of(&m, "state") {
                    "done" if m.get("dry_run") == Some(&Value::Bool(true)) => Outcome::DryRun,
                    "done" if !r.replies.is_empty() && r.steps.is_empty() => Outcome::Replied,
                    "done" => Outcome::Done,
                    "failed" => Outcome::Failed,
                    "stopped" => Outcome::Stopped,
                    "idle" => Outcome::Dropped,
                    _ => continue,
                };
                r.outcome = if r.declined.is_some() {
                    Outcome::NeedsConfirmation
                } else if r.question.is_some() && end == Outcome::Failed {
                    Outcome::NeedsSlot
                } else if stop_sent && end == Outcome::Stopped {
                    Outcome::Timeout
                } else {
                    end
                };
                r.line = match (line.is_empty(), reason) {
                    (false, _) => Some(line.into()),
                    (true, Some(why)) => Some(why.into()),
                    (true, None) => None,
                };
                return false;
            }
            _ => {}
        }
    }
}

/// The text of `reflex_list_routines`.
pub fn routines_text(list: &RoutineList, app: Option<&str>) -> String {
    let needle = app.map(str::to_lowercase);
    let hits: Vec<_> = list
        .routines
        .iter()
        .filter(|r| match &needle {
            None => true,
            Some(n) => r.id.to_lowercase().contains(n) || r.trigger.to_lowercase().contains(n),
        })
        .collect();
    let mut t = match app {
        Some(a) => format!("{} routines matching \"{a}\"\n", hits.len()),
        None => format!("{} routines\n", hits.len()),
    };
    for r in hits.iter().take(MAX_ROUTINES) {
        t.push_str(&format!("- {} [{}]", r.id, r.status));
        if !r.trigger.is_empty() {
            t.push_str(&format!(": \"{}\"", r.trigger));
        }
        if !r.first_step.is_empty() {
            t.push_str(&format!(" -> {}", r.first_step));
        }
        t.push('\n');
    }
    if hits.len() > MAX_ROUTINES {
        t.push_str(&format!(
            "... and {} more (give app to narrow)\n",
            hits.len() - MAX_ROUTINES
        ));
    }
    if app.is_none() {
        for n in &list.notes {
            t.push_str(&format!("{n}\n"));
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_checked() {
        assert_eq!(
            clean_text("  open\tnotes\n ", 100, "text").unwrap(),
            "open notes"
        );
        assert!(clean_text("", 100, "text").is_err());
        assert!(clean_text("   ", 100, "text").is_err());
        assert!(clean_text("a\u{0007}b", 100, "text").is_err());
        assert!(clean_text("a\u{202e}b", 100, "text").is_err());
        assert!(clean_text(&"x".repeat(101), 100, "text").is_err());
        assert_eq!(short("abcdef", 3), "abc…");
    }

    #[test]
    fn run_args_are_strict() {
        let m = |v: Value| v.as_object().unwrap().clone();
        assert!(run_args(&m(json!({"text": "open notes"}))).is_ok());
        assert!(run_args(&m(json!({"text": 3}))).is_err());
        assert!(run_args(&m(json!({}))).is_err());
        assert!(run_args(&m(json!({"text": "x", "real": "yes"}))).is_err());
        assert!(run_args(&m(json!({"text": "x", "sudo": true}))).is_err());
        assert_eq!(list_args(&m(json!({"app": " "}))).unwrap(), None);
        assert!(list_args(&m(json!({"app": 1}))).is_err());
    }
}
