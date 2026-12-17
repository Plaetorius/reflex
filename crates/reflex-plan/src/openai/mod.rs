//! Any OpenAI-compatible chat-completions server, for the text backend:
//! LM Studio, Ollama, llama.cpp's server or a compatible cloud.
//!
//! This module holds the parts that need no network and are always
//! compiled, so the default tests cover them:
//!
//! - [`OpenAiConfig`]: base URL, model, output mode, prices, and the check
//!   that a key never goes to a plain-HTTP host other than this machine;
//! - [`ChatConversation`]: the history and the JSON body of one streamed
//!   `POST {base}/chat/completions`;
//! - [`ChatFold`]: the streamed chunks to output text. In
//!   [`OutputMode::Tools`] each call of the one function, [`LINE_TOOL`],
//!   becomes one output line, so both modes feed the same line parser and
//!   validator as every other provider;
//! - [`chat_http_error`] and [`chat_stream_error`]: errors whose message
//!   never holds request text, the server's own message or a key.
//!
//! The HTTP transport (`OpenAiProvider`) is behind the off-by-default cargo
//! feature `openai`.
//!
//! Spend: a server on the loopback interface ([`OpenAiConfig::is_local`])
//! costs nothing and is never checked against or recorded in the spend
//! guard. Any other server needs a [`PriceCard`] (the check refuses a cloud
//! server without one), and every turn then goes through the same
//! [`crate::anthropic::SpendGuard`] as Claude, with the same refusals.
//!
//! Wire facts used here: `POST /chat/completions` with `model`, `messages`
//! (`system`, `user`, `assistant`, `tool` roles), `stream: true`,
//! `stream_options.include_usage`, `max_tokens`, `tools` of type
//! `function`; streamed `data:` chunks with `choices[0].delta.content`,
//! `choices[0].delta.tool_calls[{index, id, function{name, arguments}}]`,
//! `choices[0].finish_reason`, a final `usage` chunk
//! (`prompt_tokens`, `completion_tokens`,
//! `prompt_tokens_details.cached_tokens`) and `data: [DONE]`; `GET /models`
//! for the probe; `Authorization: Bearer KEY`.

#[cfg(feature = "openai")]
mod http;

#[cfg(feature = "openai")]
pub use http::OpenAiProvider;

use crate::anthropic::{PriceCard, SseEvent, TurnUsage};
use crate::destinations::{is_loopback_host, url_host};
use reflex_types::{LlmError, SessionConfig};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// The default provider label.
pub const PROVIDER_NAME: &str = "openai-compatible";

/// The name of the one function in [`OutputMode::Tools`].
pub const LINE_TOOL: &str = "emit_line";

/// How the model's plan lines come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputMode {
    /// As newline-delimited JSON text, exactly as the system prompt asks.
    /// Works with every server.
    #[default]
    Lines,
    /// As calls of the function [`LINE_TOOL`], one call per line. For
    /// servers and models with reliable function calling.
    Tools,
}

/// Settings of an OpenAI-compatible provider.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenAiConfig {
    /// A short name for logs and Settings, for example `lm-studio`,
    /// `ollama` or `openai`. Letters, digits, `-`, `_` and `.`.
    pub label: String,
    /// Base URL including the API prefix, for example
    /// `http://localhost:1234/v1` or `https://api.example.com/v1`. Must be
    /// `https://`; plain `http://` only for a loopback host.
    pub base_url: String,
    /// Model id as the server names it.
    pub model: String,
    /// Upper bound on output tokens per call. The session's `max_tokens`
    /// is lowered to this.
    pub max_output_tokens: u32,
    /// How plan lines come back.
    pub output: OutputMode,
    /// The history is cut, oldest messages first, past this many bytes.
    pub max_history_bytes: usize,
    /// Time to open a connection.
    pub connect_timeout: Duration,
    /// Longest wait for any single read of a response. Local models can be
    /// slow to start: this is longer than Claude's default.
    pub read_timeout: Duration,
    /// Prices, in US dollars per million tokens. Required for a server
    /// that is not on this machine; ignored for a local one.
    pub prices: Option<PriceCard>,
    /// The server on the loopback interface is a proxy that forwards to
    /// another machine (for example a gateway to a cloud API): it is then
    /// treated as a cloud server, with prices required, the spend guard
    /// applied and the data listed as leaving the machine. False by
    /// default.
    pub forwards_off_machine: bool,
}

