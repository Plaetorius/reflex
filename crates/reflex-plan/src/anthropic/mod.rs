//! Claude over the Anthropic Messages API, for the text backend.
//!
//! This module holds the parts that need no network and are always
//! compiled, so the default tests cover them on hand-written fixtures:
//!
//! - [`AnthropicConfig`] and the listed prices ([`PriceCard`]);
//! - [`Conversation`]: the session's message history and the JSON body of
//!   one streamed request ([`Conversation::request_body`]);
//! - [`SseDecoder`]: bytes of a server-sent event stream to [`SseEvent`]s;
//! - [`StreamFold`]: events to text deltas, the assistant message to keep
//!   in the history, the stop reason and the token usage;
//! - [`http_error`] and [`stream_error`]: API errors to [`LlmError`] with a
//!   message that never holds request text or a key.
//!
//! The HTTP transport ([`AnthropicProvider`]) is behind the off-by-default
//! cargo feature `anthropic`. A default build has no network code path.
//!
//! API facts used here were checked on 2026-12-15 against the official
//! documentation: endpoint `POST /v1/messages`, headers `x-api-key`,
//! `anthropic-version: 2026-10-21` and `content-type: application/json`,
//! `"stream": true` with the events `message_start`,
//! `content_block_start`, `content_block_delta` (`text_delta`,
//! `thinking_delta`, `signature_delta`), `content_block_stop`,
//! `message_delta` (cumulative usage), `message_stop`, `ping` and `error`,
//! and unknown events to be ignored; `cache_control` on a system text block
//! and at the top level; a 512-token minimum cacheable prefix for
//! `claude-haiku-5-5`; the error body `{"type":"error","error":{"type",
//! "message"},"request_id"}`; the `retry-after` header on a 429.

mod budget;
#[cfg(feature = "anthropic")]
mod http;

pub use budget::{
    ledger_line, worst_case_cost, year_month, BudgetLimits, BudgetRefusal, BudgetWarning, Period,
    PlanningTurn, SpendGuard, SpendRecord, SpendReport, LEDGER_FILE, PLANNING_QUIET_MS,
};

#[cfg(feature = "anthropic")]
pub use http::{
    default_key_source, generate_spoken_forms, AnthropicProvider, AnthropicSession, TurnTiming,
};

use reflex_types::{LlmError, LlmUsage, SessionConfig};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// Provider name: the Keychain account and the `LlmError::NoKey` name.
pub const PROVIDER_NAME: &str = "anthropic";

/// The default model: the one the models overview lists as fastest
/// ("Comparative latency: Fastest", checked 2026-12-15).
pub const DEFAULT_MODEL: &str = "claude-haiku-5-5";

/// The API version sent in `anthropic-version`.
pub const API_VERSION: &str = "2026-10-21";

/// The API's base URL.
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// Environment variable read when the Keychain has no key.
pub const KEY_ENV_VAR: &str = "ANTHROPIC_API_KEY";

/// How much the model reasons before it answers (`output_config.effort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    /// Least thinking; the model may skip it on simple requests.
    Low,
    /// The API default for `claude-haiku-5-5`.
    Medium,
    /// More thinking, more latency.
    High,
}

impl Effort {
    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

/// The `thinking` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    /// Field left out: the model's default (adaptive on `claude-haiku-5-5`).
    Default,
    /// `{"type": "disabled"}`. Accepted by `claude-haiku-5-5` at effort
    /// low, medium and high; rejected by some other models.
    Disabled,
}

/// Prices of one rate card, in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    /// Input tokens neither read from nor written to the cache.
    pub input: f64,
    /// Input tokens written to the 5-minute cache.
    pub cache_write: f64,
    /// Input tokens read from the cache.
    pub cache_read: f64,
    /// Output tokens, thinking included.
    pub output: f64,
}

/// A model's prices: one card, or two chosen by prompt length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriceCard {
    /// Prices for a prompt of at most `long_above` tokens.
    pub normal: Prices,
    /// Prices for a longer prompt, and the threshold.
    pub long: Option<(u64, Prices)>,
}

