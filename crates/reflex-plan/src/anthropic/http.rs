//! The HTTP transport: [`AnthropicProvider`] and [`AnthropicSession`] over
//! a blocking `ureq` agent with rustls. Compiled only with the `anthropic`
//! feature.
//!
//! Threads: each model turn runs on its own short-lived thread, which
//! sends the request, reads the event stream and hands raw bytes to the
//! session over a channel. The caller's thread decodes and folds them in
//! `recv`. A cancelled turn sets a flag: the turn thread drops the
//! response at its next read, which closes the connection (it is not put
//! back in the pool), and the session ignores anything it sent.
//!
//! Connection: the provider holds one agent, shared by its sessions, its
//! routine picks and its spoken forms. The agent keeps one idle connection
//! per host, so a turn reuses the TLS connection the previous call left,
//! or the one [`AnthropicProvider::warm`] opened ahead of the request.
//! `connect` sends nothing: no probe on the request path. A turn that was
//! cancelled costs one new connection on the next turn.

use super::{
    http_error, worst_case_cost, AnthropicConfig, BudgetRefusal, Conversation, PlanningTurn,
    PriceCard, SpendGuard, SpendRecord, SseDecoder, StreamFold, StreamItem, TurnUsage, API_VERSION,
    KEY_ENV_VAR, PROVIDER_NAME,
};
use crate::keys::{ApiKey, ChainKeySource, EnvKeySource, KeySource};
use crate::pick::{self, PickError, RoutineOption, RoutinePick, PICK_MAX_TOKENS};
use crate::spoken::{self, SpokenForms, SpokenLimits};
use reflex_types::{
    now_unix_ms, CancelToken, Capabilities, LlmError, LlmProvider, LlmSession, LlmUsage,
    SessionConfig, SessionInput, SessionOutput, Term,
};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Keys from the macOS Keychain (service `dev.reflex.tier3`, account
/// `anthropic`), then from the `ANTHROPIC_API_KEY` environment variable.
pub fn default_key_source() -> Arc<dyn KeySource> {
    let env: Box<dyn KeySource> = Box::new(EnvKeySource::new().var(PROVIDER_NAME, KEY_ENV_VAR));
    #[cfg(target_os = "macos")]
    let chain: Vec<Box<dyn KeySource>> = vec![Box::new(crate::keys::KeychainKeySource), env];
    #[cfg(not(target_os = "macos"))]
    let chain: Vec<Box<dyn KeySource>> = vec![env];
    Arc::new(ChainKeySource(chain))
}

/// Where the time of one model turn went, measured on this machine.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TurnTiming {
    /// From starting to send the request to the response headers. The API
    /// sends its headers together with the first event, after it has read
    /// the prompt, so this is network plus prompt reading, not network
    /// alone; [`LlmSession::round_trip`] is the network-only figure.
    pub headers: Option<Duration>,
    /// From starting to send to the first output text: the above, plus
    /// reading the prompt and any thinking.
    pub first_text: Option<Duration>,
    /// From starting to send to the end of the message.
    pub done: Option<Duration>,
    /// Token counts the API reported.
    pub usage: TurnUsage,
    /// Estimated cost, from the listed prices.
    pub cost_usd: Option<f64>,
    /// True when the turn was cancelled before it ended.
    pub cancelled: bool,
    /// True when the API stopped the turn at its output limit
    /// (`stop_reason` `max_tokens`). With no `first_text`, the limit was
    /// spent (on thinking) before any line: the planner sees an empty turn.
    pub hit_output_limit: bool,
}

/// Claude, for the text backend. See the module documentation of
/// `reflex_plan::anthropic` for what is sent.
pub struct AnthropicProvider {
    cfg: AnthropicConfig,
    keys: Arc<dyn KeySource>,
    guard: Arc<SpendGuard>,
    name: String,
    timings: Arc<Mutex<Vec<TurnTiming>>>,
    /// The one agent: sessions, spoken forms and routine picks share its
    /// pool, so a connection warmed by any of them serves the next turn.
    shared: std::sync::OnceLock<ureq::Agent>,
    /// The latest [`Self::warm`]: when, and how long the round trip took.
    last_probe: Arc<Mutex<Option<(Instant, Duration)>>>,
    /// The spend guard's answer to the latest planning turn of any
    /// session of this provider: `Some` when it refused.
    last_refusal: Arc<Mutex<Option<BudgetRefusal>>>,
}

