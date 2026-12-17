//! The HTTP transport of an OpenAI-compatible server: [`OpenAiProvider`]
//! and its session over a blocking `ureq` agent with rustls. Compiled only
//! with the `openai` feature.
//!
//! Same shape as the Claude transport: each model turn runs on its own
//! short-lived thread that sends the request and hands raw bytes to the
//! session over a channel; the caller's thread decodes them in `recv`. No
//! retry, no redirect (a redirect could carry the key to another host).
//!
//! Connection: the provider holds one agent shared by its sessions;
//! `connect` sends nothing, and [`OpenAiProvider::warm`] opens the
//! connection and checks the server ahead of a request.

use super::{chat_http_error, ChatConversation, ChatFold, ChatItem, OpenAiConfig, PROVIDER_NAME};
use crate::anthropic::{
    worst_case_cost, BudgetRefusal, PlanningTurn, SpendGuard, SpendRecord, SseDecoder,
};
use crate::keys::ApiKey;
use reflex_types::{
    now_unix_ms, CancelToken, Capabilities, LlmError, LlmProvider, LlmSession, LlmUsage,
    SessionConfig, SessionInput, SessionOutput,
};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An OpenAI-compatible chat-completions server, for the text backend.
/// See the module documentation of `reflex_plan::openai`.
///
/// The key, when the server needs one, is supplied by the caller: this
/// type never reads one from the Keychain, the environment or a file.
pub struct OpenAiProvider {
    cfg: OpenAiConfig,
    key: Option<Arc<ApiKey>>,
    guard: Arc<SpendGuard>,
    name: String,
    last_refusal: Arc<Mutex<Option<BudgetRefusal>>>,
    /// The one agent, shared by every session of this provider.
    shared: std::sync::OnceLock<ureq::Agent>,
    /// The latest [`Self::warm`]: when, and how long the round trip took.
    last_probe: Arc<Mutex<Option<(Instant, Duration)>>>,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("name", &self.name)
            .field("local", &self.cfg.is_local())
            .field("key", &self.key.as_ref().map(|_| "***"))
            .finish_non_exhaustive()
    }
}

impl OpenAiProvider {
    /// A provider with these settings and, when the server needs one, this
    /// key. Checked with [`OpenAiConfig::check`]. Uses the default spend
    /// guard ([`SpendGuard::with_defaults`]) until [`Self::with_guard`].
    pub fn new(cfg: OpenAiConfig, key: Option<ApiKey>) -> Result<Self, LlmError> {
        cfg.check()?;
        Ok(OpenAiProvider {
            name: cfg.name(),
            cfg,
            key: key.map(Arc::new),
            guard: Arc::new(SpendGuard::with_defaults()),
            last_refusal: Arc::default(),
            shared: std::sync::OnceLock::new(),
            last_probe: Arc::default(),
        })
    }

    /// Uses this spend guard, for example the one Claude uses, so both
    /// providers share one budget and one ledger.
    pub fn with_guard(mut self, guard: Arc<SpendGuard>) -> Self {
        self.guard = guard;
        self
    }

    /// The spend guard.
    pub fn guard(&self) -> &Arc<SpendGuard> {
        &self.guard
    }

    /// The settings.
    pub fn config(&self) -> &OpenAiConfig {
        &self.cfg
    }

    /// Why the spend guard refused the latest planning turn, or `None`
    /// when it passed (or the server is local, where nothing is checked).
    pub fn last_budget_refusal(&self) -> Option<BudgetRefusal> {
        self.last_refusal.lock().ok().and_then(|r| r.clone())
    }

    /// Opens (or refreshes) the connection ahead of a request and checks
    /// the server and the key: `GET {base}/models` on the shared agent.
    /// Returns the round trip. Nothing is billed and the spend guard is not
    /// involved. Call it at startup and while a routine pick runs; sessions
    /// report the latest figure as their round trip.
    pub fn warm(&self, cancel: &CancelToken) -> Result<Duration, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let rtt = probe(&self.shared_agent(), &self.cfg, self.key.as_deref())?;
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