impl PriceCard {
    /// The provider's listed prices for a model, as read on
    /// <https://platform.claude.com/docs/en/about-claude/pricing> on
    /// 2026-12-15. Listed prices, not measurements; `None` for a model not
    /// copied here.
    pub fn listed(model: &str) -> Option<PriceCard> {
        match model {
            "claude-haiku-5-5" => Some(PriceCard {
                normal: Prices {
                    input: 0.10,
                    cache_write: 0.125,
                    cache_read: 0.01,
                    output: 0.50,
                },
                long: Some((
                    100_000,
                    Prices {
                        input: 0.50,
                        cache_write: 0.625,
                        cache_read: 0.05,
                        output: 2.50,
                    },
                )),
            }),
            "claude-sonnet-5-5" => Some(PriceCard {
                normal: Prices {
                    input: 2.0,
                    cache_write: 2.50,
                    cache_read: 0.10,
                    output: 10.0,
                },
                long: None,
            }),
            "claude-opus-5-5" => Some(PriceCard {
                normal: Prices {
                    input: 4.0,
                    cache_write: 5.0,
                    cache_read: 0.20,
                    output: 20.0,
                },
                long: None,
            }),
            _ => None,
        }
    }

    /// The cost of one request at these prices.
    pub fn cost(&self, u: &TurnUsage) -> f64 {
        let p = match self.long {
            Some((above, long)) if u.prompt_tokens() > above => long,
            _ => self.normal,
        };
        let m = 1_000_000.0;
        (u.input_tokens as f64 * p.input
            + u.cache_creation_input_tokens as f64 * p.cache_write
            + u.cache_read_input_tokens as f64 * p.cache_read
            + u.output_tokens as f64 * p.output)
            / m
    }
}

/// Settings of the Anthropic provider.
#[derive(Debug, Clone, PartialEq)]
pub struct AnthropicConfig {
    /// Model id, for example [`DEFAULT_MODEL`].
    pub model: String,
    /// Base URL. Must be `https://`; plain `http://` is accepted only for a
    /// loopback host, for tests.
    pub base_url: String,
    /// Upper bound on output tokens per call, thinking included. The
    /// session's `max_tokens` is lowered to this. A plan is a few short
    /// lines, so this is small.
    pub max_output_tokens: u32,
    /// `output_config.effort`; `None` leaves the model's default.
    pub effort: Option<Effort>,
    /// The `thinking` setting.
    pub thinking: Thinking,
    /// Marks the system prompt as a cache breakpoint.
    pub cache_system: bool,
    /// Top-level automatic caching: the conversation so far (app map,
    /// tree, earlier turns) is cached for the next turn.
    pub cache_conversation: bool,
    /// The history is cut, oldest messages first, when its JSON grows past
    /// this many bytes. A cut makes the next request miss the cache.
    pub max_history_bytes: usize,
    /// Time to open a connection.
    pub connect_timeout: Duration,
    /// Longest wait for any single read of a response.
    pub read_timeout: Duration,
    /// Prices used for `LlmUsage::cost_usd`; `None` leaves it unset.
    pub prices: Option<PriceCard>,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        AnthropicConfig::for_model(DEFAULT_MODEL)
    }
}

impl AnthropicConfig {
    /// Defaults for a model, with its listed prices when known.
    pub fn for_model(model: &str) -> Self {
        AnthropicConfig {
            model: model.to_owned(),
            base_url: DEFAULT_BASE_URL.to_owned(),
            max_output_tokens: 1024,
            effort: Some(Effort::Low),
            thinking: Thinking::Disabled,
            cache_system: true,
            cache_conversation: true,
            max_history_bytes: 256 * 1024,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(60),
            prices: PriceCard::listed(model),
        }
    }

    /// [`Self::for_model`] with the planner's thinking setting
    /// ([`crate::PlannerConfig::thinking`]). The output cap stays the
    /// planner's `max_tokens` (the session's value is lowered to
    /// [`Self::max_output_tokens`]); a turn cut at it is reported, never
    /// taken silently.
    pub fn for_planner(model: &str, planner: &crate::PlannerConfig) -> Self {
        let mut cfg = AnthropicConfig::for_model(model);
        cfg.thinking = match planner.thinking {
            crate::ModelThinking::Off => Thinking::Disabled,
            crate::ModelThinking::ModelDefault => Thinking::Default,
        };
        cfg
    }

    /// Checks the base URL and model id. The key is sent to the base URL,
    /// so it must be TLS unless it is this machine.
    pub fn check(&self) -> Result<(), LlmError> {
        let url = self.base_url.trim_end_matches('/');
        let ok = if let Some(rest) = url.strip_prefix("https://") {
            !rest.is_empty() && !rest.contains(['/', '?', '#', '@'])
        } else if let Some(rest) = url.strip_prefix("http://") {
            let host = rest.rsplit_once(':').map_or(rest, |(h, _)| h);
            matches!(host, "127.0.0.1" | "localhost" | "[::1]") && !rest.contains(['/', '@'])
        } else {
            false
        };
        if !ok {
            return Err(LlmError::Provider(
                "anthropic: base URL must be https://host (http only for a loopback host)".into(),
            ));
        }
        let model_ok = !self.model.is_empty()
            && self.model.len() <= 100
            && self
                .model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
        if !model_ok {
            return Err(LlmError::Provider("anthropic: invalid model id".into()));
        }
        Ok(())
    }