impl std::fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicProvider")
            .field("model", &self.cfg.model)
            .field("guard", &self.guard)
            .finish_non_exhaustive()
    }
}

impl AnthropicProvider {
    /// A provider with these settings and keys, and the default spend
    /// guard ([`SpendGuard::with_defaults`]).
    pub fn new(cfg: AnthropicConfig, keys: Arc<dyn KeySource>) -> Result<Self, LlmError> {
        cfg.check()?;
        Ok(AnthropicProvider {
            name: format!("{PROVIDER_NAME}/{}", cfg.model),
            cfg,
            keys,
            guard: Arc::new(SpendGuard::with_defaults()),
            timings: Arc::default(),
            shared: std::sync::OnceLock::new(),
            last_probe: Arc::default(),
            last_refusal: Arc::default(),
        })
    }

    /// Uses this spend guard instead of the default one.
    pub fn with_guard(mut self, guard: Arc<SpendGuard>) -> Self {
        self.guard = guard;
        self
    }

    /// Why the spend guard refused the latest planning turn on a session
    /// of this provider, or `None` when that turn passed the guard (or
    /// none was tried yet).
    ///
    /// A planner call returns `LlmError`, which reflex-plan cannot extend:
    /// a refusal there is `LlmError::Provider` with the refusal's text, and
    /// this is the typed value of the same refusal, without parsing text.
    /// It is set and cleared at every turn's guard check, before anything
    /// is sent. Spoken forms and routine picks do not touch it; a pick
    /// returns `PickError::Budget` instead.
    pub fn last_budget_refusal(&self) -> Option<BudgetRefusal> {
        self.last_refusal.lock().ok().and_then(|r| r.clone())
    }

    /// The spend guard, for the app's doctor and menu.
    pub fn guard(&self) -> &Arc<SpendGuard> {
        &self.guard
    }

    /// The settings.
    pub fn config(&self) -> &AnthropicConfig {
        &self.cfg
    }

    /// Timing of every turn so far, oldest first.
    pub fn turn_timings(&self) -> Vec<TurnTiming> {
        self.timings.lock().map(|t| t.clone()).unwrap_or_default()
    }

    /// Opens (or refreshes) the connection ahead of a request and checks
    /// the key and the model: `GET /v1/models/{model}` on the shared agent.
    /// Returns the round trip. Nothing is billed and the spend guard is not
    /// involved. Call it at startup and again while a routine pick runs, so
    /// the planner's first turn finds an open TLS connection; an idle
    /// connection is dropped after 30 s. Sessions report the latest figure
    /// as their round trip.
    pub fn warm(&self, cancel: &CancelToken) -> Result<Duration, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let key = self.keys.key(PROVIDER_NAME)?;
        let rtt = probe(&self.shared_agent(), &self.cfg, &key)?;
        if let Ok(mut p) = self.last_probe.lock() {
            *p = Some((Instant::now(), rtt));
        }
        Ok(rtt)
    }

    /// The latest [`Self::warm`] round trip and its age, if any.
    pub fn last_warm(&self) -> Option<(Duration, Duration)> {
        self.last_probe
            .lock()
            .ok()
            .and_then(|p| *p)
            .map(|(at, rtt)| (rtt, at.elapsed()))
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(self.cfg.base_url.starts_with("https://"))
            .timeout_connect(Some(self.cfg.connect_timeout))
            .timeout_per_read(Some(self.cfg.read_timeout))
            // A redirect would carry the key to another host: never follow
            // one. A 3xx then fails as a non-200 status.
            .max_redirects(0)
            // A loopback base URL must stay on this machine: an
            // environment proxy (HTTP_PROXY, ALL_PROXY) would carry the
            // request, key included, elsewhere. A cloud base URL keeps the
            // environment's proxy: it tunnels TLS end to end.
            .proxy(if crate::destinations::is_local_url(&self.cfg.base_url) {
                None
            } else {
                ureq::Proxy::try_from_env()
            })
            .max_idle_connections_per_host(1)
            // Drop an idle connection before the server is likely to: a
            // request on a connection the server closed fails and is not
            // retried.
            .max_idle_age(Duration::from_secs(30))
            .user_agent("reflex-plan")
            .build()
            .into()
    }
}