impl OpenAiConfig {
    /// Defaults for a server and model: lines output, no prices.
    pub fn new(label: &str, base_url: &str, model: &str) -> Self {
        OpenAiConfig {
            label: label.to_owned(),
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            max_output_tokens: 1024,
            output: OutputMode::Lines,
            max_history_bytes: 256 * 1024,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(120),
            prices: None,
            forwards_off_machine: false,
        }
    }

    /// True when the base URL's host is this machine's loopback interface
    /// and the server does not forward elsewhere
    /// ([`Self::forwards_off_machine`]): nothing leaves the machine and
    /// nothing is spent.
    pub fn is_local(&self) -> bool {
        !self.forwards_off_machine && url_host(&self.base_url).is_some_and(|h| is_loopback_host(&h))
    }

    /// `base_url` without a trailing slash.
    pub fn base(&self) -> &str {
        self.base_url.trim().trim_end_matches('/')
    }

    /// The provider's name: `label/model`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.label, self.model)
    }

    /// Checks the label, base URL, model id and prices. A key may be sent
    /// to the base URL, so it must be TLS unless it is this machine; a
    /// cloud server must have prices, or the spend guard could not bound
    /// it.
    pub fn check(&self) -> Result<(), LlmError> {
        let label_ok = !self.label.is_empty()
            && self.label.len() <= 40
            && self
                .label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !label_ok {
            return Err(LlmError::Provider(format!(
                "{PROVIDER_NAME}: invalid provider label"
            )));
        }
        let url = self.base();
        let bad = || {
            LlmError::Provider(format!(
                "{}: base URL must be https://host[/path] (http only for a loopback host)",
                self.label
            ))
        };
        let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
        if rest.is_empty()
            || rest.contains(['?', '#', '@'])
            || rest.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(bad());
        }
        let host = url_host(url).ok_or_else(bad)?;
        match scheme {
            "https" => {}
            "http" if is_loopback_host(&host) => {}
            _ => return Err(bad()),
        }
        let model_ok = !self.model.is_empty()
            && self.model.len() <= 200
            && self.model.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':' | '/' | '@' | '+')
            });
        if !model_ok {
            return Err(LlmError::Provider(format!(
                "{}: invalid model id",
                self.label
            )));
        }
        if !self.is_local() && self.prices.is_none() {
            return Err(LlmError::Provider(format!(
                "{}: a server off this machine needs prices, so the spend guard can bound it; \
                 nothing sent",
                self.label
            )));
        }
        Ok(())
    }

    /// The `max_tokens` sent: the session's value, at most
    /// `max_output_tokens`, at least 1.
    pub fn max_tokens(&self, session: &SessionConfig) -> u32 {
        session.max_tokens.min(self.max_output_tokens).max(1)
    }
}

/// The text added to the system prompt in [`OutputMode::Tools`].
pub const TOOLS_NOTE: &str = "\n\nTOOL OUTPUT\nWrite each output line as one call of the function \
     emit_line, with the line's JSON object as its \"line\" argument, in order. Write no other \
     text.\n";

/// The `tools` entry of [`OutputMode::Tools`]: one function whose `line`
/// argument is one plan line ([`crate::wire::line_schema`]).
pub fn line_tool() -> Value {
    let mut line = crate::wire::line_schema();
    if let Some(m) = line.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    json!({
        "type": "function",
        "function": {
            "name": LINE_TOOL,
            "description": "Writes one line of the plan: a goal, a step, a reply, an annotation or done.",
            "parameters": {
                "type": "object",
                "properties": {"line": line},
                "required": ["line"]
            }
        }
    })
}

