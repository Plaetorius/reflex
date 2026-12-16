//! A provider-neutral wire layer for realtime sessions, so a real realtime
//! provider is one adapter file.
//!
//! The layer turns the planner's [`LlmSession`] calls into a small set of
//! neutral events ([`ClientEvent`]) and turns the provider's events back
//! ([`ServerEvent`]). Everything a provider would otherwise get subtly wrong
//! lives here, once:
//!
//! - **Turns and stale output.** Each commit is a numbered turn. Output of a
//!   turn that was cancelled or superseded is dropped, so a late delta can
//!   never be read as part of the next plan.
//! - **UTF-8.** Text arrives as bytes and is passed on only in whole
//!   characters, whatever the chunking.
//! - **Timestamps.** Every frame is preceded by a text line with its capture
//!   time, and audio carries its start time, so the model sees when each
//!   observation was made.
//! - **Spend (D31).** Before every turn, a worst-case estimate of the whole
//!   session context plus `max_tokens` of output is checked against the
//!   shared [`SpendGuard`] (per request, per day, per month). After it, the
//!   reported usage is priced and written to the same ledger; a turn that
//!   ends without reported usage (cut, cancelled, failed) is recorded at
//!   the worst case. A model with no price is refused at connect.
//! - **Keys.** The key comes from a [`KeySource`], is handed to the adapter
//!   once in [`RealtimeAdapter::open`], and is never stored, logged or put in
//!   an error by this layer.
//! - **Round trip.** A ping and its pong, measured on the session; events
//!   that arrive meanwhile are kept, not lost.
//!
//! An adapter implements [`RealtimeAdapter`] (prices, capabilities, opening
//! the connection with the session setup) and [`Transport`] (encoding
//! [`ClientEvent`] to the provider's messages and decoding its messages to
//! [`ServerEvent`]). Nothing else. [`LoopbackAdapter`] is the in-memory
//! test double; no real adapter exists yet.

use crate::anthropic::{SpendGuard, SpendRecord, TurnUsage};
use crate::keys::{ApiKey, KeySource};
use reflex_types::{
    now_unix_ms, CancelToken, Capabilities, LlmError, LlmProvider, LlmSession, LlmUsage,
    SessionConfig, SessionInput, SessionOutput,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What the session is set up with, handed to the adapter at open time.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSetup {
    /// System instructions for the whole session.
    pub system: String,
    /// Most output tokens per turn.
    pub max_output_tokens: u32,
    /// JSON Schema of one output line, when the provider can constrain
    /// output. The planner validates every line anyway.
    pub json_schema: Option<serde_json::Value>,
}

/// One thing sent to the provider, in neutral form.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// Text added to the conversation.
    Text {
        /// When it was produced, in Unix milliseconds.
        at_unix_ms: u64,
        /// The text.
        text: String,
    },
    /// The held utterance's audio, 16-bit PCM, mono. The adapter resamples
    /// if its provider wants another rate.
    Audio {
        /// When the first sample was captured, in Unix milliseconds.
        started_unix_ms: u64,
        /// Samples per second.
        sample_rate: u32,
        /// The samples.
        samples: Vec<i16>,
    },
    /// An encoded screen frame. Always preceded by a [`ClientEvent::Text`]
    /// that states its capture time.
    Image {
        /// When it was captured, in Unix milliseconds.
        captured_unix_ms: u64,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// `jpeg` or `png`.
        format: String,
        /// The encoded bytes.
        data: Vec<u8>,
    },
    /// Ask for a response: turn `turn` starts.
    Respond {
        /// The turn's number, from 1.
        turn: u64,
    },
    /// Stop turn `turn`. The provider may still send some of it; this
    /// layer drops it.
    Cancel {
        /// The turn's number.
        turn: u64,
    },
    /// A ping, answered by [`ServerEvent::Pong`] with the same id.
    Ping {
        /// The id.
        id: u64,
    },
}

