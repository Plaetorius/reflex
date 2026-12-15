//! `ScriptedProvider`: an [`LlmProvider`] test double that replays scripts.
//!
//! No network. Each [`LlmSession::commit`] starts the next scripted turn: the
//! next queued [`Turn`], or else the output of the reactor closure, which
//! sees every input sent so far and can continue after being told a step
//! passed or failed. A turn is a list of [`ScriptItem`]s: deltas, delays,
//! failures and drops. Unless a turn ends in a failure or a drop, the
//! session reports [`SessionOutput::TurnDone`] after its last item.
//!
//! Everything sent to any session is recorded in a shared log, so a test
//! can assert exactly what would have left the machine.

use reflex_types::{
    CancelToken, Capabilities, LlmError, LlmProvider, LlmSession, LlmUsage, SessionConfig,
    SessionInput, SessionOutput,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One item of a scripted turn.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptItem {
    /// A piece of output text.
    Delta(String),
    /// Nothing arrives for this long. `recv` sleeps through it, returning
    /// [`SessionOutput::Idle`] at each timeout it crosses.
    Delay(Duration),
    /// `recv` fails with this error. The turn ends there.
    Fail(LlmError),
    /// The connection drops: `recv` returns [`SessionOutput::Closed`] and
    /// every later call fails with [`LlmError::Closed`].
    Drop,
}

/// The output of one scripted turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    /// The items, in order.
    pub items: Vec<ScriptItem>,
}

impl Turn {
    /// An empty turn: only `TurnDone`.
    pub fn new() -> Self {
        Turn::default()
    }

    /// A turn that emits `text` as one delta.
    pub fn text(text: &str) -> Self {
        Turn::new().delta(text)
    }

    /// A turn that emits `text` in deltas of about `chunk` bytes each. A
    /// cut that would fall inside a UTF-8 character moves forward to the
    /// next character boundary, since a delta is a `String`.
    pub fn chunked(text: &str, chunk: usize) -> Self {
        Turn {
            items: split_text(text, chunk)
                .into_iter()
                .map(ScriptItem::Delta)
                .collect(),
        }
    }

    /// A turn that emits `text` cut at these byte offsets, each moved
    /// forward to a character boundary.
    pub fn split_at(text: &str, cuts: &[usize]) -> Self {
        let mut items = Vec::new();
        let mut start = 0;
        let mut cuts: Vec<usize> = cuts.to_vec();
        cuts.sort_unstable();
        for mut cut in cuts {
            cut = cut.min(text.len());
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            if cut > start {
                items.push(ScriptItem::Delta(text[start..cut].to_owned()));
                start = cut;
            }
        }
        if start < text.len() {
            items.push(ScriptItem::Delta(text[start..].to_owned()));
        }
        Turn { items }
    }

    /// Appends a delta.
    pub fn delta(mut self, text: &str) -> Self {
        self.items.push(ScriptItem::Delta(text.to_owned()));
        self
    }

    /// Appends a delay.
    pub fn delay(mut self, d: Duration) -> Self {
        self.items.push(ScriptItem::Delay(d));
        self
    }

    /// Appends a failure.
    pub fn fail(mut self, e: LlmError) -> Self {
        self.items.push(ScriptItem::Fail(e));
        self
    }

    /// Appends a dropped connection.
    pub fn drop_connection(mut self) -> Self {
        self.items.push(ScriptItem::Drop);
        self
    }
}

/// Splits text into pieces of about `chunk` bytes, on character boundaries.
pub fn split_text(text: &str, chunk: usize) -> Vec<String> {
    let chunk = chunk.max(1);
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + chunk).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        out.push(text[start..end].to_owned());
        start = end;
    }
    out
}

/// Something sent to a scripted session, as recorded in the log.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// A session was opened with this configuration.
    Connect(SessionConfig),
    /// An input.
    Input(SessionInput),
    /// A commit.
    Commit,
    /// The caller cancelled the turn in progress (only logged when the
    /// provider supports it, see [`ScriptedProvider::set_cancel_supported`]).
    CancelTurn,
    /// The session was closed by the caller.
    Close,
}

/// One log entry: which session (counted from zero in connect order) and
/// what was sent.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    /// Index of the session, in connect order.
    pub session: usize,
    /// When it was sent.
    pub at: Instant,
    /// What was sent.
    pub sent: Sent,
}

/// Decides the next turn from everything sent to this session so far.
/// Returns `None` for an empty turn.
pub type Reactor = Box<dyn FnMut(&[Sent]) -> Option<Turn> + Send>;