fn net_error(e: &ureq::Error) -> LlmError {
    let what = match e {
        ureq::Error::Timeout(_) => "timed out",
        ureq::Error::HostNotFound => "host not found",
        ureq::Error::ConnectionFailed => "connection failed",
        ureq::Error::Io(_) => "connection error",
        _ => "transport error",
    };
    LlmError::Provider(format!("anthropic: network {what}"))
}

/// True when the request provably never left this machine: name lookup or
/// connection setup failed, so nothing was written to the API.
fn never_sent(e: &ureq::Error) -> bool {
    matches!(
        e,
        ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect)
    )
}

/// `GET /v1/models/{model}`: checks the key and the model and warms the
/// connection. Returns how long it took.
fn probe(agent: &ureq::Agent, cfg: &AnthropicConfig, key: &ApiKey) -> Result<Duration, LlmError> {
    let url = format!("{}/v1/models/{}", cfg.base(), cfg.model);
    let t0 = Instant::now();
    let resp = agent
        .get(&url)
        .header("x-api-key", key.expose())
        .header("anthropic-version", API_VERSION)
        .call()
        .map_err(|e| net_error(&e))?;
    let took = t0.elapsed();
    let status = resp.status().as_u16();
    let retry = header(&resp, "retry-after");
    let body = resp
        .into_body()
        .with_config()
        .limit(64 * 1024)
        .read_to_vec()
        .map_err(|e| net_error(&e))?;
    if status != 200 {
        return Err(http_error(status, &body, retry.as_deref()));
    }
    Ok(took)
}

fn header<B>(resp: &ureq::http::Response<B>, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn connect(
        &self,
        config: &SessionConfig,
        cancel: &CancelToken,
    ) -> Result<Box<dyn LlmSession>, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        // No probe here: opening a session sends nothing. The connection
        // is the shared agent's, warmed by `warm` or by the last call.
        let key = self.keys.key(PROVIDER_NAME)?;
        let agent = self.shared_agent();
        Ok(Box::new(AnthropicSession {
            cfg: self.cfg.clone(),
            system: config.clone(),
            key: Arc::new(key),
            agent,
            conv: Conversation::new(),
            active: None,
            queued: VecDeque::new(),
            usage: LlmUsage::default(),
            closed: false,
            guard: Arc::clone(&self.guard),
            last_refusal: Arc::clone(&self.last_refusal),
            request: now_unix_ms(),
            last_probe: Arc::clone(&self.last_probe),
            timings: Arc::clone(&self.timings),
        }))
    }
}

/// What a turn thread hands to the session.
enum Chunk {
    Headers,
    Bytes(Vec<u8>),
    /// A non-200 status: the API refused the request; nothing is billed.
    HttpError(LlmError),
    /// The transport failed. `sent` is false only when the request provably
    /// never left.
    Failed {
        error: LlmError,
        sent: bool,
    },
    End,
}

struct Active {
    rx: Receiver<Chunk>,
    abort: Arc<AtomicBool>,
    decoder: SseDecoder,
    fold: StreamFold,
    started: Instant,
    timing: TurnTiming,
    max_tokens: u32,
    /// Input tokens estimated from the body size, for a turn the API never
    /// reported usage for.
    est_input_tokens: u64,
    /// Marks planning as in flight on the guard while the turn is open.
    _planning: PlanningTurn,
}