/// Token counts of one turn as the provider reported them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WireUsage {
    /// Text input tokens, not cached.
    pub text_in: u64,
    /// Audio input tokens.
    pub audio_in: u64,
    /// Image input tokens.
    pub image_in: u64,
    /// Input tokens read from the provider's cache.
    pub cached_in: u64,
    /// Text output tokens.
    pub text_out: u64,
    /// Audio output tokens (none are asked for; counted if billed).
    pub audio_out: u64,
}

impl WireUsage {
    fn tokens_in(&self) -> u64 {
        self.text_in + self.audio_in + self.image_in + self.cached_in
    }
    fn tokens_out(&self) -> u64 {
        self.text_out + self.audio_out
    }
}

/// One thing the provider sent, in neutral form.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    /// Output text bytes of a turn. `turn` is `None` when the provider does
    /// not say which turn; it is then taken as the current one.
    Text {
        /// The turn, when known.
        turn: Option<u64>,
        /// UTF-8 bytes, possibly cut inside a character.
        bytes: Vec<u8>,
    },
    /// A turn finished, with its usage when reported.
    TurnDone {
        /// The turn, when known.
        turn: Option<u64>,
        /// Reported usage.
        usage: Option<WireUsage>,
    },
    /// Answer to a [`ClientEvent::Ping`].
    Pong {
        /// The ping's id.
        id: u64,
    },
    /// The provider reported an error. `kind` is the provider's error type
    /// only, never its message, which can quote the request.
    Error {
        /// The error type.
        kind: String,
        /// The HTTP or close status, when there is one.
        status: Option<u16>,
        /// The session cannot go on.
        fatal: bool,
    },
    /// The connection closed.
    Closed,
}

/// The provider end of one session: encodes and sends, receives and
/// decodes. Implemented once per provider.
pub trait Transport: Send {
    /// Sends one event.
    fn send(&mut self, event: ClientEvent) -> Result<(), LlmError>;
    /// The next event, waiting at most `timeout`. `None` when nothing
    /// arrived.
    fn recv(&mut self, timeout: Duration) -> Result<Option<ServerEvent>, LlmError>;
    /// Closes the connection.
    fn close(&mut self);
}

/// Listed prices of a realtime model, US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RealtimePrices {
    /// Text input.
    pub text_in: f64,
    /// Audio input.
    pub audio_in: f64,
    /// Image input.
    pub image_in: f64,
    /// Cached input.
    pub cached_in: f64,
    /// Text output.
    pub text_out: f64,
    /// Audio output.
    pub audio_out: f64,
}

impl RealtimePrices {
    /// The cost of a turn's usage, in US dollars.
    pub fn cost(&self, u: &WireUsage) -> f64 {
        (u.text_in as f64 * self.text_in
            + u.audio_in as f64 * self.audio_in
            + u.image_in as f64 * self.image_in
            + u.cached_in as f64 * self.cached_in
            + u.text_out as f64 * self.text_out
            + u.audio_out as f64 * self.audio_out)
            / 1_000_000.0
    }
}

/// How the worst case of a turn is estimated before it is sent. Each value
/// should err high; the adapter states where it comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenRates {
    /// Bytes of text per input token (3 errs high for English).
    pub text_bytes_per_token: f64,
    /// Input tokens per second of audio.
    pub audio_tokens_per_second: f64,
    /// Input tokens per frame at the sent size.
    pub tokens_per_frame: u64,
}

impl Default for TokenRates {
    fn default() -> Self {
        TokenRates {
            text_bytes_per_token: 3.0,
            audio_tokens_per_second: 50.0,
            tokens_per_frame: 1_500,
        }
    }
}