struct Shared {
    turns: VecDeque<Turn>,
    reactor: Option<Reactor>,
    connect_failures: VecDeque<LlmError>,
    connect_delay: Duration,
    round_trip: Duration,
    usage_per_turn: LlmUsage,
    log: Vec<LogEntry>,
    cancel_supported: bool,
    sessions: usize,
    connect_attempts: usize,
}

/// A scripted [`LlmProvider`]. Cheap to clone: clones share the script and
/// the log.
#[derive(Clone)]
pub struct ScriptedProvider {
    name: String,
    caps: Capabilities,
    shared: Arc<Mutex<Shared>>,
}

impl std::fmt::Debug for ScriptedProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedProvider")
            .field("name", &self.name)
            .field("caps", &self.caps)
            .finish()
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // A test that panicked while holding the lock leaves the data usable.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl Default for ScriptedProvider {
    fn default() -> Self {
        ScriptedProvider::new()
    }
}

impl ScriptedProvider {
    /// A provider named `scripted/fake` that accepts text only, with no
    /// turns queued, a zero round trip, and usage of one call per turn.
    pub fn new() -> Self {
        ScriptedProvider {
            name: "scripted/fake".into(),
            caps: Capabilities::default(),
            shared: Arc::new(Mutex::new(Shared {
                turns: VecDeque::new(),
                reactor: None,
                connect_failures: VecDeque::new(),
                connect_delay: Duration::ZERO,
                round_trip: Duration::ZERO,
                usage_per_turn: LlmUsage {
                    calls: 1,
                    ..LlmUsage::default()
                },
                log: Vec::new(),
                cancel_supported: false,
                sessions: 0,
                connect_attempts: 0,
            })),
        }
    }

    /// Sets the provider name.
    pub fn with_name(mut self, name: &str) -> Self {
        self.name = name.to_owned();
        self
    }

    /// Sets what sessions accept besides text. A session refuses audio or
    /// frames it does not accept, as a real one would.
    pub fn with_capabilities(mut self, caps: Capabilities) -> Self {
        self.caps = caps;
        self
    }

    /// Queues a turn, played on the next commit that has no earlier turn
    /// queued.
    pub fn push_turn(&self, turn: Turn) -> &Self {
        lock(&self.shared).turns.push_back(turn);
        self
    }

    /// Sets the reactor, used on a commit when no turn is queued.
    pub fn set_reactor(&self, reactor: impl FnMut(&[Sent]) -> Option<Turn> + Send + 'static) {
        lock(&self.shared).reactor = Some(Box::new(reactor));
    }

    /// Makes the next connects fail, one error per connect, in order.
    pub fn fail_next_connect(&self, e: LlmError) -> &Self {
        lock(&self.shared).connect_failures.push_back(e);
        self
    }

    /// Makes every connect take this long.
    pub fn set_connect_delay(&self, d: Duration) {
        lock(&self.shared).connect_delay = d;
    }

    /// The value `round_trip` reports.
    pub fn set_round_trip(&self, d: Duration) {
        lock(&self.shared).round_trip = d;
    }

    /// Usage added to a session at each commit.
    pub fn set_usage_per_turn(&self, u: LlmUsage) {
        lock(&self.shared).usage_per_turn = u;
    }

    /// Whether sessions support [`LlmSession::cancel_turn`]. Off by
    /// default: `cancel_turn` then returns `Unsupported`, as the trait's
    /// default does. On: it drops the rest of the turn at once and logs
    /// [`Sent::CancelTurn`].
    pub fn set_cancel_supported(&self, on: bool) {
        lock(&self.shared).cancel_supported = on;
    }

    /// Number of turns cancelled.
    pub fn cancels(&self) -> usize {
        self.log()
            .iter()
            .filter(|e| e.sent == Sent::CancelTurn)
            .count()
    }

    /// Everything sent to every session, in order.
    pub fn log(&self) -> Vec<LogEntry> {
        lock(&self.shared).log.clone()
    }

    /// Every input sent to every session, in order.
    pub fn inputs(&self) -> Vec<SessionInput> {
        self.log()
            .into_iter()
            .filter_map(|e| match e.sent {
                Sent::Input(i) => Some(i),
                _ => None,
            })
            .collect()
    }