/// One open session with Claude. History is kept here, so each turn sends
/// the conversation so far; prompt caching makes the repeated prefix cheap.
pub struct AnthropicSession {
    cfg: AnthropicConfig,
    system: SessionConfig,
    key: Arc<ApiKey>,
    agent: ureq::Agent,
    conv: Conversation,
    active: Option<Active>,
    queued: VecDeque<SessionOutput>,
    usage: LlmUsage,
    closed: bool,
    guard: Arc<SpendGuard>,
    last_refusal: Arc<Mutex<Option<BudgetRefusal>>>,
    /// Start time of the current planner request, in Unix ms.
    request: u64,
    last_probe: Arc<Mutex<Option<(Instant, Duration)>>>,
    timings: Arc<Mutex<Vec<TurnTiming>>>,
}

impl std::fmt::Debug for AnthropicSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicSession")
            .field("model", &self.cfg.model)
            .field("messages", &self.conv.len())
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl AnthropicSession {
    /// Ends the active turn: keeps what the model said in the history,
    /// records the usage and the timing.
    fn finish(&mut self, cancelled: bool) {
        let Some(mut a) = self.active.take() else {
            return;
        };
        let done = a.fold.is_done();
        if !done {
            a.abort.store(true, Ordering::SeqCst);
        }
        self.conv.push_assistant(a.fold.assistant_blocks());
        let mut usage = a.fold.usage();
        let (input_reported, output_reported) = a.fold.usage_reported();
        if !done || !output_reported {
            // The stream was cut, or never said how much it wrote: count
            // the most it could have. Spend accounting fails closed.
            usage.output_tokens = usage.output_tokens.max(u64::from(a.max_tokens));
        }
        if !input_reported && usage.prompt_tokens() == 0 {
            usage.input_tokens = a.est_input_tokens;
        }
        let prices = self.cfg.prices;
        let u = usage.to_llm_usage(prices.as_ref());
        self.usage.add(&u);
        a.timing.usage = usage;
        a.timing.cost_usd = u.cost_usd;
        a.timing.cancelled = cancelled;
        a.timing.hit_output_limit = a.fold.stop_reason() == Some("max_tokens");
        if a.timing.done.is_none() && done {
            a.timing.done = Some(a.started.elapsed());
        }
        if usage != TurnUsage::default() {
            // A ledger write error is not a reason to lose the answer; the
            // spend is still counted in memory.
            let _ = self.guard.record(SpendRecord {
                at_unix_ms: now_unix_ms(),
                model: self.cfg.model.clone(),
                request: self.request,
                usage,
                cost_usd: u.cost_usd.unwrap_or(0.0),
            });
        }
        if let Ok(mut t) = self.timings.lock() {
            t.push(a.timing);
        }
    }

    /// Fails the active turn. When the request may have reached the API,
    /// its cost is recorded (worst case where the API reported none) and
    /// the history keeps it; when it provably did not, or the API refused
    /// it with a non-200 status, nothing is recorded and the request is
    /// dropped from the history.
    fn fail(&mut self, e: LlmError, may_have_reached: bool) -> LlmError {
        if may_have_reached {
            self.finish(false);
        } else {
            self.active = None;
            self.conv.drop_last_user();
        }
        e
    }

    fn take_bytes(&mut self, bytes: &[u8]) -> Result<(), LlmError> {
        let Some(a) = self.active.as_mut() else {
            return Ok(());
        };
        let mut text = String::new();
        let mut done = false;
        for ev in a.decoder.push(bytes)? {
            match a.fold.apply(&ev)? {
                Some(StreamItem::Text(t)) => {
                    if a.timing.first_text.is_none() {
                        a.timing.first_text = Some(a.started.elapsed());
                    }
                    // NUL never reaches the planner from the model: it
                    // marks the provider's own output-limit notice.
                    text.extend(t.chars().filter(|&c| c != '\0'));
                }
                Some(StreamItem::Done) => {
                    a.timing.done = Some(a.started.elapsed());
                    done = true;
                }
                None => {}
            }
        }
        if !text.is_empty() {
            self.queued.push_back(SessionOutput::Delta(text));
        }
        if done {
            let cut = a.fold.stop_reason() == Some("max_tokens");
            self.finish(false);
            if cut {
                self.queued
                    .push_back(SessionOutput::Delta(crate::OUTPUT_LIMIT_MARK.to_owned()));
            }
            self.queued.push_back(SessionOutput::TurnDone);
        }
        Ok(())
    }
}

