//! The loop both planners share: send a turn, parse deltas, validate each
//! line, hand events to the caller, send its feedback back, re-plan after a
//! failed check, and keep the session warm across requests.

use crate::parser::{LineParser, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STEPS};
use crate::prompt::{self, TurnLimits};
use crate::validate::Validator;
use crate::vocabulary::Vocabulary;
use crate::wire::{LineError, WireLine};
use reflex_types::{
    now_unix_ms, AppMap, CancelToken, Feedback, LlmError, LlmProvider, LlmSession, LlmUsage,
    Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, PlanTiming, SessionConfig,
    SessionInput, SessionOutput, Store,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Settings shared by both planners. Every limit is a bound on what a
/// runaway or hostile model can make the planner do.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannerConfig {
    /// Upper bound on output tokens per turn, passed to the provider.
    pub max_tokens: u32,
    /// Longest output line accepted, in bytes.
    pub max_line_bytes: usize,
    /// Most step lines accepted in one request. One more fails the request
    /// with [`PlanError::Malformed`].
    pub max_steps: usize,
    /// Invalid lines tolerated in one request. Reaching this number fails
    /// the request with [`PlanError::Malformed`]; below it, the model is
    /// told and may correct itself.
    pub max_invalid_lines: usize,
    /// Re-plans after a failed check in one request. A failed check beyond
    /// this ends the request.
    pub max_replans: usize,
    /// Model turns in one request, re-plans and continuations included.
    pub max_turns: usize,
    /// How long one `recv` waits. The cancel token is checked between
    /// calls, so this bounds how late a cancellation is noticed.
    pub poll: Duration,
    /// A turn that produces nothing for this long fails.
    pub idle_timeout: Duration,
    /// Prompt limits: tree node budget and untrusted block size.
    pub limits: TurnLimits,
    /// URL schemes allowed in `open` steps besides `http`, `https` and the
    /// target app map's schemes. Denied schemes are ignored.
    pub extra_url_schemes: Vec<String>,
    /// Most a request may cost, in US dollars, as the provider reports it
    /// in `LlmUsage::cost_usd` (an estimate from listed prices). Checked
    /// after each model turn: when reached, no further turn is sent and the
    /// request fails. `None`, or a provider that reports no cost, means no
    /// limit.
    pub max_request_cost_usd: Option<f64>,
    /// Realtime backend only: screen frames may be sent to the provider.
    /// False by default, and while false the realtime planner refuses to
    /// plan, so frames never leave the machine by default.
    pub allow_frames: bool,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        PlannerConfig {
            max_tokens: 2048,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_steps: DEFAULT_MAX_STEPS,
            max_invalid_lines: 3,
            max_replans: 2,
            max_turns: 8,
            poll: Duration::from_millis(20),
            idle_timeout: Duration::from_secs(30),
            limits: TurnLimits::default(),
            extra_url_schemes: Vec::new(),
            max_request_cost_usd: Some(0.02),
            allow_frames: false,
        }
    }
}

/// One frame sent to the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSent {
    /// The frame's capture time, in Unix milliseconds.
    pub captured_unix_ms: u64,
    /// From capture to the frame having been handed to the session, in
    /// microseconds, on the wall clock. Capture time has millisecond
    /// resolution, so this is accurate to about a millisecond. Compare it
    /// with the 30 ms target; it is not a claim that the target is met.
    pub capture_to_sent_us: u64,
}