/// The session's history and the body of the next request. Same rules as
/// [`crate::anthropic::Conversation`]: text sent waits in a pending user
/// message until `commit_user`; user text after a user message joins it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatConversation {
    messages: Vec<Value>,
    pending: Vec<String>,
}

fn role(m: &Value) -> &str {
    m.get("role").and_then(Value::as_str).unwrap_or("")
}

impl ChatConversation {
    /// An empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds user text to the pending message.
    pub fn push_text(&mut self, text: String) {
        self.pending.push(text);
    }

    /// Moves the pending text into the history. False when there was none
    /// and the last message is not a user message.
    pub fn commit_user(&mut self) -> bool {
        let text: String = self.pending.drain(..).collect();
        match self.messages.last_mut() {
            Some(m) if role(m) == "user" => {
                let mut joined = m
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                joined.push_str(&text);
                m["content"] = json!(joined);
                true
            }
            _ if text.is_empty() => false,
            _ => {
                self.messages.push(json!({"role": "user", "content": text}));
                true
            }
        }
    }

    /// Removes the last message when it is a user message: the request
    /// carrying it failed before the model saw it.
    pub fn drop_last_user(&mut self) {
        if self.messages.last().is_some_and(|m| role(m) == "user") {
            self.messages.pop();
        }
    }

    /// Appends the assistant's answer: its text and its tool calls, each
    /// call followed by the `tool` message the API requires before the
    /// next user message. Nothing for an empty answer.
    pub fn push_assistant(&mut self, text: String, tool_calls: Vec<Value>) {
        if text.is_empty() && tool_calls.is_empty() {
            return;
        }
        let mut m = Map::new();
        m.insert("role".into(), json!("assistant"));
        m.insert(
            "content".into(),
            if text.is_empty() {
                Value::Null
            } else {
                json!(text)
            },
        );
        let ids: Vec<String> = tool_calls
            .iter()
            .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        if !tool_calls.is_empty() {
            m.insert("tool_calls".into(), Value::Array(tool_calls));
        }
        self.messages.push(Value::Object(m));
        for id in ids {
            self.messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": "received"
            }));
        }
    }

    /// Number of messages in the history.
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// True when the history is empty.
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Size of the history as JSON, in bytes.
    pub fn bytes(&self) -> usize {
        self.messages.iter().map(|m| m.to_string().len()).sum()
    }

    /// Cuts the oldest messages until the history fits `max_bytes`, keeping
    /// at least the last message and starting on a user message. True when
    /// something was cut.
    pub fn trim(&mut self, max_bytes: usize) -> bool {
        let mut cut = false;
        while self.messages.len() > 1 && self.bytes() > max_bytes {
            self.messages.remove(0);
            cut = true;
            while self.messages.len() > 1 && role(&self.messages[0]) != "user" {
                self.messages.remove(0);
            }
        }
        cut
    }

    /// The JSON body of one streamed request for this history.
    pub fn request_body(&self, cfg: &OpenAiConfig, session: &SessionConfig) -> Value {
        let mut system = session.system.clone();
        if cfg.output == OutputMode::Tools {
            system.push_str(TOOLS_NOTE);
        }
        let mut messages = vec![json!({"role": "system", "content": system})];
        messages.extend(self.messages.iter().cloned());
        let mut body = Map::new();
        body.insert("model".into(), json!(cfg.model));
        body.insert("messages".into(), Value::Array(messages));
        body.insert("max_tokens".into(), json!(cfg.max_tokens(session)));
        body.insert("stream".into(), json!(true));
        body.insert("stream_options".into(), json!({"include_usage": true}));
        if cfg.output == OutputMode::Tools {
            body.insert("tools".into(), json!([line_tool()]));
            body.insert("tool_choice".into(), json!("auto"));
        }
        Value::Object(body)
    }
}

/// What one chunk means for the caller.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatItem {
    /// Output text, in order: content text, or one finished tool call as
    /// one line ending in `\n`.
    Text(String),
    /// The response is complete.
    Done,
}

#[derive(Debug, Clone, Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
    emitted: bool,
}