/// One realtime provider. The only file a new provider needs implements
/// this and a [`Transport`].
pub trait RealtimeAdapter: Send + Sync {
    /// Provider name: the Keychain account and the ledger prefix, for
    /// example `openai`.
    fn provider(&self) -> &str;
    /// Model id.
    fn model(&self) -> &str;
    /// What the sessions take besides text.
    fn capabilities(&self) -> Capabilities;
    /// Listed prices; `None` refuses to connect (the guard cannot price it).
    fn prices(&self) -> Option<RealtimePrices>;
    /// Worst-case estimation constants.
    fn rates(&self) -> TokenRates {
        TokenRates::default()
    }
    /// Opens one connection and sets the session up. The key is used here
    /// and dropped; it must not be kept beyond the connection's headers.
    fn open(
        &self,
        key: &ApiKey,
        setup: &SessionSetup,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Transport>, LlmError>;
}

/// An [`LlmProvider`] over any [`RealtimeAdapter`], under the D31 spend
/// guard.
pub struct RealtimeProvider {
    adapter: Arc<dyn RealtimeAdapter>,
    keys: Arc<dyn KeySource>,
    guard: Arc<SpendGuard>,
    name: String,
}

impl std::fmt::Debug for RealtimeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealtimeProvider")
            .field("name", &self.name)
            .finish()
    }
}

impl RealtimeProvider {
    /// A provider on this adapter. The guard is required: every turn is
    /// checked and recorded on it, with the same ledger as the text
    /// backend when the app passes the same guard.
    pub fn new(
        adapter: Arc<dyn RealtimeAdapter>,
        keys: Arc<dyn KeySource>,
        guard: Arc<SpendGuard>,
    ) -> Self {
        let name = format!("{}/{}", adapter.provider(), adapter.model());
        RealtimeProvider {
            adapter,
            keys,
            guard,
            name,
        }
    }

    /// The spend guard.
    pub fn guard(&self) -> &Arc<SpendGuard> {
        &self.guard
    }
}

impl LlmProvider for RealtimeProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        self.adapter.capabilities()
    }

    fn connect(
        &self,
        config: &SessionConfig,
        cancel: &CancelToken,
    ) -> Result<Box<dyn LlmSession>, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let Some(prices) = self.adapter.prices() else {
            return Err(LlmError::Provider(format!(
                "{} has no listed price: the spend guard cannot hold it",
                self.name
            )));
        };
        // Refuse before connecting when not even one turn (the system
        // prompt and `max_tokens` of output) fits the limits left.
        let rates = self.adapter.rates();
        let one_turn = ((config.system.len() as f64 / rates.text_bytes_per_token).ceil()
            * prices.text_in.max(prices.cached_in)
            + f64::from(config.max_tokens) * prices.text_out.max(prices.audio_out))
            / 1_000_000.0;
        self.guard.check(one_turn).map_err(LlmError::from)?;
        let key = self.keys.key(self.adapter.provider())?;
        let setup = SessionSetup {
            system: config.system.clone(),
            max_output_tokens: config.max_tokens,
            json_schema: config.json_schema.clone(),
        };
        let transport = self.adapter.open(&key, &setup, cancel)?;
        drop(key);
        Ok(Box::new(WireSession {
            transport,
            model: self.adapter.model().to_owned(),
            caps: self.adapter.capabilities(),
            prices,
            rates: self.adapter.rates(),
            guard: Arc::clone(&self.guard),
            max_tokens: config.max_tokens,
            setup_bytes: config.system.len(),
            next_turn: 1,
            current: None,
            turn_started_ms: 0,
            utf8: Vec::new(),
            backlog: VecDeque::new(),
            usage: LlmUsage::default(),
            ctx_text_bytes: 0,
            turn_out_bytes: 0,
            ctx_audio_ms: 0,
            ctx_frames: 0,
            next_ping: 1,
            closed: false,
        }))
    }
}