/// What happened during the last `plan` call. Filled on success and on
/// failure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanStats {
    /// Steps handed to the caller.
    pub steps: usize,
    /// Lines that were not used: bad JSON, bad shape, failed validation,
    /// too long.
    pub invalid_lines: usize,
    /// Why each invalid line was refused, in order.
    pub rejections: Vec<String>,
    /// Steps the model wrote in show-me mode, dropped.
    pub dropped_steps: usize,
    /// Steps discarded after a failed check, from the rest of the turn the
    /// failure made stale.
    pub discarded_steps: usize,
    /// Re-plans after a failed check.
    pub replans: usize,
    /// Turns ended early with [`reflex_types::LlmSession::cancel_turn`]
    /// after a failed check, a stop or a cancel, instead of being read to
    /// the end and dropped.
    pub turns_cancelled: usize,
    /// True when a failed check came after the last allowed re-plan.
    pub replans_exhausted: bool,
    /// Model turns: commits sent.
    pub turns: usize,
    /// Network round trip, measured once on the session at the start.
    pub transport: Option<Duration>,
    /// Building and sending the first turn.
    pub observation: Option<Duration>,
    /// Reconnects after a dropped session (realtime only, at most one).
    pub reconnects: usize,
    /// How long the reconnect took: the connection clock again.
    pub reconnect_time: Option<Duration>,
    /// Frames sent, in order (realtime only).
    pub frames: Vec<FrameSent>,
}

/// The warm session and its state, kept between requests.
#[derive(Default)]
pub(crate) struct Slot {
    pub session: Option<Box<dyn LlmSession>>,
    /// The previous request ended before its turn did. The rest of that
    /// turn is read and dropped before the next request.
    pub needs_drain: bool,
    pub last_connect: Option<Duration>,
    /// A request holds the session. The slot lock is not held while a
    /// request runs, so `on_event` may call back into the planner.
    pub busy: bool,
}