    /// The `max_tokens` sent: the session's value, at most
    /// `max_output_tokens`, at least 1.
    pub fn max_tokens(&self, session: &SessionConfig) -> u32 {
        session.max_tokens.min(self.max_output_tokens).max(1)
    }

    /// `base_url` without a trailing slash.
    pub fn base(&self) -> &str {
        self.base_url.trim_end_matches('/')
    }
}

/// Token counts of one request, as the API reported them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnUsage {
    /// Input tokens after the last cache breakpoint.
    pub input_tokens: u64,
    /// Input tokens written to the cache.
    pub cache_creation_input_tokens: u64,
    /// Input tokens read from the cache.
    pub cache_read_input_tokens: u64,
    /// Output tokens, thinking included.
    pub output_tokens: u64,
}

impl TurnUsage {
    /// Every input token of the request: what the price threshold counts.
    pub fn prompt_tokens(&self) -> u64 {
        self.input_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
    }

    /// As an [`LlmUsage`] of one call.
    pub fn to_llm_usage(&self, prices: Option<&PriceCard>) -> LlmUsage {
        LlmUsage {
            calls: 1,
            tokens_in: self.prompt_tokens(),
            tokens_out: self.output_tokens,
            cost_usd: prices.map(|p| p.cost(self)),
        }
    }

    fn merge(&mut self, usage: &Value) {
        let get = |k: &str| usage.get(k).and_then(Value::as_u64);
        if let Some(v) = get("input_tokens") {
            self.input_tokens = v;
        }
        if let Some(v) = get("cache_creation_input_tokens") {
            self.cache_creation_input_tokens = v;
        }
        if let Some(v) = get("cache_read_input_tokens") {
            self.cache_read_input_tokens = v;
        }
        if let Some(v) = get("output_tokens") {
            self.output_tokens = v;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Message {
    user: bool,
    content: Vec<Value>,
}

impl Message {
    fn to_json(&self) -> Value {
        json!({
            "role": if self.user { "user" } else { "assistant" },
            "content": self.content,
        })
    }
}

/// The session's history and the body of the next request.
///
/// Text sent with `send` waits in a pending user message; `commit` closes
/// it. The assistant's answer is appended when its turn ends. Roles stay
/// alternating: user text that follows a user message (after a turn that
/// produced nothing) joins that message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversation {
    messages: Vec<Message>,
    pending: Vec<String>,
}

impl Conversation {
    /// An empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds user text to the pending message.
    pub fn push_text(&mut self, text: String) {
        self.pending.push(text);
    }

    /// True when user text waits to be committed.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Moves the pending text into the history. False when there was none
    /// and the last message is not a user message: there is nothing to
    /// answer.
    pub fn commit_user(&mut self) -> bool {
        let blocks: Vec<Value> = self
            .pending
            .drain(..)
            .map(|t| json!({"type": "text", "text": t}))
            .collect();
        match self.messages.last_mut() {
            Some(m) if m.user => {
                m.content.extend(blocks);
                true
            }
            _ if blocks.is_empty() => false,
            _ => {
                self.messages.push(Message {
                    user: true,
                    content: blocks,
                });
                true
            }
        }
    }

    /// Removes the last message when it is a user message: the request
    /// carrying it failed before the model saw it.
    pub fn drop_last_user(&mut self) {
        if self.messages.last().is_some_and(|m| m.user) {
            self.messages.pop();
        }
    }

    /// Appends the assistant's content blocks. Nothing is appended for an
    /// empty answer, so roles stay alternating.
    pub fn push_assistant(&mut self, blocks: Vec<Value>) {
        if !blocks.is_empty() {
            self.messages.push(Message {
                user: false,
                content: blocks,
            });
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
        self.messages
            .iter()
            .map(|m| m.to_json().to_string().len())
            .sum()
    }

    /// Cuts the oldest messages until the history fits `max_bytes`, keeping
    /// at least the last message and starting on a user message. When
    /// anything is cut, thinking blocks are removed from what is left: a
    /// thinking block is bound to the history it was produced with. True
    /// when something was cut.
    pub fn trim(&mut self, max_bytes: usize) -> bool {
        let mut cut = false;
        while self.messages.len() > 1 && self.bytes() > max_bytes {
            self.messages.remove(0);
            cut = true;
            while self.messages.len() > 1 && !self.messages[0].user {
                self.messages.remove(0);
            }
        }
        if cut {
            for m in self.messages.iter_mut().filter(|m| !m.user) {
                m.content.retain(|b| {
                    !matches!(
                        b.get("type").and_then(Value::as_str),
                        Some("thinking" | "redacted_thinking")
                    )
                });
            }
            self.messages.retain(|m| !m.content.is_empty());
        }
        cut
    }

    /// The JSON body of one streamed request for this history.
    pub fn request_body(&self, cfg: &AnthropicConfig, session: &SessionConfig) -> Value {
        let mut system = json!({"type": "text", "text": session.system});
        if cfg.cache_system {
            system["cache_control"] = json!({"type": "ephemeral"});
        }
        let mut body = Map::new();
        body.insert("model".into(), json!(cfg.model));
        body.insert("max_tokens".into(), json!(cfg.max_tokens(session)));
        body.insert("stream".into(), json!(true));
        body.insert("system".into(), json!([system]));
        body.insert(
            "messages".into(),
            Value::Array(self.messages.iter().map(Message::to_json).collect()),
        );
        if cfg.cache_conversation {
            body.insert("cache_control".into(), json!({"type": "ephemeral"}));
        }
        if let Some(e) = cfg.effort {
            body.insert("output_config".into(), json!({"effort": e.as_str()}));
        }
        if cfg.thinking == Thinking::Disabled {
            body.insert("thinking".into(), json!({"type": "disabled"}));
        }
        Value::Object(body)
    }
}

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// The `event:` field, empty when absent.
    pub event: String,
    /// The `data:` lines, joined with `\n`.
    pub data: String,
}

/// Longest SSE line accepted, in bytes.
pub const MAX_SSE_LINE: usize = 1 << 20;

/// Splits a byte stream into server-sent events. Bytes are buffered until
/// a whole line has arrived, so a chunk boundary inside a multi-byte
/// character is harmless.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseDecoder {
    /// A decoder with nothing buffered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds bytes; returns the events they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, LlmError> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=i).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8(line)
                .map_err(|_| LlmError::Provider("anthropic: stream is not UTF-8".into()))?;
            if let Some(ev) = self.line(&line) {
                out.push(ev);
            }
        }
        if self.buf.len() > MAX_SSE_LINE {
            return Err(LlmError::Provider("anthropic: stream line too long".into()));
        }
        Ok(out)
    }

    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            if self.data.is_empty() && self.event.is_empty() {
                return None;
            }
            return Some(SseEvent {
                event: std::mem::take(&mut self.event),
                data: std::mem::take(&mut self.data).join("\n"),
            });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = value.to_owned(),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        None
    }
}