/// Folds the chunks of one streamed chat completion.
#[derive(Debug, Default)]
pub struct ChatFold {
    text: String,
    calls: BTreeMap<u64, PartialCall>,
    usage: TurnUsage,
    prompt_seen: u64,
    cached_seen: u64,
    completion_seen: u64,
    input_reported: bool,
    output_reported: bool,
    finish_reason: Option<String>,
    done: bool,
}

impl ChatFold {
    /// A fold with nothing received.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one event. `data: [DONE]` completes the response; a chunk
    /// with an `error` object, or data that is not JSON, is an error.
    pub fn apply(&mut self, ev: &SseEvent) -> Result<Vec<ChatItem>, LlmError> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok(Vec::new());
        }
        if data == "[DONE]" {
            return Ok(self.complete());
        }
        let v: Value = serde_json::from_str(data)
            .map_err(|_| LlmError::Provider(format!("{PROVIDER_NAME}: malformed stream chunk")))?;
        if v.get("error").is_some_and(|e| !e.is_null()) {
            return Err(chat_stream_error(&v));
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.merge_usage(u);
        }
        let mut out = Vec::new();
        let Some(choice) = v.pointer("/choices/0") else {
            return Ok(out);
        };
        if let Some(delta) = choice.get("delta") {
            if let Some(t) = delta.get("content").and_then(Value::as_str) {
                if !t.is_empty() {
                    self.text.push_str(t);
                    out.push(ChatItem::Text(t.to_owned()));
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for c in calls {
                    let i = c.get("index").and_then(Value::as_u64).unwrap_or(0);
                    // A call with a higher index starts: every lower one
                    // is complete.
                    out.extend(self.flush_below(i));
                    let call = self.calls.entry(i).or_default();
                    if let Some(id) = c.get("id").and_then(Value::as_str) {
                        call.id = id.to_owned();
                    }
                    if let Some(f) = c.get("function") {
                        if let Some(n) = f.get("name").and_then(Value::as_str) {
                            call.name.push_str(n);
                        }
                        if let Some(a) = f.get("arguments").and_then(Value::as_str) {
                            call.arguments.push_str(a);
                        }
                    }
                }
            }
        }
        if let Some(r) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(r.to_owned());
            out.extend(self.flush_below(u64::MAX));
        }
        Ok(out)
    }

    /// Ends the response: flushes any open tool call. Also what a stream
    /// that ended after a `finish_reason` without `[DONE]` gets.
    pub fn complete(&mut self) -> Vec<ChatItem> {
        let mut out = self.flush_below(u64::MAX);
        if !self.done {
            self.done = true;
            out.push(ChatItem::Done);
        }
        out
    }

    fn flush_below(&mut self, below: u64) -> Vec<ChatItem> {
        let mut out = Vec::new();
        for (_, call) in self.calls.range_mut(..below) {
            if !call.emitted {
                call.emitted = true;
                out.push(ChatItem::Text(tool_line(&call.name, &call.arguments)));
            }
        }
        out
    }

    /// Merges one usage object field by field: a count is updated only
    /// when the chunk has it, and the largest count seen is kept, so a
    /// later chunk that lacks a field never lowers it. A prompt count of 0
    /// is not a report (every request has a prompt): the caller then uses
    /// its estimate.
    fn merge_usage(&mut self, u: &Value) {
        let get = |p: &str| u.pointer(p).and_then(Value::as_u64);
        if let Some(n) = get("/prompt_tokens") {
            self.prompt_seen = self.prompt_seen.max(n);
            self.input_reported |= n > 0;
        }
        if let Some(n) = get("/prompt_tokens_details/cached_tokens") {
            self.cached_seen = self.cached_seen.max(n);
        }
        if let Some(n) = get("/completion_tokens") {
            self.completion_seen = self.completion_seen.max(n);
            self.output_reported = true;
        }
        let (prompt, cached) = (self.prompt_seen, self.cached_seen.min(self.prompt_seen));
        self.usage = TurnUsage {
            input_tokens: prompt - cached,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: cached,
            output_tokens: self.completion_seen,
        };
    }

    /// Whether the stream reported prompt and completion token counts. A
    /// count it never reported must be estimated, high, by the caller.
    pub fn usage_reported(&self) -> (bool, bool) {
        (self.input_reported, self.output_reported)
    }

    /// True once `[DONE]` arrived or [`Self::complete`] was called.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// The `finish_reason`, for example `stop`, `length` or `tool_calls`.
    pub fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    /// The token counts reported so far.
    pub fn usage(&self) -> TurnUsage {
        self.usage
    }

    /// The assistant's text and tool calls, for the history.
    pub fn assistant_message(&self) -> (String, Vec<Value>) {
        let calls = self
            .calls
            .iter()
            .map(|(i, c)| {
                let id = if c.id.is_empty() {
                    format!("call_{i}")
                } else {
                    c.id.clone()
                };
                json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": c.name, "arguments": c.arguments}
                })
            })
            .collect();
        (self.text.clone(), calls)
    }
}