/// An [`LlmSession`] over a [`Transport`].
pub struct WireSession {
    transport: Box<dyn Transport>,
    model: String,
    caps: Capabilities,
    prices: RealtimePrices,
    rates: TokenRates,
    guard: Arc<SpendGuard>,
    max_tokens: u32,
    setup_bytes: usize,
    next_turn: u64,
    /// The turn whose output is being read.
    current: Option<u64>,
    turn_started_ms: u64,
    utf8: Vec<u8>,
    /// Events read while waiting for a pong.
    backlog: VecDeque<ServerEvent>,
    usage: LlmUsage,
    /// Text in the session context, in bytes: what was sent, frame stamps,
    /// and the model's own output, which later turns are billed for as
    /// input.
    ctx_text_bytes: usize,
    /// Output bytes of the current turn already counted in
    /// `ctx_text_bytes`.
    turn_out_bytes: usize,
    ctx_audio_ms: u64,
    ctx_frames: u64,
    next_ping: u64,
    closed: bool,
}

impl Drop for WireSession {
    /// A dropped session records a turn still in flight, once: `close` is
    /// idempotent.
    fn drop(&mut self) {
        self.close();
    }
}

impl WireSession {
    /// Worst case of the next turn: the whole session context billed as
    /// input at the dearest input price, and `max_tokens` of output at the
    /// dearest output price. Realtime sessions bill the context again on
    /// every response, so the context is counted in full each time,
    /// including the model's earlier output (at the larger of the bytes
    /// seen and the reported output tokens, and at `max_tokens` for a turn
    /// that was cancelled, superseded or cut).
    pub fn worst_case_usd(&self) -> f64 {
        let r = self.rates;
        let p = self.prices;
        let text =
            ((self.setup_bytes + self.ctx_text_bytes) as f64 / r.text_bytes_per_token).ceil();
        let audio = (self.ctx_audio_ms as f64 / 1000.0 * r.audio_tokens_per_second).ceil();
        let frames = (self.ctx_frames * r.tokens_per_frame) as f64;
        let input_price = p.text_in.max(p.cached_in);
        (text * input_price
            + audio * p.audio_in
            + frames * p.image_in
            + f64::from(self.max_tokens) * p.text_out.max(p.audio_out))
            / 1_000_000.0
    }

    fn worst_usage(&self) -> (WireUsage, f64) {
        let r = self.rates;
        let u = WireUsage {
            text_in: ((self.setup_bytes + self.ctx_text_bytes) as f64 / r.text_bytes_per_token)
                .ceil() as u64,
            audio_in: (self.ctx_audio_ms as f64 / 1000.0 * r.audio_tokens_per_second).ceil() as u64,
            image_in: self.ctx_frames * r.tokens_per_frame,
            cached_in: 0,
            text_out: u64::from(self.max_tokens),
            audio_out: 0,
        };
        (u, self.worst_case_usd())
    }

    /// Prices and records one finished turn on the guard and in the
    /// session's usage. A turn without reported usage is recorded at the
    /// worst case.
    fn record(&mut self, reported: Option<WireUsage>) {
        let (u, cost) = match reported {
            Some(u) => (u, self.prices.cost(&u)),
            None => self.worst_usage(),
        };
        self.usage.add(&LlmUsage {
            calls: 1,
            tokens_in: u.tokens_in(),
            tokens_out: u.tokens_out(),
            cost_usd: Some(cost),
        });
        // A ledger that cannot be written refuses the next check; the cost
        // is kept in memory either way.
        let _ = self.guard.record(SpendRecord {
            at_unix_ms: now_unix_ms(),
            model: self.model.clone(),
            request: self.turn_started_ms,
            usage: TurnUsage {
                input_tokens: u.text_in + u.audio_in + u.image_in,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: u.cached_in,
                output_tokens: u.tokens_out(),
            },
            cost_usd: cost,
        });
    }