/// What one event means for the caller.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamItem {
    /// Output text, in order.
    Text(String),
    /// The message is complete.
    Done,
}

/// Folds the events of one streamed response.
#[derive(Debug, Default)]
pub struct StreamFold {
    blocks: BTreeMap<u64, Value>,
    usage: TurnUsage,
    input_reported: bool,
    output_reported: bool,
    stop_reason: Option<String>,
    done: bool,
}

impl StreamFold {
    /// A fold with nothing received.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one event. An `error` event, or data that is not the JSON
    /// the event names, is an error; unknown events are ignored.
    pub fn apply(&mut self, ev: &SseEvent) -> Result<Option<StreamItem>, LlmError> {
        let bad = || {
            LlmError::Provider(format!(
                "anthropic: malformed {} event",
                safe_name(&ev.event)
            ))
        };
        if ev.event == "ping" {
            return Ok(None);
        }
        let v: Value = match serde_json::from_str(&ev.data) {
            Ok(v) => v,
            Err(_) if ev.event.is_empty() && ev.data.is_empty() => return Ok(None),
            Err(_) => return Err(bad()),
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or(&ev.event);
        match kind {
            "message_start" => {
                if let Some(u) = v.pointer("/message/usage") {
                    self.merge_usage(u, false);
                }
                Ok(None)
            }
            "content_block_start" => {
                let i = v.get("index").and_then(Value::as_u64).ok_or_else(bad)?;
                let block = v.get("content_block").cloned().ok_or_else(bad)?;
                self.blocks.insert(i, without_nulls(block));
                Ok(None)
            }
            "content_block_delta" => {
                let i = v.get("index").and_then(Value::as_u64).ok_or_else(bad)?;
                let d = v.get("delta").ok_or_else(bad)?;
                let block = self.blocks.entry(i).or_insert_with(|| json!({}));
                let field = |k: &str| d.get(k).and_then(Value::as_str);
                match d.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let t = field("text").ok_or_else(bad)?;
                        append(block, "text", t);
                        Ok((!t.is_empty()).then(|| StreamItem::Text(t.to_owned())))
                    }
                    Some("thinking_delta") => {
                        append(block, "thinking", field("thinking").unwrap_or(""));
                        Ok(None)
                    }
                    Some("signature_delta") => {
                        block["signature"] = json!(field("signature").unwrap_or(""));
                        Ok(None)
                    }
                    _ => Ok(None),
                }
            }
            "message_delta" => {
                if let Some(r) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(r.to_owned());
                }
                if let Some(u) = v.get("usage") {
                    self.merge_usage(u, true);
                }
                Ok(None)
            }
            "message_stop" => {
                self.done = true;
                Ok(Some(StreamItem::Done))
            }
            "error" => Err(stream_error(&v)),
            _ => Ok(None),
        }
    }

    /// Merges usage from `message_start` or, with `final_output`, from
    /// `message_delta`. Only `message_delta` reports the output count:
    /// `message_start` carries a placeholder (often 1), so a stream cut
    /// before `message_delta` has not reported its output.
    fn merge_usage(&mut self, u: &Value, final_output: bool) {
        self.usage.merge(u);
        let has = |k: &str| u.get(k).and_then(Value::as_u64).is_some();
        self.input_reported |= has("input_tokens")
            || has("cache_creation_input_tokens")
            || has("cache_read_input_tokens");
        if final_output {
            self.output_reported |= has("output_tokens");
        }
    }

    /// Whether the stream reported input and output token counts. A count
    /// it never reported must be estimated, high, by the caller.
    pub fn usage_reported(&self) -> (bool, bool) {
        (self.input_reported, self.output_reported)
    }

    /// True once `message_stop` arrived.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Why the model stopped, for example `end_turn` or `max_tokens`.
    pub fn stop_reason(&self) -> Option<&str> {
        self.stop_reason.as_deref()
    }

    /// The token counts reported so far.
    pub fn usage(&self) -> TurnUsage {
        self.usage
    }

    /// The assistant message to keep in the history. For a complete
    /// message, every block as received. For one cut short, only text: a
    /// thinking block without its signature cannot be sent back.
    pub fn assistant_blocks(&self) -> Vec<Value> {
        self.blocks
            .values()
            .filter(|b| {
                let kind = b.get("type").and_then(Value::as_str);
                if self.done {
                    kind.is_some()
                } else {
                    kind == Some("text")
                }
            })
            .filter(|b| {
                b.get("type").and_then(Value::as_str) != Some("text")
                    || b.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty())
            })
            .cloned()
            .collect()
    }
}