/// One output line from a finished tool call: the `line` argument (an
/// object, or a string holding one), or the arguments themselves when they
/// have no `line`. A call of any other function, or arguments that are not
/// JSON, give a line the parser refuses, so the model is told and the
/// invalid-line cap applies. Always one line, ending in `\n`.
fn tool_line(name: &str, arguments: &str) -> String {
    if name != LINE_TOOL {
        return "{\"unknown_function\": true}\n".to_owned();
    }
    let mut line = match serde_json::from_str::<Value>(arguments) {
        Ok(v) => match v.get("line") {
            Some(Value::String(s)) => s.replace(['\n', '\r'], " "),
            Some(inner) => inner.to_string(),
            None => v.to_string(),
        },
        Err(_) => arguments.replace(['\n', '\r'], " "),
    };
    line.push('\n');
    line
}

/// Keeps only characters safe for an error message.
fn safe_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(64)
        .collect()
}

/// The error of an error object inside a stream. Only its type or code is
/// kept, never its message.
pub fn chat_stream_error(v: &Value) -> LlmError {
    let kind = v
        .pointer("/error/type")
        .or_else(|| v.pointer("/error/code"))
        .map(|k| match k {
            Value::String(s) => safe_name(s),
            other => safe_name(&other.to_string()),
        })
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "unknown".into());
    LlmError::Provider(format!("{PROVIDER_NAME}: stream error {kind}"))
}