    fn shared_agent(&self) -> ureq::Agent {
        self.shared.get_or_init(|| self.agent()).clone()
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(self.cfg.base().starts_with("https://"))
            .timeout_connect(Some(self.cfg.connect_timeout))
            .timeout_per_read(Some(self.cfg.read_timeout))
            .max_redirects(0)
            // A loopback base URL must stay on this machine: an environment
            // proxy (HTTP_PROXY, ALL_PROXY) would carry the request, key
            // included, elsewhere. That holds with `forwards_off_machine`
            // too: the local proxy, not the environment's, does the
            // forwarding. A cloud base URL keeps the environment's proxy:
            // it tunnels TLS end to end.
            .proxy(if crate::destinations::is_local_url(&self.cfg.base_url) {
                None
            } else {
                ureq::Proxy::try_from_env()
            })
            .max_idle_connections_per_host(1)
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
    LlmError::Provider(format!("{PROVIDER_NAME}: network {what}"))
}

fn never_sent(e: &ureq::Error) -> bool {
    matches!(
        e,
        ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect)
    )
}

fn header<B>(resp: &ureq::http::Response<B>, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// `GET {base}/models`: checks the server and the key and warms the
/// connection. Returns how long it took.
fn probe(
    agent: &ureq::Agent,
    cfg: &OpenAiConfig,
    key: Option<&ApiKey>,
) -> Result<Duration, LlmError> {
    let url = format!("{}/models", cfg.base());
    let t0 = Instant::now();
    let mut req = agent.get(&url);
    if let Some(k) = key {
        req = req.header("authorization", &format!("Bearer {}", k.expose()));
    }
    let resp = req.call().map_err(|e| net_error(&e))?;
    let took = t0.elapsed();
    let status = resp.status().as_u16();
    let retry = header(&resp, "retry-after");
    let body = resp
        .into_body()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|e| net_error(&e))?;
    if status != 200 {
        return Err(chat_http_error(status, &body, retry.as_deref()));
    }
    Ok(took)
}

impl LlmProvider for OpenAiProvider {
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
        // No probe here: opening a session sends nothing.
        let agent = self.shared_agent();
        Ok(Box::new(OpenAiSession {
            cfg: self.cfg.clone(),
            system: config.clone(),
            key: self.key.clone(),
            agent,
            conv: ChatConversation::new(),
            active: None,
            queued: VecDeque::new(),
            usage: LlmUsage::default(),
            closed: false,
            guard: Arc::clone(&self.guard),
            last_refusal: Arc::clone(&self.last_refusal),
            request: now_unix_ms(),
            last_probe: Arc::clone(&self.last_probe),
        }))
    }
}

enum Chunk {
    Bytes(Vec<u8>),
    HttpError(LlmError),
    Failed { error: LlmError, sent: bool },
    End,
}

struct Active {
    rx: Receiver<Chunk>,
    abort: Arc<AtomicBool>,
    decoder: SseDecoder,
    fold: ChatFold,
    max_tokens: u32,
    est_input_tokens: u64,
    _planning: PlanningTurn,
}

struct OpenAiSession {
    cfg: OpenAiConfig,
    system: SessionConfig,
    key: Option<Arc<ApiKey>>,
    agent: ureq::Agent,
    conv: ChatConversation,
    active: Option<Active>,
    queued: VecDeque<SessionOutput>,
    usage: LlmUsage,
    closed: bool,
    guard: Arc<SpendGuard>,
    last_refusal: Arc<Mutex<Option<BudgetRefusal>>>,
    request: u64,
    last_probe: Arc<Mutex<Option<(Instant, Duration)>>>,
}