    /// The text of every text input sent, in order.
    pub fn texts(&self) -> Vec<String> {
        self.inputs()
            .into_iter()
            .filter_map(|i| match i {
                SessionInput::Text { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    /// Number of commits sent.
    pub fn commits(&self) -> usize {
        self.log().iter().filter(|e| e.sent == Sent::Commit).count()
    }

    /// Sessions opened successfully.
    pub fn sessions(&self) -> usize {
        lock(&self.shared).sessions
    }

    /// Calls to `connect`, failed ones included.
    pub fn connect_attempts(&self) -> usize {
        lock(&self.shared).connect_attempts
    }
}

impl LlmProvider for ScriptedProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn connect(
        &self,
        config: &SessionConfig,
        cancel: &CancelToken,
    ) -> Result<Box<dyn LlmSession>, LlmError> {
        let (delay, failure) = {
            let mut s = lock(&self.shared);
            s.connect_attempts += 1;
            (s.connect_delay, s.connect_failures.pop_front())
        };
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        if let Some(e) = failure {
            return Err(e);
        }
        let mut s = lock(&self.shared);
        let index = s.sessions;
        s.sessions += 1;
        s.log.push(LogEntry {
            session: index,
            at: Instant::now(),
            sent: Sent::Connect(config.clone()),
        });
        Ok(Box::new(ScriptedSession {
            index,
            caps: self.caps,
            shared: Arc::clone(&self.shared),
            pending: VecDeque::new(),
            history: vec![Sent::Connect(config.clone())],
            usage: LlmUsage::default(),
            in_turn: false,
            closed: false,
        }))
    }
}

struct ScriptedSession {
    index: usize,
    caps: Capabilities,
    shared: Arc<Mutex<Shared>>,
    pending: VecDeque<ScriptItem>,
    history: Vec<Sent>,
    usage: LlmUsage,
    in_turn: bool,
    closed: bool,
}

impl ScriptedSession {
    fn record(&mut self, sent: Sent) {
        self.history.push(sent.clone());
        lock(&self.shared).log.push(LogEntry {
            session: self.index,
            at: Instant::now(),
            sent,
        });
    }
}

impl LlmSession for ScriptedSession {
    fn send(&mut self, input: SessionInput) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        match &input {
            SessionInput::Audio(_) if !self.caps.audio => {
                return Err(LlmError::Unsupported("audio".into()));
            }
            SessionInput::Frame(_) if !self.caps.frames => {
                return Err(LlmError::Unsupported("frames".into()));
            }
            _ => {}
        }
        self.record(Sent::Input(input));
        Ok(())
    }

    fn commit(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        self.record(Sent::Commit);
        let (queued, reactor) = {
            let mut s = lock(&self.shared);
            let usage = s.usage_per_turn;
            self.usage.add(&usage);
            match s.turns.pop_front() {
                Some(t) => (Some(t), None),
                None => (None, s.reactor.take()),
            }
        };
        // The reactor runs without the lock held, so it may read the log.
        let turn = match (queued, reactor) {
            (Some(t), _) => Some(t),
            (None, Some(mut r)) => {
                let t = r(&self.history);
                let mut s = lock(&self.shared);
                if s.reactor.is_none() {
                    s.reactor = Some(r);
                }
                t
            }
            (None, None) => None,
        };
        self.pending.extend(turn.unwrap_or_default().items);
        self.in_turn = true;
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<SessionOutput, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        let started = Instant::now();
        loop {
            match self.pending.pop_front() {
                Some(ScriptItem::Delta(d)) => return Ok(SessionOutput::Delta(d)),
                Some(ScriptItem::Delay(d)) => {
                    let left = timeout.saturating_sub(started.elapsed());
                    if d > left {
                        std::thread::sleep(left);
                        self.pending.push_front(ScriptItem::Delay(d - left));
                        return Ok(SessionOutput::Idle);
                    }
                    std::thread::sleep(d);
                }
                Some(ScriptItem::Fail(e)) => {
                    self.pending.clear();
                    self.in_turn = false;
                    return Err(e);
                }
                Some(ScriptItem::Drop) => {
                    self.pending.clear();
                    self.closed = true;
                    return Ok(SessionOutput::Closed);
                }
                None if self.in_turn => {
                    self.in_turn = false;
                    return Ok(SessionOutput::TurnDone);
                }
                None => {
                    std::thread::sleep(timeout);
                    return Ok(SessionOutput::Idle);
                }
            }
        }
    }

    fn cancel_turn(&mut self) -> Result<(), LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        if !lock(&self.shared).cancel_supported {
            return Err(LlmError::Unsupported("cancel_turn".into()));
        }
        self.record(Sent::CancelTurn);
        self.pending.clear();
        self.in_turn = false;
        Ok(())
    }

    fn round_trip(&mut self) -> Result<Duration, LlmError> {
        if self.closed {
            return Err(LlmError::Closed);
        }
        Ok(lock(&self.shared).round_trip)
    }

    fn usage(&self) -> LlmUsage {
        self.usage
    }

    fn close(&mut self) {
        if !self.closed {
            self.record(Sent::Close);
            self.closed = true;
        }
    }
}