/// The configuration a session is opened with.
pub fn session_config(backend: PlanBackend, config: &PlannerConfig) -> SessionConfig {
    SessionConfig {
        system: prompt::system_prompt(backend),
        max_tokens: config.max_tokens,
        json_schema: Some(crate::wire::line_schema()),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn us(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

fn now_unix_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// `after - before`, clamped at zero.
pub fn usage_diff(after: &LlmUsage, before: &LlmUsage) -> LlmUsage {
    LlmUsage {
        calls: after.calls.saturating_sub(before.calls),
        tokens_in: after.tokens_in.saturating_sub(before.tokens_in),
        tokens_out: after.tokens_out.saturating_sub(before.tokens_out),
        cost_usd: match (after.cost_usd, before.cost_usd) {
            (Some(a), b) => Some((a - b.unwrap_or(0.0)).max(0.0)),
            (None, _) => None,
        },
    }
}

/// The part both planners share: provider, settings, warm session, stats.
pub(crate) struct Core {
    pub provider: Arc<dyn LlmProvider>,
    pub config: PlannerConfig,
    pub backend: PlanBackend,
    pub store: Option<Arc<dyn Store>>,
    pub slot: Mutex<Slot>,
    pub stats: Mutex<PlanStats>,
    /// Held for the whole of a request, so requests on one planner run one
    /// at a time on its one session.
    run_lock: Mutex<()>,
}

impl Core {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        config: PlannerConfig,
        backend: PlanBackend,
    ) -> Self {
        Core {
            provider,
            config,
            backend,
            store: None,
            slot: Mutex::new(Slot::default()),
            stats: Mutex::new(PlanStats::default()),
            run_lock: Mutex::new(()),
        }
    }

    pub fn open(&self, cancel: &CancelToken) -> Result<(Box<dyn LlmSession>, Duration), LlmError> {
        let started = Instant::now();
        let session = self
            .provider
            .connect(&session_config(self.backend, &self.config), cancel)?;
        Ok((session, started.elapsed()))
    }

    /// Opens the session unless one is open. Zero when one was open.
    pub fn connect(&self, cancel: &CancelToken) -> Result<Duration, PlanError> {
        let mut slot = lock(&self.slot);
        if slot.session.is_some() || slot.busy {
            return Ok(Duration::ZERO);
        }
        let (session, took) = self.open(cancel)?;
        slot.session = Some(session);
        slot.needs_drain = false;
        slot.last_connect = Some(took);
        Ok(took)
    }

    pub fn connected(&self) -> bool {
        let slot = lock(&self.slot);
        slot.session.is_some() || slot.busy
    }

    pub fn connection_time(&self) -> Option<Duration> {
        lock(&self.slot).last_connect
    }

    pub fn disconnect(&self) {
        let mut slot = lock(&self.slot);
        if let Some(mut s) = slot.session.take() {
            s.close();
        }
        slot.needs_drain = false;
    }

    pub fn last_stats(&self) -> PlanStats {
        lock(&self.stats).clone()
    }

    fn validator(&self, request: &PlanRequest) -> Validator {
        let stored: Option<AppMap> = match (&request.app_map, &self.store, &request.app) {
            (None, Some(store), Some(app)) => store.app_map(app).ok().flatten(),
            _ => None,
        };
        let map = request.app_map.as_ref().or(stored.as_ref());
        let v = Validator::new(map, &self.config.extra_url_schemes);
        match &self.store {
            Some(store) => v.with_store(Arc::clone(store)),
            None => v,
        }
    }

    /// Runs one request on the warm session. `reconnect` allows one
    /// reconnect after a drop.
    pub fn run(
        &self,
        request: &PlanRequest,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
        reconnect: bool,
        vocabulary: Option<&Vocabulary>,
    ) -> Result<LlmUsage, PlanError> {
        let _one_at_a_time = lock(&self.run_lock);
        let (session, needs_drain) = {
            let mut slot = lock(&self.slot);
            let Some(session) = slot.session.take() else {
                *lock(&self.stats) = PlanStats::default();
                return Err(PlanError::NotConnected);
            };
            slot.busy = true;
            (session, slot.needs_drain)
        };
        let base = session.usage();
        let mut run = Run {
            core: self,
            session: Some(session),
            request,
            vocabulary,
            observer,
            cancel,
            on_event,
            validator: self.validator(request),
            parser: LineParser::new(self.config.max_line_bytes, self.config.max_steps),
            stats: PlanStats::default(),
            needs_drain,
            reconnect,
            t_ref: Instant::now(),
            observation_us: None,
            transport_us: None,
            delivered: Vec::new(),
            usage_acc: LlmUsage::default(),
            usage_base: base,
            reconnected: None,
        };
        let result = run.go();
        let mut slot = lock(&self.slot);
        slot.busy = false;
        if let Some(took) = run.reconnected {
            slot.last_connect = Some(took);
        }
        let mut usage = run.usage_acc;
        if let Some(s) = &run.session {
            usage.add(&usage_diff(&s.usage(), &run.usage_base));
        }
        slot.session = run.session.take();
        slot.needs_drain = run.needs_drain && slot.session.is_some();
        *lock(&self.stats) = std::mem::take(&mut run.stats);
        result.map(|()| usage)
    }
}

/// Why the loop stopped reading a turn.
enum Flow {
    /// The model wrote `{"done": true}`.
    Done,
    /// The caller said stop or not confirmed, or re-plans ran out.
    Stop,
    /// The turn ended. `lines` lines were read in it.
    Ended { lines: usize },
    /// A check failed: re-plan with this explanation.
    Replan(String),
}

enum Fail {
    /// The session closed under us.
    Dropped,
    Plan(PlanError),
}

impl From<PlanError> for Fail {
    fn from(e: PlanError) -> Self {
        Fail::Plan(e)
    }
}

fn llm(e: LlmError) -> Fail {
    match e {
        LlmError::Closed => Fail::Dropped,
        other => Fail::Plan(PlanError::Llm(other)),
    }
}

struct Run<'a> {
    core: &'a Core,
    session: Option<Box<dyn LlmSession>>,
    request: &'a PlanRequest,
    vocabulary: Option<&'a Vocabulary>,
    observer: &'a dyn Observer,
    cancel: &'a CancelToken,
    on_event: &'a mut dyn FnMut(PlanEvent) -> Feedback,
    validator: Validator,
    parser: LineParser,
    stats: PlanStats,
    needs_drain: bool,
    reconnect: bool,
    t_ref: Instant,
    observation_us: Option<u64>,
    transport_us: Option<u64>,
    /// Steps handed over so far and what came of them, for a resume note.
    delivered: Vec<String>,
    usage_acc: LlmUsage,
    usage_base: LlmUsage,
    reconnected: Option<Duration>,
}

impl Run<'_> {
    fn cfg(&self) -> &PlannerConfig {
        &self.core.config
    }

    fn realtime(&self) -> bool {
        self.core.backend == PlanBackend::Realtime
    }

    fn session(&mut self) -> Result<&mut Box<dyn LlmSession>, Fail> {
        self.session.as_mut().ok_or(Fail::Dropped)
    }

    fn go(&mut self) -> Result<(), PlanError> {
        let mut start: Option<Option<String>> = Some(None);
        let mut first = true;
        loop {
            let step = self.advance(&mut start, &mut first);
            match step {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(Fail::Plan(e)) => return Err(e),
                Err(Fail::Dropped) => {
                    self.reopen()?;
                    start = Some(Some(self.resume_note()));
                }
            }
        }
    }

    /// One step of the outer loop. `Ok(true)` when the request is over.
    fn advance(
        &mut self,
        start: &mut Option<Option<String>>,
        first: &mut bool,
    ) -> Result<bool, Fail> {
        if self.needs_drain {
            self.drain()?;
        }
        if *first {
            *first = false;
            let rtt = self.session()?.round_trip();
            match rtt {
                Ok(d) => {
                    self.stats.transport = Some(d);
                    self.transport_us = Some(us(d));
                }
                Err(LlmError::Closed) => return Err(Fail::Dropped),
                Err(_) => {}
            }
        }
        if let Some(note) = start.take() {
            self.start_turn(note)?;
        }
        match self.read_turn()? {
            Flow::Done | Flow::Stop | Flow::Ended { lines: 0 } => Ok(true),
            Flow::Ended { .. } => {
                if self.stats.turns >= self.cfg().max_turns {
                    return Ok(true);
                }
                self.check_cost()?;
                let t0 = Instant::now();
                self.send_changed_frame()?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
            Flow::Replan(why) => {
                if self.stats.turns >= self.cfg().max_turns {
                    return Ok(true);
                }
                self.check_cost()?;
                self.stats.replans += 1;
                let t0 = Instant::now();
                let tree = self.target_tree();
                let text = prompt::feedback_text(
                    self.delivered.len(),
                    &Feedback::CheckFailed(why),
                    tree.as_ref(),
                    now_unix_ms(),
                    self.cfg().limits,
                );
                self.send_text(text)?;
                self.send_changed_frame()?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
        }
    }

    /// The target app's tree. A tree of any other app is never sent: when
    /// the request names an app and the observer returns another app's
    /// tree, the model is told no tree is available.
    fn target_tree(&self) -> Option<reflex_types::AxTree> {
        let tree = self.observer.tree()?;
        match &self.request.app {
            Some(app) if *app != tree.app => None,
            _ => Some(tree),
        }
    }

    /// Fails the request when what it has cost reaches
    /// `max_request_cost_usd`.
    fn check_cost(&mut self) -> Result<(), Fail> {
        let Some(limit) = self.cfg().max_request_cost_usd else {
            return Ok(());
        };
        let mut spent = self.usage_acc;
        if let Some(s) = &self.session {
            spent.add(&usage_diff(&s.usage(), &self.usage_base));
        }
        match spent.cost_usd {
            Some(c) if c >= limit => Err(Fail::Plan(PlanError::Llm(LlmError::Provider(format!(
                "request budget reached: ${c:.4} of ${limit:.4}"
            ))))),
            _ => Ok(()),
        }
    }

    fn reopen(&mut self) -> Result<(), PlanError> {
        if let Some(old) = self.session.take() {
            self.usage_acc
                .add(&usage_diff(&old.usage(), &self.usage_base));
        }
        if !self.reconnect || self.stats.reconnects >= 1 {
            self.needs_drain = false;
            return Err(PlanError::Llm(LlmError::Closed));
        }
        let (session, took) = self.core.open(self.cancel)?;
        self.usage_base = session.usage();
        self.session = Some(session);
        self.stats.reconnects += 1;
        self.stats.reconnect_time = Some(took);
        self.reconnected = Some(took);
        self.needs_drain = false;
        self.parser.finish();
        // The new session has seen no frame: the next one must go out even
        // if the screen is unchanged.
        self.observer.forget_frames();
        Ok(())
    }

    /// Asks the provider to stop the turn in progress. True when it did;
    /// then nothing of the turn is left to read. False when the provider
    /// cannot (`Unsupported`) or the call failed: the caller falls back to
    /// reading and dropping the rest of the turn.
    fn try_cancel_turn(&mut self) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        match session.cancel_turn() {
            Ok(()) => {
                self.stats.turns_cancelled += 1;
                self.parser.finish();
                self.needs_drain = false;
                true
            }
            Err(_) => false,
        }
    }

    fn resume_note(&self) -> String {
        if self.delivered.is_empty() {
            return String::new();
        }
        let mut t = format!(
            "NOTE: the connection dropped and was reopened. {} step(s) of this request already \
             ran; do not repeat them unless the state below shows they did not take effect:\n",
            self.delivered.len()
        );
        for d in &self.delivered {
            t.push_str(d);
            t.push('\n');
        }
        t
    }

    fn send_text(&mut self, text: String) -> Result<(), Fail> {
        let input = SessionInput::Text {
            at_unix_ms: now_unix_ms(),
            text,
        };
        self.session()?.send(input).map_err(llm)
    }

    fn commit(&mut self) -> Result<(), Fail> {
        self.session()?.commit().map_err(llm)?;
        self.stats.turns += 1;
        self.t_ref = Instant::now();
        Ok(())
    }

    /// Realtime only: sends a frame when the observer has a changed one.
    fn send_changed_frame(&mut self) -> Result<(), Fail> {
        if !self.realtime() {
            return Ok(());
        }
        let Some(frame) = self.observer.changed_frame() else {
            return Ok(());
        };
        let captured = frame.captured_unix_ms;
        self.session()?
            .send(SessionInput::Frame(frame))
            .map_err(llm)?;
        self.stats.frames.push(FrameSent {
            captured_unix_ms: captured,
            capture_to_sent_us: now_unix_us().saturating_sub(captured.saturating_mul(1000)),
        });
        Ok(())
    }

    fn start_turn(&mut self, note: Option<String>) -> Result<(), Fail> {
        let t0 = Instant::now();
        let tree = self.target_tree();
        let words = self
            .vocabulary
            .map(|v| v.lines(tree.as_ref()))
            .unwrap_or_default();
        let mut text = prompt::user_turn_with_vocabulary(
            self.request,
            tree.as_ref(),
            &words,
            self.cfg().limits,
        );
        if let Some(note) = note.filter(|n| !n.is_empty()) {
            text.push_str(&note);
        }
        if self.realtime() {
            self.send_changed_frame()?;
        }
        self.send_text(text)?;
        if self.realtime() {
            if let Some(audio) = self.request.audio.clone() {
                self.session()?
                    .send(SessionInput::Audio(audio))
                    .map_err(llm)?;
            }
        }
        self.commit()?;
        let took = t0.elapsed();
        self.observation_us = Some(us(took));
        if self.stats.observation.is_none() {
            self.stats.observation = Some(took);
        }
        Ok(())
    }

    /// Reads and drops the rest of a turn the previous request left.
    fn drain(&mut self) -> Result<(), Fail> {
        let poll = self.cfg().poll;
        let idle = self.cfg().idle_timeout;
        let mut last = Instant::now();
        loop {
            if self.cancel.is_cancelled() {
                self.try_cancel_turn();
                return Err(Fail::Plan(PlanError::Llm(LlmError::Cancelled)));
            }
            match self.session()?.recv(poll) {
                Ok(SessionOutput::TurnDone) => break,
                Ok(SessionOutput::Closed) | Err(LlmError::Closed) => return Err(Fail::Dropped),
                Ok(SessionOutput::Delta(_)) => last = Instant::now(),
                Ok(SessionOutput::Idle) if last.elapsed() > idle => break,
                Ok(SessionOutput::Idle) => {}
                Err(_) => break,
            }
        }
        self.needs_drain = false;
        Ok(())
    }

    fn read_turn(&mut self) -> Result<Flow, Fail> {
        let poll = self.cfg().poll;
        let idle = self.cfg().idle_timeout;
        let mut lines = 0;
        let mut replan: Option<String> = None;
        let mut last = Instant::now();
        loop {
            if self.cancel.is_cancelled() {
                self.needs_drain = true;
                self.try_cancel_turn();
                return Err(Fail::Plan(PlanError::Llm(LlmError::Cancelled)));
            }
            let out = self.session()?.recv(poll);
            match out {
                Ok(SessionOutput::Closed) | Err(LlmError::Closed) => return Err(Fail::Dropped),
                Err(e) => return Err(Fail::Plan(PlanError::Llm(e))),
                Ok(SessionOutput::Idle) => {
                    if last.elapsed() > idle {
                        self.needs_drain = true;
                        return Err(Fail::Plan(PlanError::Llm(LlmError::Provider(format!(
                            "no output for {} ms",
                            idle.as_millis()
                        )))));
                    }
                }
                Ok(SessionOutput::Delta(d)) => {
                    last = Instant::now();
                    for item in self.parser.push(d.as_bytes()) {
                        lines += 1;
                        match self.handle(item, &mut replan)? {
                            None => {}
                            // The turn is still running. Stop it if the
                            // provider can; otherwise discard the rest of
                            // it, here or at the start of the next request.
                            Some(Flow::Replan(why)) => {
                                if self.try_cancel_turn() {
                                    return Ok(Flow::Replan(why));
                                }
                                replan = Some(why);
                            }
                            Some(flow) => {
                                self.needs_drain = true;
                                if matches!(flow, Flow::Stop) {
                                    self.try_cancel_turn();
                                }
                                return Ok(flow);
                            }
                        }
                    }
                }
                Ok(SessionOutput::TurnDone) => {
                    for item in self.parser.finish() {
                        lines += 1;
                        if let Some(flow) = self.handle(item, &mut replan)? {
                            self.needs_drain = false;
                            return Ok(flow);
                        }
                    }
                    self.needs_drain = false;
                    return Ok(match replan {
                        Some(why) => Flow::Replan(why),
                        None => Flow::Ended { lines },
                    });
                }
            }
        }
    }

    /// Counts an invalid line. `to_model` goes back to the model and may
    /// quote its own output; `safe` holds no text from the line and is what
    /// stats and errors keep, since a caller may log them.
    fn invalid(&mut self, to_model: String, safe: String) -> Result<Option<Flow>, Fail> {
        self.stats.invalid_lines += 1;
        self.stats.rejections.push(safe.clone());
        if self.stats.invalid_lines >= self.cfg().max_invalid_lines {
            self.needs_drain = true;
            self.try_cancel_turn();
            return Err(Fail::Plan(PlanError::Malformed(format!(
                "{} invalid lines; last: {safe}",
                self.stats.invalid_lines
            ))));
        }
        self.send_text(prompt::rejection_text(&to_model))?;
        Ok(None)
    }

    fn show(&mut self, event: PlanEvent) -> Option<Flow> {
        let fb = (self.on_event)(event);
        matches!(fb, Feedback::Stop | Feedback::NotConfirmed).then_some(Flow::Stop)
    }

    fn handle(
        &mut self,
        item: Result<WireLine, LineError>,
        replan: &mut Option<String>,
    ) -> Result<Option<Flow>, Fail> {
        let line = match item {
            Err(LineError::TooManySteps { limit }) => {
                self.needs_drain = true;
                self.try_cancel_turn();
                return Err(Fail::Plan(PlanError::Malformed(format!(
                    "more than {limit} steps in one request"
                ))));
            }
            Err(_) if replan.is_some() => return Ok(None),
            Err(e) => return self.invalid(e.to_string(), e.safe_message()),
            Ok(line) => line,
        };
        if replan.is_some() {
            if matches!(line, WireLine::Step(_)) {
                self.stats.discarded_steps += 1;
            }
            return Ok(None);
        }
        match line {
            WireLine::Done => Ok(Some(Flow::Done)),
            WireLine::Reply(text) => Ok(self.show(PlanEvent::Reply(text))),
            WireLine::Annotate(a) => match self.validator.annotation(&a) {
                Err(r) => self.invalid(r.0.clone(), r.0),
                Ok(()) => Ok(self.show(PlanEvent::Annotate(a))),
            },
            WireLine::Step(step) => {
                if self.request.show_only {
                    self.stats.dropped_steps += 1;
                    self.send_text(prompt::SHOW_ME_DROPPED.to_owned())?;
                    return Ok(None);
                }
                if let Err(r) = self.validator.step(&step) {
                    return self.invalid(r.0.clone(), r.0);
                }
                let since = self.t_ref.elapsed();
                let transport = self.stats.transport.unwrap_or_default();
                let timing = PlanTiming {
                    observation_us: self.observation_us,
                    transport_us: self.transport_us,
                    inference_us: Some(us(since.saturating_sub(transport))),
                };
                // Kept for a resume note after a reconnect. Redacted: the
                // planner cannot know whether the target is secure.
                let summary = serde_json::to_string(&step.action.redacted()).unwrap_or_default();
                self.stats.steps += 1;
                let index = self.stats.steps;
                let fb = (self.on_event)(PlanEvent::Step { step, timing });
                self.delivered
                    .push(format!("step {index} {summary}: {}", feedback_word(&fb)));
                let t0 = Instant::now();
                match fb {
                    Feedback::Ok | Feedback::NotRun => {
                        let text = prompt::feedback_text(
                            index,
                            &fb,
                            None,
                            now_unix_ms(),
                            self.cfg().limits,
                        );
                        self.send_text(text)?;
                        self.send_changed_frame()?;
                        self.observation_us = Some(us(t0.elapsed()));
                        self.t_ref = Instant::now();
                        Ok(None)
                    }
                    Feedback::CheckFailed(why) => {
                        self.send_text(format!(
                            "[feedback] step {index}: check_failed; a fresh state follows. \
                             Stop this plan.\n"
                        ))?;
                        if self.stats.replans >= self.cfg().max_replans {
                            self.stats.replans_exhausted = true;
                            return Ok(Some(Flow::Stop));
                        }
                        Ok(Some(Flow::Replan(why)))
                    }
                    Feedback::NotConfirmed | Feedback::Stop => {
                        let text = prompt::feedback_text(
                            index,
                            &fb,
                            None,
                            now_unix_ms(),
                            self.cfg().limits,
                        );
                        self.send_text(text)?;
                        Ok(Some(Flow::Stop))
                    }
                }
            }
        }
    }
}

fn feedback_word(fb: &Feedback) -> &'static str {
    match fb {
        Feedback::Ok => "ok",
        Feedback::CheckFailed(_) => "check_failed",
        Feedback::NotConfirmed => "not_confirmed",
        Feedback::NotRun => "not_run",
        Feedback::Stop => "stop",
    }
}