fn run_turn(
    agent: ureq::Agent,
    url: String,
    key: Arc<ApiKey>,
    body: Vec<u8>,
    abort: Arc<AtomicBool>,
    tx: Sender<Chunk>,
) {
    let send = || {
        agent
            .post(&url)
            .header("x-api-key", key.expose())
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .send(&body[..])
    };
    // No retry: once request bytes may have been written, a second send
    // could make the model answer twice, and ureq cannot say whether any
    // were.
    let resp = match send() {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(Chunk::Failed {
                error: net_error(&e),
                sent: !never_sent(&e),
            });
            return;
        }
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let retry = header(&resp, "retry-after");
        let body = resp
            .into_body()
            .with_config()
            .limit(64 * 1024)
            .read_to_vec()
            .unwrap_or_default();
        let _ = tx.send(Chunk::HttpError(http_error(
            status,
            &body,
            retry.as_deref(),
        )));
        return;
    }
    let _ = tx.send(Chunk::Headers);
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        if abort.load(Ordering::SeqCst) {
            // Dropping the reader before the end closes the connection.
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = tx.send(Chunk::End);
                return;
            }
            // After the session stopped listening, keep reading to the end
            // so the connection goes back to the pool.
            Ok(n) => {
                let _ = tx.send(Chunk::Bytes(buf[..n].to_vec()));
            }
            Err(_) => {
                let _ = tx.send(Chunk::Failed {
                    error: LlmError::Provider("anthropic: network error while streaming".into()),
                    sent: true,
                });
                return;
            }
        }
    }
}

impl LlmSession for AnthropicSession {
    fn send(&mut self, input: SessionInput) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        match input {
            SessionInput::Text { text, .. } => {
                self.conv.push_text(text);
                Ok(())
            }
            SessionInput::Audio(_) => Err(LlmError::Unsupported(
                "anthropic text backend: audio is never sent".into(),
            )),
            SessionInput::Frame(_) => Err(LlmError::Unsupported(
                "anthropic text backend: frames are never sent".into(),
            )),
        }
    }

    fn commit(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        if self.active.is_some() {
            // The previous turn was not read to the end: stop it.
            self.finish(true);
        }
        self.queued.clear();
        if !self.conv.commit_user() {
            return Err(LlmError::Provider("anthropic: nothing to send".into()));
        }
        self.conv.trim(self.cfg.max_history_bytes);
        let body = self.conv.request_body(&self.cfg, &self.system).to_string();
        let max_tokens = self.cfg.max_tokens(&self.system);
        let est_input_tokens = (body.len() as u64).div_ceil(3);
        // A model with no listed price cannot be bounded by the guard:
        // refuse, as routine picks and spoken forms do.
        let Some(prices) = &self.cfg.prices else {
            self.conv.drop_last_user();
            return Err(LlmError::Provider(
                "anthropic: no listed price for this model; nothing sent".into(),
            ));
        };
        let checked = self
            .guard
            .check(worst_case_cost(prices, body.len(), max_tokens));
        if let Ok(mut last) = self.last_refusal.lock() {
            *last = checked.as_ref().err().cloned();
        }
        if let Err(r) = checked {
            self.conv.drop_last_user();
            return Err(r.into());
        }
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let url = format!("{}/v1/messages", self.cfg.base());
        let (agent, key, flag) = (
            self.agent.clone(),
            Arc::clone(&self.key),
            Arc::clone(&abort),
        );
        std::thread::Builder::new()
            .name("reflex-anthropic-turn".into())
            .spawn(move || run_turn(agent, url, key, body.into_bytes(), flag, tx))
            .map_err(|_| LlmError::Provider("anthropic: cannot start a thread".into()))?;
        self.active = Some(Active {
            rx,
            abort,
            decoder: SseDecoder::new(),
            fold: StreamFold::new(),
            started: Instant::now(),
            timing: TurnTiming::default(),
            max_tokens,
            est_input_tokens,
            _planning: self.guard.planning_turn(),
        });
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<SessionOutput, LlmError> {
        if self.closed {
            return Ok(SessionOutput::Closed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(out) = self.queued.pop_front() {
                return Ok(out);
            }
            let Some(a) = self.active.as_mut() else {
                return Ok(SessionOutput::Idle);
            };
            let left = deadline.saturating_duration_since(Instant::now());
            match a.rx.recv_timeout(left) {
                Ok(Chunk::Headers) => {
                    a.timing.headers = Some(a.started.elapsed());
                }
                Ok(Chunk::Bytes(b)) => {
                    if let Err(e) = self.take_bytes(&b) {
                        return Err(self.fail(e, true));
                    }
                }
                Ok(Chunk::End) => {
                    // The stream ended without `message_stop`.
                    return Err(self.fail(
                        LlmError::Provider("anthropic: stream ended early".into()),
                        true,
                    ));
                }
                Ok(Chunk::HttpError(e)) => return Err(self.fail(e, false)),
                Ok(Chunk::Failed { error, sent }) => return Err(self.fail(error, sent)),
                Err(RecvTimeoutError::Timeout) => return Ok(SessionOutput::Idle),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.fail(
                        LlmError::Provider("anthropic: stream thread ended".into()),
                        true,
                    ));
                }
            }
        }
    }

    fn cancel_turn(&mut self) -> Result<(), LlmError> {
        if self.active.is_some() {
            self.finish(true);
        }
        self.queued.clear();
        Ok(())
    }

    /// The planners call this once at the start of every request, so it
    /// also marks a new request for the spend ledger. It never sends
    /// anything: it reports the provider's latest
    /// [`AnthropicProvider::warm`] round trip, and fails when there was
    /// none (the planner then records no transport time).
    fn round_trip(&mut self) -> Result<Duration, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        self.request = now_unix_ms();
        self.guard.note_planning();
        match self.last_probe.lock().ok().and_then(|p| *p) {
            Some((_, rtt)) => Ok(rtt),
            None => Err(LlmError::Unsupported(
                "anthropic: no round trip measured; call warm".into(),
            )),
        }
    }

    fn usage(&self) -> LlmUsage {
        self.usage
    }

    fn close(&mut self) {
        if self.active.is_some() {
            self.finish(true);
        }
        self.closed = true;
    }
}