    fn is_current(&self, turn: Option<u64>) -> bool {
        match (turn, self.current) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(t), Some(c)) => t == c,
        }
    }

    /// The longest valid UTF-8 prefix of the buffer, removed from it.
    fn take_text(&mut self) -> String {
        let valid = match std::str::from_utf8(&self.utf8) {
            Ok(_) => self.utf8.len(),
            Err(e) if e.error_len().is_some() => {
                // An invalid sequence, not a cut one: drop the bad bytes.
                let end = e.valid_up_to() + e.error_len().unwrap_or(1);
                let text = String::from_utf8_lossy(&self.utf8[..e.valid_up_to()]).into_owned();
                self.utf8.drain(..end);
                return text;
            }
            Err(e) => e.valid_up_to(),
        };
        let rest = self.utf8.split_off(valid);
        String::from_utf8(std::mem::replace(&mut self.utf8, rest)).unwrap_or_default()
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<ServerEvent>, LlmError> {
        if let Some(e) = self.backlog.pop_front() {
            return Ok(Some(e));
        }
        self.transport.recv(timeout)
    }

    /// Ends the current turn's share of the context: the model's output
    /// stays in the session context at `tokens` (the reported or assumed
    /// output) or the bytes seen, whichever is more.
    fn settle_turn_context(&mut self, tokens: u64) {
        let target = (tokens as f64 * self.rates.text_bytes_per_token).ceil() as usize;
        if target > self.turn_out_bytes {
            self.ctx_text_bytes += target - self.turn_out_bytes;
        }
        self.turn_out_bytes = 0;
    }

    /// The current turn finished with this usage: recorded, and its output
    /// added to the context (at `max_tokens` when nothing was reported).
    fn finish_turn(&mut self, usage: Option<WireUsage>) {
        self.current = None;
        self.utf8.clear();
        let out = usage.map_or(u64::from(self.max_tokens), |u| u.tokens_out());
        self.record(usage);
        self.settle_turn_context(out);
    }

    /// Ends a turn that will not report its end (cancelled, superseded,
    /// cut): recorded at the worst case, with `max_tokens` of output added
    /// to the context.
    fn end_in_flight(&mut self) {
        if self.current.take().is_some() {
            self.record(None);
            self.settle_turn_context(u64::from(self.max_tokens));
        }
        self.utf8.clear();
    }

    /// Records the current turn at its reported usage when its end is
    /// already waiting in the backlog.
    fn settle_from_backlog(&mut self) {
        let Some(pos) = self.backlog.iter().position(
            |e| matches!(e, ServerEvent::TurnDone { turn, .. } if self.is_current(*turn)),
        ) else {
            return;
        };
        if let Some(ServerEvent::TurnDone { usage, .. }) = self.backlog.remove(pos) {
            self.finish_turn(usage);
        }
    }
}