impl OpenAiSession {
    /// Ends the active turn: keeps the answer in the history and records
    /// the usage. A local server costs nothing and is not recorded.
    fn finish(&mut self) {
        let Some(a) = self.active.take() else {
            return;
        };
        let done = a.fold.is_done();
        if !done {
            a.abort.store(true, Ordering::SeqCst);
        }
        let (text, calls) = a.fold.assistant_message();
        self.conv.push_assistant(text, calls);
        let mut usage = a.fold.usage();
        let (input_reported, output_reported) = a.fold.usage_reported();
        if !done || !output_reported {
            // Cut short, or the server never said how much it wrote: count
            // the most it could have (fail closed).
            usage.output_tokens = usage.output_tokens.max(u64::from(a.max_tokens));
        }
        if !input_reported && usage.prompt_tokens() == 0 {
            usage.input_tokens = a.est_input_tokens;
        }
        let local = self.cfg.is_local();
        let prices = if local { None } else { self.cfg.prices };
        let mut u = usage.to_llm_usage(prices.as_ref());
        if local {
            u.cost_usd = Some(0.0);
        }
        self.usage.add(&u);
        // A turn to a server off this machine is always recorded.
        if !local {
            let _ = self.guard.record(SpendRecord {
                at_unix_ms: now_unix_ms(),
                model: self.cfg.model.clone(),
                request: self.request,
                usage,
                cost_usd: u.cost_usd.unwrap_or(0.0),
            });
        }
    }

    fn fail(&mut self, e: LlmError, may_have_reached: bool) -> LlmError {
        if may_have_reached {
            self.finish();
        } else {
            self.active = None;
            self.conv.drop_last_user();
        }
        e
    }

    fn take(&mut self, items: Vec<ChatItem>) {
        let mut text = String::new();
        let mut done = false;
        for item in items {
            match item {
                // NUL never reaches the planner from the model: it marks
                // the provider's own output-limit notice.
                ChatItem::Text(t) => text.extend(t.chars().filter(|&c| c != '\0')),
                ChatItem::Done => done = true,
            }
        }
        if !text.is_empty() {
            self.queued.push_back(SessionOutput::Delta(text));
        }
        if done {
            let cut = self
                .active
                .as_ref()
                .is_some_and(|a| a.fold.finish_reason() == Some("length"));
            self.finish();
            if cut {
                self.queued
                    .push_back(SessionOutput::Delta(crate::OUTPUT_LIMIT_MARK.to_owned()));
            }
            self.queued.push_back(SessionOutput::TurnDone);
        }
    }

    fn take_bytes(&mut self, bytes: &[u8]) -> Result<(), LlmError> {
        let Some(a) = self.active.as_mut() else {
            return Ok(());
        };
        let events = a
            .decoder
            .push(bytes)
            .map_err(|_| LlmError::Provider(format!("{PROVIDER_NAME}: malformed stream")))?;
        let mut items = Vec::new();
        for ev in &events {
            items.extend(a.fold.apply(ev)?);
        }
        self.take(items);
        Ok(())
    }
}

fn run_turn(
    agent: ureq::Agent,
    url: String,
    key: Option<Arc<ApiKey>>,
    body: Vec<u8>,
    abort: Arc<AtomicBool>,
    tx: Sender<Chunk>,
) {
    let mut req = agent
        .post(&url)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream");
    if let Some(k) = &key {
        req = req.header("authorization", &format!("Bearer {}", k.expose()));
    }
    let resp = match req.send(&body[..]) {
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
        let _ = tx.send(Chunk::HttpError(chat_http_error(
            status,
            &body,
            retry.as_deref(),
        )));
        return;
    }
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        if abort.load(Ordering::SeqCst) {
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = tx.send(Chunk::End);
                return;
            }
            Ok(n) => {
                let _ = tx.send(Chunk::Bytes(buf[..n].to_vec()));
            }
            Err(_) => {
                let _ = tx.send(Chunk::Failed {
                    error: LlmError::Provider(format!(
                        "{PROVIDER_NAME}: network error while streaming"
                    )),
                    sent: true,
                });
                return;
            }
        }
    }
}