/// The error for a non-success HTTP status. Holds the status, the error
/// type or code and, on a 429 or 503, the `retry-after` seconds; never the
/// server's message, which can quote the request.
pub fn chat_http_error(status: u16, body: &[u8], retry_after: Option<&str>) -> LlmError {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let kind = v
        .pointer("/error/type")
        .or_else(|| v.pointer("/error/code"))
        .and_then(|k| match k {
            Value::String(s) => Some(safe_name(s)),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "unknown".into());
    let what = match status {
        400 => "request refused (bad request)",
        401 => "the API key was refused or is missing",
        403 => "the key is not allowed to do this",
        404 => "model or endpoint not found; check the base URL and model",
        413 => "request too large",
        429 => "rate limited or spend limit reached",
        500..=599 => "the server failed",
        _ => "request refused",
    };
    let mut msg = format!("{PROVIDER_NAME}: {what} (HTTP {status} {kind})");
    if let Some(secs) = retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
        msg.push_str(&format!("; retry after {secs} s"));
    }
    LlmError::Provider(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(data: &str) -> SseEvent {
        SseEvent {
            event: String::new(),
            data: data.to_owned(),
        }
    }

    #[test]
    fn tool_calls_become_one_line_each_in_order() {
        let mut f = ChatFold::new();
        let mut out = Vec::new();
        for d in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"emit_line","arguments":"{\"line\": {\"goal\""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":": \"focused(id=x)\"}}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"emit_line","arguments":"{\"line\": \"{\\\"done\\\": true}\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":40}}}"#,
            "[DONE]",
        ] {
            out.extend(f.apply(&ev(d)).unwrap());
        }
        assert_eq!(
            out,
            vec![
                ChatItem::Text("{\"goal\":\"focused(id=x)\"}\n".into()),
                ChatItem::Text("{\"done\": true}\n".into()),
                ChatItem::Done
            ]
        );
        assert_eq!(f.usage().input_tokens, 60);
        assert_eq!(f.usage().cache_read_input_tokens, 40);
        assert_eq!(f.usage().output_tokens, 7);
        let (_, calls) = f.assistant_message();
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn usage_merges_per_field_and_a_zero_prompt_is_not_a_report() {
        let mut f = ChatFold::new();
        for d in [
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":40}}}"#,
            // A later chunk without the prompt count, and a lower output.
            r#"{"choices":[],"usage":{"completion_tokens":3}}"#,
        ] {
            f.apply(&ev(d)).unwrap();
        }
        assert_eq!(f.usage().input_tokens, 60);
        assert_eq!(f.usage().cache_read_input_tokens, 40);
        assert_eq!(f.usage().output_tokens, 7);
        assert_eq!(f.usage_reported(), (true, true));

        let mut f = ChatFold::new();
        f.apply(&ev(r#"{"choices":[],"usage":{"prompt_tokens":0}}"#))
            .unwrap();
        assert_eq!(f.usage_reported(), (false, false));
    }

    #[test]
    fn another_function_or_bad_arguments_give_an_invalid_line() {
        assert_eq!(tool_line("rm_rf", "{}"), "{\"unknown_function\": true}\n");
        assert_eq!(tool_line(LINE_TOOL, "not\njson"), "not json\n");
        assert_eq!(
            tool_line(LINE_TOOL, "{\"done\": true}"),
            "{\"done\":true}\n"
        );
    }

    #[test]
    fn config_check_guards_the_key_and_the_spend() {
        let local = OpenAiConfig::new("lm-studio", "http://localhost:1234/v1", "qwen2.5:7b");
        assert!(local.is_local());
        local.check().unwrap();
        let mut cloud = OpenAiConfig::new("openai", "https://api.example.com/v1", "m");
        assert!(!cloud.is_local());
        assert!(cloud.check().is_err(), "a cloud server without prices");
        cloud.prices = crate::anthropic::PriceCard::listed("claude-haiku-5-5");
        cloud.check().unwrap();
        for bad in [
            "http://api.example.com/v1",
            "ftp://localhost/v1",
            "https://user@host/v1",
            "https://host/v1?x=1",
            "https://",
        ] {
            let mut c = cloud.clone();
            c.base_url = bad.into();
            assert!(c.check().is_err(), "{bad}");
        }
        let mut c = local.clone();
        c.model = "bad model".into();
        assert!(c.check().is_err());
        c.model = "m".into();
        c.label = "bad label".into();
        assert!(c.check().is_err());
    }

    #[test]
    fn errors_never_hold_the_servers_message() {
        let e = chat_http_error(
            401,
            br#"{"error":{"message":"key sk-secret is wrong","type":"invalid_request_error"}}"#,
            None,
        );
        assert!(!e.to_string().contains("sk-secret"));
        assert!(e.to_string().contains("401"));
        let e =
            chat_stream_error(&json!({"error": {"message": "quote of the request", "code": 500}}));
        assert!(!e.to_string().contains("quote"));
    }

    #[test]
    fn history_keeps_roles_valid_after_tool_calls() {
        let mut c = ChatConversation::new();
        c.push_text("hello".into());
        assert!(c.commit_user());
        c.push_assistant(
            String::new(),
            vec![json!({"id": "x", "type": "function", "function": {"name": LINE_TOOL, "arguments": "{}"}})],
        );
        c.push_text("[feedback] ok".into());
        assert!(c.commit_user());
        let mut cfg = OpenAiConfig::new("t", "http://127.0.0.1:9/v1", "m");
        cfg.output = OutputMode::Tools;
        let session = SessionConfig {
            system: "SYS".into(),
            max_tokens: 5000,
            json_schema: None,
        };
        let body = c.request_body(&cfg, &session);
        let roles: Vec<&str> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["tools"][0]["function"]["name"], LINE_TOOL);
        assert!(body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("emit_line"));
    }
}