fn append(block: &mut Value, key: &str, text: &str) {
    let mut s = block
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    s.push_str(text);
    block[key] = json!(s);
}

fn without_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.into_iter().filter(|(_, v)| !v.is_null()).collect()),
        other => other,
    }
}

/// Keeps only characters safe for an error message: letters, digits, `_`,
/// `-` and `.`, at most 64 of them.
fn safe_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(64)
        .collect()
}

/// The error of an `error` event in a stream. The API's own message is left
/// out: only the error type is kept.
pub fn stream_error(v: &Value) -> LlmError {
    let kind = v
        .pointer("/error/type")
        .and_then(Value::as_str)
        .map(safe_name)
        .unwrap_or_else(|| "unknown".into());
    LlmError::Provider(format!("anthropic: stream error {kind}"))
}

/// The error for a non-success HTTP status. Holds the status, the error
/// type, the request id and, on a 429 or 529, the `retry-after` seconds;
/// never the API's message, which can quote the request.
pub fn http_error(status: u16, body: &[u8], retry_after: Option<&str>) -> LlmError {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let kind = v
        .pointer("/error/type")
        .and_then(Value::as_str)
        .map(safe_name)
        .unwrap_or_else(|| "unknown".into());
    let id = v
        .get("request_id")
        .and_then(Value::as_str)
        .map(safe_name)
        .unwrap_or_default();
    let what = match status {
        401 => "the API key was refused; store a valid key (see the README)",
        402 => "billing problem on the account",
        403 => "the key is not allowed to do this",
        404 => "model or endpoint not found, or not available to this account",
        413 => "request too large",
        429 => "rate limited or spend limit reached",
        529 => "the API is overloaded",
        500..=599 => "the API failed",
        _ => "request refused",
    };
    let mut msg = format!("anthropic: {what} (HTTP {status} {kind}");
    if !id.is_empty() {
        msg.push_str(&format!(", request {id}"));
    }
    msg.push(')');
    if let Some(secs) = retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
        msg.push_str(&format!("; retry after {secs} s"));
    }
    LlmError::Provider(msg)
}