impl LlmSession for OpenAiSession {
    fn send(&mut self, input: SessionInput) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        match input {
            SessionInput::Text { text, .. } => {
                self.conv.push_text(text);
                Ok(())
            }
            SessionInput::Audio(_) => Err(LlmError::Unsupported(format!(
                "{PROVIDER_NAME} text backend: audio is never sent"
            ))),
            SessionInput::Frame(_) => Err(LlmError::Unsupported(format!(
                "{PROVIDER_NAME} text backend: frames are never sent"
            ))),
        }
    }

    fn commit(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        if self.active.is_some() {
            self.finish();
        }
        self.queued.clear();
        if !self.conv.commit_user() {
            return Err(LlmError::Provider(format!(
                "{PROVIDER_NAME}: nothing to send"
            )));
        }
        self.conv.trim(self.cfg.max_history_bytes);
        let body = self.conv.request_body(&self.cfg, &self.system).to_string();
        let max_tokens = self.cfg.max_tokens(&self.system);
        if !self.cfg.is_local() {
            // `check` refused a cloud server without prices at `new`.
            let Some(prices) = &self.cfg.prices else {
                self.conv.drop_last_user();
                return Err(LlmError::Provider(format!(
                    "{PROVIDER_NAME}: no prices for a cloud server; nothing sent"
                )));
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
        }
        let est_input_tokens = (body.len() as u64).div_ceil(3);
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let url = format!("{}/chat/completions", self.cfg.base());
        let (agent, key, flag) = (self.agent.clone(), self.key.clone(), Arc::clone(&abort));
        std::thread::Builder::new()
            .name("reflex-openai-turn".into())
            .spawn(move || run_turn(agent, url, key, body.into_bytes(), flag, tx))
            .map_err(|_| LlmError::Provider(format!("{PROVIDER_NAME}: cannot start a thread")))?;
        self.active = Some(Active {
            rx,
            abort,
            decoder: SseDecoder::new(),
            fold: ChatFold::new(),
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
                Ok(Chunk::Bytes(b)) => {
                    if let Err(e) = self.take_bytes(&b) {
                        return Err(self.fail(e, true));
                    }
                }
                Ok(Chunk::End) => {
                    // Some servers end the stream after `finish_reason`
                    // without `[DONE]`: that is a complete answer.
                    if a.fold.finish_reason().is_some() {
                        let items = a.fold.complete();
                        self.take(items);
                        continue;
                    }
                    return Err(self.fail(
                        LlmError::Provider(format!("{PROVIDER_NAME}: stream ended early")),
                        true,
                    ));
                }
                Ok(Chunk::HttpError(e)) => return Err(self.fail(e, false)),
                Ok(Chunk::Failed { error, sent }) => return Err(self.fail(error, sent)),
                Err(RecvTimeoutError::Timeout) => return Ok(SessionOutput::Idle),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.fail(
                        LlmError::Provider(format!("{PROVIDER_NAME}: stream thread ended")),
                        true,
                    ));
                }
            }
        }
    }

    fn cancel_turn(&mut self) -> Result<(), LlmError> {
        if self.active.is_some() {
            self.finish();
        }
        self.queued.clear();
        Ok(())
    }

    fn round_trip(&mut self) -> Result<Duration, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        self.request = now_unix_ms();
        self.guard.note_planning();
        // Never sends anything: the provider's latest `warm` figure.
        match self.last_probe.lock().ok().and_then(|p| *p) {
            Some((_, rtt)) => Ok(rtt),
            None => Err(LlmError::Unsupported(format!(
                "{PROVIDER_NAME}: no round trip measured; call warm"
            ))),
        }
    }

    fn usage(&self) -> LlmUsage {
        self.usage
    }

    fn close(&mut self) {
        if self.active.is_some() {
            self.finish();
        }
        self.closed = true;
    }
}