/// Asks Claude how the names in `terms` are said aloud (D35), off the
/// request path. See [`crate::spoken`].
///
/// - Only names whose source may leave the machine for spoken forms are
///   sent ([`spoken::eligible_terms`]); everything else is dropped before
///   any body is built.
/// - At most `limits.max_terms_per_call` names per call and
///   `limits.max_calls` calls.
/// - Each call goes through the provider's spend guard and ledger, the
///   same as planning, and is refused before anything is sent when its
///   worst-case cost exceeds `limits.max_cost_per_call_usd` or a guard
///   limit, or when the model has no listed price.
/// - Nothing starts while planning is in flight on a session sharing the
///   guard ([`SpendGuard::planning_busy`]), and the job stops before its
///   next call if planning starts.
/// - On any failure the call adds nothing; the result says why. No retry.
///
/// It takes the concrete provider: the planner engine holds only a
/// `dyn LlmProvider` and has no way to call this.
pub fn generate_spoken_forms(
    terms: &[Term],
    provider: &AnthropicProvider,
    limits: &SpokenLimits,
) -> SpokenForms {
    let mut out = SpokenForms::default();
    let names = spoken::eligible_terms(terms, limits);
    let room = limits.max_terms_per_call.max(1) * limits.max_calls;
    let names = &names[..names.len().min(room)];
    out.withheld = terms.len() - names.len();
    if names.is_empty() {
        return out;
    }
    let Some(prices) = provider.cfg.prices else {
        out.error = Some("anthropic: no listed price for this model; nothing sent".into());
        return out;
    };
    let key = match provider.keys.key(PROVIDER_NAME) {
        Ok(k) => k,
        Err(e) => {
            out.error = Some(e.to_string());
            return out;
        }
    };
    let key = Arc::new(key);
    let agent = provider.shared_agent();
    let guard = &provider.guard;
    for batch in names.chunks(limits.max_terms_per_call.max(1)) {
        if guard.planning_busy() {
            out.error = Some("planning is in flight; spoken forms wait".into());
            return out;
        }
        let body = spoken::request_body(&provider.cfg, batch, limits).to_string();
        let max_tokens = limits.max_output_tokens;
        let estimate = worst_case_cost(&prices, body.len(), max_tokens);
        if estimate > limits.max_cost_per_call_usd {
            out.error = Some(format!(
                "spoken forms call could cost up to ${estimate:.4}, above its limit ${:.4}",
                limits.max_cost_per_call_usd
            ));
            return out;
        }
        if let Err(e) = guard.check(estimate) {
            out.error = Some(e.to_string());
            return out;
        }
        let shot = provider.one_shot(&agent, &key, &prices, body, max_tokens, None);
        let (text, usage, error) = (shot.text, shot.usage, shot.error);
        if usage != TurnUsage::default() {
            out.calls += 1;
            out.cost_usd += shot.cost_usd;
            out.usage.input_tokens += usage.input_tokens;
            out.usage.cache_creation_input_tokens += usage.cache_creation_input_tokens;
            out.usage.cache_read_input_tokens += usage.cache_read_input_tokens;
            out.usage.output_tokens += usage.output_tokens;
        }
        if let Some(e) = error {
            out.error = Some(e.to_string());
            return out;
        }
        out.sent += batch.len();
        out.forms
            .extend(spoken::parse_spoken_forms(&text, batch, limits));
    }
    out
}