impl LlmSession for WireSession {
    fn send(&mut self, input: SessionInput) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        match input {
            SessionInput::Text { at_unix_ms, text } => {
                self.ctx_text_bytes += text.len();
                self.transport.send(ClientEvent::Text { at_unix_ms, text })
            }
            SessionInput::Audio(clip) => {
                if !self.caps.audio {
                    return Err(LlmError::Unsupported("audio".into()));
                }
                let rate = u64::from(clip.sample_rate.max(1));
                self.ctx_audio_ms += clip.samples.len() as u64 * 1000 / rate;
                self.transport.send(ClientEvent::Audio {
                    started_unix_ms: clip.started_unix_ms,
                    sample_rate: clip.sample_rate,
                    samples: clip.samples,
                })
            }
            SessionInput::Frame(frame) => {
                if !self.caps.frames {
                    return Err(LlmError::Unsupported("frames".into()));
                }
                let stamp = format!(
                    "[frame captured at {} Unix ms, {}x{}]",
                    frame.captured_unix_ms, frame.width, frame.height
                );
                self.ctx_text_bytes += stamp.len();
                self.ctx_frames += 1;
                self.transport.send(ClientEvent::Text {
                    at_unix_ms: frame.captured_unix_ms,
                    text: stamp,
                })?;
                self.transport.send(ClientEvent::Image {
                    captured_unix_ms: frame.captured_unix_ms,
                    width: frame.width,
                    height: frame.height,
                    format: frame.format,
                    data: frame.data,
                })
            }
        }
    }

    fn commit(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        // A turn still in flight is superseded: its output is stale.
        if let Some(old) = self.current {
            self.transport.send(ClientEvent::Cancel { turn: old })?;
            self.end_in_flight();
        }
        self.guard
            .check(self.worst_case_usd())
            .map_err(LlmError::from)?;
        let turn = self.next_turn;
        self.next_turn += 1;
        self.transport.send(ClientEvent::Respond { turn })?;
        self.current = Some(turn);
        self.turn_started_ms = now_unix_ms();
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<SessionOutput, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        let started = Instant::now();
        loop {
            let left = timeout.saturating_sub(started.elapsed());
            let Some(event) = self.next_event(left)? else {
                return Ok(SessionOutput::Idle);
            };
            match event {
                ServerEvent::Text { turn, bytes } => {
                    if !self.is_current(turn) {
                        continue; // stale: a cancelled or superseded turn
                    }
                    // The model's output is context for every later turn.
                    self.ctx_text_bytes += bytes.len();
                    self.turn_out_bytes += bytes.len();
                    self.utf8.extend_from_slice(&bytes);
                    let text = self.take_text();
                    if !text.is_empty() {
                        return Ok(SessionOutput::Delta(text));
                    }
                }
                ServerEvent::TurnDone { turn, usage } => {
                    if !self.is_current(turn) {
                        continue; // its cost was recorded at the worst case
                    }
                    self.finish_turn(usage);
                    return Ok(SessionOutput::TurnDone);
                }
                ServerEvent::Pong { .. } => {}
                ServerEvent::Error {
                    kind,
                    status,
                    fatal,
                } => {
                    if fatal {
                        self.end_in_flight();
                        self.closed = true;
                        self.transport.close();
                    }
                    let status = status.map(|s| format!(" (status {s})")).unwrap_or_default();
                    return Err(LlmError::Provider(format!("realtime error {kind}{status}")));
                }
                ServerEvent::Closed => {
                    self.end_in_flight();
                    self.closed = true;
                    return Ok(SessionOutput::Closed);
                }
            }
            if started.elapsed() >= timeout {
                return Ok(SessionOutput::Idle);
            }
        }
    }

    fn cancel_turn(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        if let Some(turn) = self.current {
            self.transport.send(ClientEvent::Cancel { turn })?;
            // Billed or not, a cancelled turn is recorded at the worst case.
            self.end_in_flight();
        }
        Ok(())
    }

    fn round_trip(&mut self) -> Result<Duration, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        let id = self.next_ping;
        self.next_ping += 1;
        let started = Instant::now();
        self.transport.send(ClientEvent::Ping { id })?;
        let limit = Duration::from_secs(5);
        while started.elapsed() < limit {
            match self.transport.recv(limit - started.elapsed())? {
                Some(ServerEvent::Pong { id: got }) if got == id => return Ok(started.elapsed()),
                Some(ServerEvent::Closed) => {
                    // A turn whose end already arrived is billed as
                    // reported; one still in flight at the worst case.
                    self.settle_from_backlog();
                    self.end_in_flight();
                    self.closed = true;
                    return Err(LlmError::Closed);
                }
                Some(other) => self.backlog.push_back(other),
                None => {}
            }
        }
        Err(LlmError::Provider("no answer to a ping within 5 s".into()))
    }

    fn usage(&self) -> LlmUsage {
        self.usage
    }

    fn close(&mut self) {
        if !self.closed {
            // A turn whose end is already waiting is recorded at its
            // reported usage, not the worst case.
            for _ in 0..10_000 {
                if self.current.is_none() {
                    break;
                }
                match self.next_event(Duration::ZERO) {
                    Ok(Some(ServerEvent::TurnDone { turn, usage })) if self.is_current(turn) => {
                        self.finish_turn(usage);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
            self.end_in_flight();
            self.transport.close();
            self.closed = true;
        }
    }
}

// ----- The in-memory test double -----

/// Answers each client event with zero or more server events.
pub type Responder = Box<dyn FnMut(&ClientEvent) -> Vec<ServerEvent> + Send>;

struct LoopShared {
    sent: Vec<ClientEvent>,
    setups: Vec<SessionSetup>,
    opens: usize,
    responder: Option<Responder>,
}

/// A [`RealtimeAdapter`] with no network: each session's events go to a
/// responder closure, and every event sent is logged, so a test can see
/// exactly what would have left the machine. Never logs the key.
#[derive(Clone)]
pub struct LoopbackAdapter {
    caps: Capabilities,
    prices: Option<RealtimePrices>,
    rates: TokenRates,
    shared: Arc<Mutex<LoopShared>>,
}

fn lock(m: &Mutex<LoopShared>) -> MutexGuard<'_, LoopShared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl LoopbackAdapter {
    /// A loopback adapter with these capabilities and prices, answering
    /// with `responder`. Pongs are answered automatically.
    pub fn new(
        caps: Capabilities,
        prices: Option<RealtimePrices>,
        responder: impl FnMut(&ClientEvent) -> Vec<ServerEvent> + Send + 'static,
    ) -> Self {
        LoopbackAdapter {
            caps,
            prices,
            rates: TokenRates::default(),
            shared: Arc::new(Mutex::new(LoopShared {
                sent: Vec::new(),
                setups: Vec::new(),
                opens: 0,
                responder: Some(Box::new(responder)),
            })),
        }
    }

    /// Sets the worst-case estimation constants.
    pub fn with_rates(mut self, rates: TokenRates) -> Self {
        self.rates = rates;
        self
    }

    /// Every event sent, in order, over all sessions.
    pub fn sent(&self) -> Vec<ClientEvent> {
        lock(&self.shared).sent.clone()
    }

    /// The setup of each session opened.
    pub fn setups(&self) -> Vec<SessionSetup> {
        lock(&self.shared).setups.clone()
    }

    /// Sessions opened.
    pub fn opens(&self) -> usize {
        lock(&self.shared).opens
    }
}

impl RealtimeAdapter for LoopbackAdapter {
    fn provider(&self) -> &str {
        "loopback"
    }
    fn model(&self) -> &str {
        "loopback-realtime"
    }
    fn capabilities(&self) -> Capabilities {
        self.caps
    }
    fn prices(&self) -> Option<RealtimePrices> {
        self.prices
    }
    fn rates(&self) -> TokenRates {
        self.rates
    }
    fn open(
        &self,
        _key: &ApiKey,
        setup: &SessionSetup,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Transport>, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let mut s = lock(&self.shared);
        s.opens += 1;
        s.setups.push(setup.clone());
        Ok(Box::new(LoopTransport {
            shared: Arc::clone(&self.shared),
            inbox: VecDeque::new(),
            closed: false,
        }))
    }
}

struct LoopTransport {
    shared: Arc<Mutex<LoopShared>>,
    inbox: VecDeque<ServerEvent>,
    closed: bool,
}

impl Transport for LoopTransport {
    fn send(&mut self, event: ClientEvent) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        let responder = {
            let mut s = lock(&self.shared);
            s.sent.push(event.clone());
            s.responder.take()
        };
        if let ClientEvent::Ping { id } = event {
            self.inbox.push_back(ServerEvent::Pong { id });
        }
        if let Some(mut r) = responder {
            self.inbox.extend(r(&event));
            lock(&self.shared).responder = Some(r);
        }
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<ServerEvent>, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        match self.inbox.pop_front() {
            Some(e) => Ok(Some(e)),
            None => {
                std::thread::sleep(timeout.min(Duration::from_millis(2)));
                Ok(None)
            }
        }
    }

    fn close(&mut self) {
        self.closed = true;
    }
}