/// What one call outside a session produced.
struct OneShot {
    text: String,
    /// The usage recorded: as reported, the worst case when the request
    /// may have reached the API without a reported usage, zero when it
    /// provably did not or the API refused it.
    usage: TurnUsage,
    cost_usd: f64,
    error: Option<LlmError>,
}

impl AnthropicProvider {
    /// The agent for calls outside a session, built once so later calls
    /// reuse its idle connection. Same settings as [`Self::agent`].
    fn shared_agent(&self) -> ureq::Agent {
        self.shared.get_or_init(|| self.agent()).clone()
    }

    /// One streamed call outside any session, on the same transport as a
    /// session turn ([`run_turn`]: no retry, no redirect, the agent's
    /// timeouts), recorded in the spend guard's ledger. The caller has
    /// checked the guard. A cancel stops reading at once; the call is then
    /// recorded at the worst case, since it may have reached the API.
    fn one_shot(
        &self,
        agent: &ureq::Agent,
        key: &Arc<ApiKey>,
        prices: &PriceCard,
        body: String,
        max_tokens: u32,
        cancel: Option<&CancelToken>,
    ) -> OneShot {
        let est_input = (body.len() as u64).div_ceil(3);
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let url = format!("{}/v1/messages", self.cfg.base());
        let (a, k, flag) = (agent.clone(), Arc::clone(key), Arc::clone(&abort));
        let spawned = std::thread::Builder::new()
            .name("reflex-anthropic-call".into())
            .spawn(move || run_turn(a, url, k, body.into_bytes(), flag, tx));
        if spawned.is_err() {
            return OneShot {
                text: String::new(),
                usage: TurnUsage::default(),
                cost_usd: 0.0,
                error: Some(LlmError::Provider(
                    "anthropic: cannot start a thread".into(),
                )),
            };
        }
        let mut decoder = SseDecoder::new();
        let mut fold = StreamFold::new();
        let mut text = String::new();
        // The failure, and whether the request may have reached the API.
        let mut failed: Option<(LlmError, bool)> = None;
        'read: loop {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                abort.store(true, Ordering::SeqCst);
                failed = Some((LlmError::Cancelled, true));
                break;
            }
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Chunk::Headers) => {}
                Ok(Chunk::Bytes(b)) => {
                    let events = match decoder.push(&b) {
                        Ok(ev) => ev,
                        Err(e) => {
                            failed = Some((e, true));
                            break;
                        }
                    };
                    for ev in &events {
                        match fold.apply(ev) {
                            Ok(Some(StreamItem::Text(t))) => text.push_str(&t),
                            Ok(_) => {}
                            Err(e) => {
                                failed = Some((e, true));
                                break 'read;
                            }
                        }
                    }
                    if fold.is_done() {
                        break;
                    }
                }
                Ok(Chunk::End) => {
                    failed = Some((
                        LlmError::Provider("anthropic: stream ended early".into()),
                        true,
                    ));
                    break;
                }
                Ok(Chunk::HttpError(e)) => {
                    failed = Some((e, false));
                    break;
                }
                Ok(Chunk::Failed { error, sent }) => {
                    failed = Some((error, sent));
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    failed = Some((
                        LlmError::Provider("anthropic: stream thread ended".into()),
                        true,
                    ));
                    break;
                }
            }
        }
        if failed.is_some() {
            abort.store(true, Ordering::SeqCst);
        }
        let (usage, error) = match failed {
            None => (fold.usage(), None),
            Some((e, false)) => (TurnUsage::default(), Some(e)),
            Some((e, true)) => {
                // Fail closed: count the most the call could have cost.
                let mut u = fold.usage();
                u.output_tokens = u.output_tokens.max(u64::from(max_tokens));
                if u.prompt_tokens() == 0 {
                    u.input_tokens = est_input;
                }
                (u, Some(e))
            }
        };
        let mut cost_usd = 0.0;
        if usage != TurnUsage::default() {
            cost_usd = prices.cost(&usage);
            let at = now_unix_ms();
            // A ledger write error is not a reason to lose the answer; the
            // spend is still counted in memory.
            let _ = self.guard.record(SpendRecord {
                at_unix_ms: at,
                model: self.cfg.model.clone(),
                request: at,
                usage,
                cost_usd,
            });
        }
        if error.is_some() {
            text.clear();
        }
        OneShot {
            text,
            usage,
            cost_usd,
            error,
        }
    }

    /// Asks the model which of `options` the request means, or none (D38).
    /// It only picks: it never writes steps, and nothing it says is
    /// trusted beyond the list (see [`pick::parse_pick`]).
    ///
    /// Sent: the request text and, per option, its id, sentence, up to
    /// three phrases and its slot names ([`pick::request_body`]). Nothing
    /// else.
    ///
    /// The same rules as a planning turn: the spend guard is checked on
    /// the worst case before anything is sent and the call is recorded in
    /// its ledger; one HTTP path ([`run_turn`]), no retry, no redirect.
    /// The call counts as planning for [`SpendGuard::planning_busy`]. A
    /// model with no listed price is refused. `cancel` stops it at once,
    /// with `LlmError::Cancelled`.
    pub fn pick_routine(
        &self,
        request: &str,
        options: &[RoutineOption],
        cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        let body = pick::request_body(&self.cfg, request, options)
            .map_err(PickError::Input)?
            .to_string();
        if cancel.is_cancelled() {
            return Err(PickError::Llm(LlmError::Cancelled));
        }
        let Some(prices) = self.cfg.prices else {
            return Err(PickError::Llm(LlmError::Provider(
                "anthropic: no listed price for this model; nothing sent".into(),
            )));
        };
        self.guard
            .check(worst_case_cost(&prices, body.len(), PICK_MAX_TOKENS))
            .map_err(PickError::Budget)?;
        let key = Arc::new(self.keys.key(PROVIDER_NAME).map_err(PickError::Llm)?);
        let _planning = self.guard.planning_turn();
        let shot = self.one_shot(
            &self.shared_agent(),
            &key,
            &prices,
            body,
            PICK_MAX_TOKENS,
            Some(cancel),
        );
        let usage = shot.usage.to_llm_usage(Some(&prices));
        if let Some(e) = shot.error {
            return Err(PickError::Llm(e));
        }
        let v = pick::parse_pick(&shot.text, request, options);
        Ok(RoutinePick {
            routine: v.routine,
            slots: v.slots,
            rejected: v.rejected,
            usage,
        })
    }
}
