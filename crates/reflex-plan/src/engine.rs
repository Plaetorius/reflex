//! The loop both planners share: send a turn, parse deltas, validate each
//! line, hand events to the caller, send its feedback back, re-plan after a
//! failed check, and keep the session warm across requests.

use crate::context::PlanContext;
use crate::parser::{LineParser, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STEPS};
use crate::prompt::{self, TurnLimits};
use crate::validate::Validator;
use crate::wire::{LineError, WireLine};
use reflex_types::{
    now_unix_ms, AppMap, CancelToken, Feedback, LlmError, LlmProvider, LlmSession, LlmUsage,
    Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, PlanTiming, Predicate, SessionConfig,
    SessionInput, SessionOutput, SlotValues, Store,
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
    /// Invalid lines tolerated in one request. Reaching this number of
    /// refused lines (a step or goal the rules refuse) fails the request
    /// with [`PlanError::Malformed`]; format errors (not JSON, a wrong
    /// shape, a predicate that does not parse, each told its fix) are
    /// allowed one more in all. Below that, the model is told and may
    /// correct itself.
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
    /// Every step must carry a deterministic `expect`, and a `model` or
    /// `unchecked` check or a `choose` via the decision model is refused
    /// ([`crate::Validator::strict`]). Off in `Default` for older callers;
    /// on in [`PlannerConfig::step_loop`].
    pub require_expect: bool,
    /// The model must write a `{"goal": PREDICATE}` line before its first
    /// step. The planner then checks the goal itself, on a fresh tree of
    /// the target app with the model-free evaluator (`reflex_ax::proven`):
    /// when the model writes `done`, and when a turn ends with steps. The
    /// request succeeds only when the goal holds; a `done` while it does
    /// not is answered with `goal_not_reached` and a fresh tree, counted as
    /// a re-plan. Off in `Default`; on in [`PlannerConfig::step_loop`]. A
    /// goal line is checked the same way when this is off.
    pub require_goal: bool,
    /// The apps (ids or bundle ids, case ignored) whose requests may be
    /// planned, checked with [`crate::plan_allowed`] on the request's app
    /// and its map's bundle id before anything is asked, connected or
    /// sent. A request outside the list fails with
    /// [`PlanError::NotAllowed`]. `None` (the default): no list here, the
    /// caller decides; `Some` of an empty list: no app may be planned.
    pub plan_apps: Option<Vec<String>>,
    /// Realtime backend only: the apps (ids or bundle ids, case ignored)
    /// whose window may be sent as a frame. Empty by default: no frame of
    /// any app, even with [`PlannerConfig::allow_frames`]. Each frame is
    /// also refused, before capture and again after it, when the target
    /// app's tree cannot be read, is partial, belongs to another app, or
    /// holds a secure field ([`FrameRefusal`]).
    pub frame_apps: Vec<String>,
    /// Keep the model's raw output of each turn of a request, in memory,
    /// in [`PlanStats::model_output`], for a benchmark's run record. Off by
    /// default. The text is the model's own and may quote the screen: it is
    /// handed to the caller only, never logged here.
    pub keep_model_output: bool,
    /// Whether the model reasons before it writes. [`ModelThinking::Off`]
    /// by default: a plan is a few short lines, and thinking spent the
    /// output limit before the first line in measured runs. The provider
    /// is built by the caller, so this reaches Claude through
    /// [`crate::anthropic::AnthropicConfig::for_planner`]; an
    /// OpenAI-compatible server is sent no thinking setting at all.
    pub thinking: ModelThinking,
    /// The tree read after a step that came back `ok` is used again for
    /// the goal check, or the next observation, when no step ran since and
    /// it is at most this old and read in full. Zero reads afresh each time.
    pub tree_reuse_max_age: Duration,
}

/// Whether the model thinks before it answers. See
/// [`PlannerConfig::thinking`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelThinking {
    /// Thinking turned off explicitly (`{"type": "disabled"}` for Claude).
    #[default]
    Off,
    /// The model's own default (adaptive thinking on Claude).
    ModelDefault,
}

/// Most bytes of model output kept for one request with
/// [`PlannerConfig::keep_model_output`]; the rest is dropped and
/// [`ModelOutput::truncated`] set.
pub const MODEL_OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// The model's raw output, one entry per turn read, in order (turns
/// stopped early hold what arrived). Its `Debug` shows sizes only, so a
/// stats dump never prints the text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ModelOutput {
    /// The text of each turn.
    pub turns: Vec<String>,
    /// True when [`MODEL_OUTPUT_MAX_BYTES`] cut the output.
    pub truncated: bool,
}

impl std::fmt::Debug for ModelOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelOutput")
            .field("turns", &self.turns.len())
            .field("bytes", &self.bytes())
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl ModelOutput {
    /// Bytes kept, all turns together.
    pub fn bytes(&self) -> usize {
        self.turns.iter().map(String::len).sum()
    }

    fn push(&mut self, delta: &str) {
        let room = MODEL_OUTPUT_MAX_BYTES.saturating_sub(self.bytes());
        let mut take = delta.len().min(room);
        while !delta.is_char_boundary(take) {
            take -= 1;
        }
        if take < delta.len() {
            self.truncated = true;
        }
        if let Some(t) = self.turns.last_mut() {
            t.push_str(&delta[..take]);
        }
    }
}

/// Why a frame was not captured or not sent. Holds no screen text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameRefusal {
    /// [`PlannerConfig::allow_frames`] is false.
    FramesOff,
    /// The request names no target app.
    NoTargetApp,
    /// The target app is not in [`PlannerConfig::frame_apps`].
    AppNotAllowed,
    /// The target app's tree could not be read, so a secure field cannot
    /// be ruled out.
    TreeUnreadable,
    /// The tree read belongs to another app than the target.
    OtherApp,
    /// The tree was only partly read, so a secure field cannot be ruled
    /// out.
    PartialTree,
    /// The window holds a secure (password) field.
    SecureField,
}

impl std::fmt::Display for FrameRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FrameRefusal::FramesOff => "frames are off",
            FrameRefusal::NoTargetApp => "no target app",
            FrameRefusal::AppNotAllowed => "frames are not allowed for this app",
            FrameRefusal::TreeUnreadable => "the window could not be read",
            FrameRefusal::OtherApp => "the window belongs to another app",
            FrameRefusal::PartialTree => "the window was only partly read",
            FrameRefusal::SecureField => "the window holds a secure field",
        })
    }
}

/// True when the node or any node under it is a secure field, by flag or
/// by subrole.
pub fn has_secure_field(node: &reflex_types::AxNode) -> bool {
    node.secure
        || node.subrole.as_deref().is_some_and(|s| {
            s.trim_start_matches("AX")
                .eq_ignore_ascii_case("SecureTextField")
        })
        || node.children.iter().any(has_secure_field)
}

impl PlannerConfig {
    /// The settings for free step planning over the accessibility tree
    /// (the app's `fallback.plan_steps`): a goal line first and an
    /// `expect` on every step, so only deterministic code decides safety
    /// and success; hard caps of 12 steps, 6 model turns, 2 re-plans, 2
    /// invalid lines, 1,024 output tokens per turn and $0.02 per request;
    /// compact trees ([`TurnLimits::step_loop`]).
    pub fn step_loop() -> Self {
        PlannerConfig {
            max_tokens: 1024,
            max_steps: 12,
            max_invalid_lines: 2,
            max_replans: 2,
            max_turns: 6,
            limits: TurnLimits::step_loop(),
            max_request_cost_usd: Some(0.02),
            require_expect: true,
            require_goal: true,
            ..PlannerConfig::default()
        }
    }

    /// The realtime backend with the step loop's rules ([`Self::step_loop`]:
    /// goal first, `expect` on every step, the same caps) and frames on for
    /// `frame_apps` only. Frames of any other app, or of a window with a
    /// secure field, are never sent.
    pub fn realtime_loop(frame_apps: Vec<String>) -> Self {
        PlannerConfig {
            allow_frames: true,
            frame_apps,
            ..PlannerConfig::step_loop()
        }
    }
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
            require_expect: false,
            require_goal: false,
            plan_apps: None,
            frame_apps: Vec::new(),
            keep_model_output: false,
            thinking: ModelThinking::Off,
            tree_reuse_max_age: Duration::from_millis(1000),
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
    /// Steps delivered whose check could not be read (the executor's
    /// "delivered, not verified"). Not counted as re-plans.
    pub unverified_steps: usize,
    /// Later goal lines identical to the goal: accepted, nothing changes.
    pub goals_restated: usize,
    /// Later goal lines that add to the goal with `&&` (every part of the
    /// goal kept): the goal becomes the stronger one.
    pub goals_refined: usize,
    /// Later goal lines that would change or drop part of the goal: not
    /// taken (the goal stays as first written), the model is told, and the
    /// line is not counted as invalid.
    pub goals_kept: usize,
    /// Goal lines refused because the goal already held on the screen
    /// before any step ran: it could not tell a done request from one not
    /// started. Not counted as invalid.
    pub goals_already_true: usize,
    /// True when the goal could be neither proven nor refuted at the end:
    /// the tree was read in part. The request ends with
    /// `PlanError::GoalNotReached` but `goal_reached` stays `None`: done,
    /// not verified, never claimed as reached.
    pub goal_unknown: bool,
    /// Times a step left another allowed app in front, and the model was
    /// given that app's tree in a new turn.
    pub app_switches: usize,
    /// Of `invalid_lines`, those refused only for their format (not JSON,
    /// a wrong shape, a predicate that does not parse). One more of these
    /// is allowed than `max_invalid_lines`.
    pub format_errors: usize,
    /// Prose lines skipped: text that does not start with `{` (the model
    /// thinking aloud). Never run, never counted as invalid.
    pub prose_lines: usize,
    /// Lines taken after a repair of a harmless variant: an action without
    /// its `action` wrapper, `id` for `identifier` in a selector, a
    /// punctuation key spelled out.
    pub repaired_lines: usize,
    /// Turns the provider stopped at the output limit (`max_tokens`). The
    /// cut line is dropped, not counted as invalid, and the model is asked
    /// for the rest; not counted in `empty_turns` either.
    pub truncated_turns: usize,
    /// Tree reads saved: a tree read after the last step was used again
    /// ([`PlannerConfig::tree_reuse_max_age`]).
    pub trees_reused: usize,
    /// Where the time went, per phase. Durations only, no text.
    pub timings: PhaseTimings,
    /// Reply lines the model wrote.
    pub replies: usize,
    /// True when the request ended on the model's reply with no step run
    /// at all: it answered, asked or declined instead of acting. The
    /// caller shows that reply as the outcome (it holds the text, from
    /// [`reflex_types::PlanEvent::Reply`]); the stats keep no text.
    pub answered_without_steps: bool,
    /// Turns that gave nothing to do (no goal, no step, no reply: empty, or
    /// only `done`) while nothing had run, answered with one request to
    /// write the plan or say why not.
    pub empty_turns: usize,
    /// Lines left unread in a turn after an invalid line: the model is told
    /// of the invalid line and writes the rest again from there.
    pub skipped_after_invalid: usize,
    /// The model's raw output per turn, only with
    /// [`PlannerConfig::keep_model_output`] (`None` otherwise). Text from
    /// the model: for the caller's own record, never for a log.
    pub model_output: Option<ModelOutput>,
    /// True when the plan ended because the model asked for the same step
    /// again right after it was delivered, on a screen that had not
    /// changed ([`REPEATED_STEP`]).
    pub repeat_refused: bool,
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
    /// The goal predicate the model declared, as written, once it parsed.
    /// The caller may pass it to the executor's end-of-plan wait. It is
    /// model output and may quote typed text: redact it like an `expect`
    /// before it is logged.
    pub goal: Option<String>,
    /// Whether the goal held when the request ended: `None` without a
    /// goal, or when a step was not run (dry run), so it could not be
    /// checked.
    pub goal_reached: Option<bool>,
    /// Times the planner evaluated the goal on a fresh tree.
    pub goal_checks: usize,
    /// Model turns refused because the next one could pass
    /// `max_request_cost_usd` (0 or 1).
    pub budget_stops: usize,
    /// Frames not captured or not sent, and why, in order (realtime only).
    pub frames_refused: Vec<FrameRefusal>,
    /// Closer looks sent (zoomed frames).
    pub zooms: usize,
    /// Zoom lines refused: frames off, over the limit, or no closer look
    /// could be taken.
    pub zooms_refused: usize,
}

/// Most closer looks in one request.
pub const MAX_ZOOMS: usize = 2;

/// Per-phase times of one request, in milliseconds, for a benchmark.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseTimings {
    /// How long opening the session took, when this request opened it
    /// (reconnect) or it was opened before by `connect`: the connection
    /// clock. With a warmed provider this sends nothing.
    pub connect_ms: Option<u64>,
    /// The session's network round trip (the provider's latest warm-up
    /// probe); `None` when it measured none.
    pub round_trip_ms: Option<u64>,
    /// One entry per model turn, in order.
    pub turns: Vec<TurnTimes>,
    /// Each tree read from the observer, in order. Reused trees are not
    /// read and not listed.
    pub tree_reads_ms: Vec<u64>,
}

/// Times of one model turn, from its commit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnTimes {
    /// To the first output text from the provider (the first byte the
    /// planner sees; the provider's own header time is in its timings).
    pub first_output_ms: Option<u64>,
    /// To the first line that was used (parsed and valid).
    pub first_line_ms: Option<u64>,
    /// To the end of the turn, or to the point the planner stopped
    /// reading it.
    pub total_ms: u64,
    /// The provider stopped the turn at the output limit.
    pub output_limit: bool,
}

/// What a provider of this crate sends as a delta of its own, just before
/// the end of a turn the API stopped at the output limit (`max_tokens`,
/// `length`). Never model text: the providers remove NUL from the model's
/// output.
pub const OUTPUT_LIMIT_MARK: &str = "\u{0}reflex:output-limit\u{0}";

/// Most times per request a turn cut at the output limit is answered with
/// a request for the rest.
pub const MAX_TRUNCATED_TURNS: usize = 2;

/// Sent after a turn the output limit cut.
pub const TRUNCATED_TURN: &str = "[rejected] your last turn was cut at the output limit; its \
     last line was not read. Write the remaining lines now, shorter: one step per line, no \
     commentary.\n";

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
    let style = prompt::PromptStyle {
        strict: config.require_goal && config.require_expect,
        compact_tree: config.limits.compact_tree,
        zoom: backend == PlanBackend::Realtime && config.allow_frames,
    };
    SessionConfig {
        system: prompt::system_prompt_styled(backend, style),
        max_tokens: config.max_tokens,
        json_schema: Some(crate::wire::line_schema()),
    }
}

/// True when `goal` is `frontmost(..)`, alone or joined with `&&`.
fn only_frontmost(goal: &Predicate) -> bool {
    match goal {
        Predicate::Frontmost(_) => true,
        Predicate::All(ps) => !ps.is_empty() && ps.iter().all(only_frontmost),
        _ => false,
    }
}

/// True when `goal` has an atom a tree cannot answer and only the source
/// can: `hidden(..)`, `window.minimized`, `window.full_screen`.
fn source_only(goal: &Predicate) -> bool {
    match goal {
        Predicate::Hidden(_) | Predicate::WindowMinimized | Predicate::WindowFullScreen => true,
        Predicate::All(ps) | Predicate::Any(ps) => ps.iter().any(source_only),
        Predicate::Not(inner) => source_only(inner),
        _ => false,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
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
    /// Where closer looks come from (realtime only).
    pub zoom: Option<Arc<dyn crate::frames::ZoomSource>>,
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
            zoom: None,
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

    /// The request's app map, else the store's map for its app.
    fn stored_map(&self, request: &PlanRequest) -> Option<AppMap> {
        match (&request.app_map, &self.store, &request.app) {
            (None, Some(store), Some(app)) => store.app_map(app).ok().flatten(),
            _ => None,
        }
    }

    fn validator(&self, request: &PlanRequest) -> Validator {
        let stored = self.stored_map(request);
        let map = request.app_map.as_ref().or(stored.as_ref());
        let v =
            Validator::new(map, &self.config.extra_url_schemes).strict(self.config.require_expect);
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
        context: PlanContext<'_>,
    ) -> Result<LlmUsage, PlanError> {
        let _one_at_a_time = lock(&self.run_lock);
        if let Some(allowed) = &self.config.plan_apps {
            let map = request.app_map.as_ref().map(|m| m.bundle_id.as_str());
            if !crate::plan_allowed(allowed, request.app.as_ref(), map) {
                *lock(&self.stats) = PlanStats::default();
                return Err(PlanError::NotAllowed {
                    app: request.app.clone(),
                });
            }
        }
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
            context,
            observer,
            cancel,
            on_event,
            validator: self.validator(request).pointer(context.pointer),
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
            goal: None,
            not_run: false,
            spent_at_last_check: 0.0,
            dearest_turn: 0.0,
            last_sent: None,
            screen_mark: None,
            shown_app: None,
            skip_turn: false,
            turn_replies: 0,
            turn_steps: 0,
            fresh: None,
            turn_started: None,
            turn_first_output: None,
            turn_first_line: None,
            turn_truncated: false,
            truncated_asks: 0,
            refused_lines: 0,
            steps_required: false,
            shown_src: None,
            shown: None,
            steps_since_shown: 0,
        };
        run.stats.timings.connect_ms = lock(&self.slot).last_connect.map(ms);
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
    /// The model asked for a closer look at this region.
    Zoom(crate::frames::ZoomRegion),
    /// After a step, another allowed app is in front than the one whose
    /// tree the model last saw.
    Moved(reflex_types::AppId),
}

/// What a goal check found.
enum GoalCheck {
    /// The goal holds on a fresh tree.
    Holds,
    /// No goal, or a step was not run, so it cannot be checked.
    Unknown,
    /// The tree was read in part and the goal can be neither proven nor
    /// refuted on it (nor on its front window).
    Unreadable,
    /// It does not hold: the evaluator's explanation and the tree it read.
    NotYet {
        seen: String,
        tree: Option<Box<reflex_types::AxTree>>,
    },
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
    context: PlanContext<'a>,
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
    /// The parsed goal, once the model declared one.
    goal: Option<Predicate>,
    /// A step came back `not_run`: the goal cannot be checked.
    not_run: bool,
    /// Cost of the request at the last budget check, in US dollars.
    spent_at_last_check: f64,
    /// The most one model turn has cost so far, in US dollars.
    dearest_turn: f64,
    /// The last step delivered, when it came back `ok` or delivered but
    /// not verified: the loop guard's memory.
    last_sent: Option<LastSent>,
    /// [`tree_mark`] of the target's tree as last read (for a turn, after
    /// a step, or with a fresh state): what the screen showed before the
    /// next step.
    screen_mark: Option<u64>,
    /// The app whose tree the model saw last.
    shown_app: Option<reflex_types::AppId>,
    /// An invalid line came in this turn: the rest of the turn is skipped.
    skip_turn: bool,
    /// Replies and steps in this turn.
    turn_replies: usize,
    turn_steps: usize,
    /// The latest tree read and when; dropped when a step is sent.
    fresh: Option<(Instant, reflex_types::AxTree)>,
    /// The current turn: its commit, first output, first used line, and
    /// whether the provider cut it at the output limit.
    turn_started: Option<Instant>,
    turn_first_output: Option<u64>,
    turn_first_line: Option<u64>,
    turn_truncated: bool,
    truncated_asks: usize,
    /// Invalid lines that were refusals, not format errors.
    refused_lines: usize,
    /// The goal held before any step (a key-only request): it counts only
    /// after a step ran.
    steps_required: bool,
    /// The tree last written for the model, with the request words it was
    /// written with: what a selector's `index` counts over.
    shown_src: Option<(reflex_types::AxTree, Vec<String>)>,
    /// Which of its elements got a line, worked out on first need.
    shown: Option<crate::shown::Shown>,
    /// Steps sent since that tree was written.
    steps_since_shown: usize,
}

/// A delivered step, for the loop guard: what it was and the target's tree
/// after it.
struct LastSent {
    /// The action with its selector and slots, as JSON.
    key: String,
    /// [`tree_mark`] of the target's tree after the step.
    tree: Option<u64>,
    /// The step came back `ok` and changed the screen: sending it again
    /// can move further (another Tab, more text), so the guard lets it
    /// through. Never for a step delivered but not verified.
    progressive: bool,
}

/// Why a plan ends when the model asks again for the step it just had
/// delivered, on an unchanged screen, after that step was not verified or
/// changed nothing. Holds no text from the screen or the model.
pub const REPEATED_STEP: &str = "the same step (same action and target) was asked again right \
                                 after it was delivered, and the screen had not changed: \
                                 stopped instead of sending it twice";

/// True for a chord whose key moves a caret, a selection or a view (arrows,
/// tab, page and line ends), whatever modifiers are held: pressing it again
/// does something new even when the tree reads the same.
fn moving_key(chord: &str) -> bool {
    let key = chord.rsplit('+').next().unwrap_or("").trim();
    matches!(
        key.to_ascii_lowercase().as_str(),
        "left" | "right" | "up" | "down" | "tab" | "pageup" | "pagedown" | "home" | "end"
    )
}

/// Turns with nothing in them answered with one more turn, at most this many
/// times per request.
pub const MAX_EMPTY_TURNS: usize = 2;

/// Sent after a turn with no line at all, once steps have run or a goal was
/// written.
pub const EMPTY_TURN: &str = "[rejected] your last turn held no line. Write the next lines now, \
     briefly: the remaining steps, or {\"done\": true}.\n";

/// True when `new` keeps every part of `old` and adds more with `&&`.
fn strengthens(new: &Predicate, old: &Predicate) -> bool {
    fn parts(p: &Predicate) -> Vec<&Predicate> {
        match p {
            Predicate::All(v) => v.iter().flat_map(parts).collect(),
            other => vec![other],
        }
    }
    let have = parts(new);
    new != old && parts(old).iter().all(|o| have.contains(o))
}

/// The step as the loop guard compares it: action, selector and slots.
fn step_key(step: &reflex_types::PlanStep) -> String {
    serde_json::to_string(&(&step.action, &step.slots)).unwrap_or_default()
}

/// A mark of what a tree shows, without its capture time. `None` without
/// a tree.
fn tree_mark(tree: Option<&reflex_types::AxTree>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let tree = tree?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&tree.root).ok()?.hash(&mut h);
    tree.window_title.hash(&mut h);
    tree.frontmost.hash(&mut h);
    tree.partial.hash(&mut h);
    Some(h.finish())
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
                    self.stats.timings.round_trip_ms = Some(ms(d));
                    self.transport_us = Some(us(d));
                }
                Err(LlmError::Closed) => return Err(Fail::Dropped),
                Err(_) => {}
            }
        }
        if let Some(note) = start.take() {
            self.start_turn(note)?;
        }
        let flow = self.read_turn()?;
        if let Some(over) = self.after_turn(&flow)? {
            return Ok(over);
        }
        match flow {
            Flow::Stop => Ok(true),
            Flow::Done => match self.goal_check() {
                GoalCheck::Holds | GoalCheck::Unknown => Ok(true),
                // Asking the model again cannot make a partial read tell:
                // the request ends, not verified.
                GoalCheck::Unreadable => Err(self.goal_unreadable()),
                GoalCheck::NotYet { seen, tree } => {
                    if self.stats.replans >= self.cfg().max_replans
                        || self.stats.turns >= self.cfg().max_turns
                    {
                        return Err(self.goal_failed());
                    }
                    self.check_cost()?;
                    // `done` may come before the end of its turn: finish
                    // that turn first, so the next one is read whole.
                    if self.needs_drain && !self.try_cancel_turn() {
                        self.drain()?;
                    }
                    self.stats.replans += 1;
                    let t0 = Instant::now();
                    self.screen_mark = tree_mark(tree.as_deref());
                    self.shown_app = tree.as_ref().map(|t| t.app.clone());
                    self.note_shown(tree.as_deref(), Vec::new());
                    let text = prompt::goal_not_reached_text(
                        &seen,
                        tree.as_deref(),
                        now_unix_ms(),
                        self.cfg().limits,
                    );
                    self.send_text(text)?;
                    self.send_changed_frame()?;
                    self.commit()?;
                    self.observation_us = Some(us(t0.elapsed()));
                    Ok(false)
                }
            },
            Flow::Ended { lines: 0 } => self.end_of_request(),
            Flow::Ended { .. } => {
                // The model stopped writing without `done`. When the goal
                // already holds, no further turn is needed.
                if self.goal.is_some() && !self.not_run {
                    if let GoalCheck::Holds = self.goal_check() {
                        return Ok(true);
                    }
                }
                if self.stats.turns >= self.cfg().max_turns {
                    return self.end_of_request();
                }
                self.check_cost()?;
                let t0 = Instant::now();
                self.send_changed_frame()?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
            Flow::Moved(app) => {
                if self.stats.turns >= self.cfg().max_turns {
                    return self.end_of_request();
                }
                self.check_cost()?;
                if self.needs_drain && !self.try_cancel_turn() {
                    self.drain()?;
                }
                let t0 = Instant::now();
                let tree = self.target_tree();
                self.screen_mark = tree_mark(tree.as_ref());
                self.shown_app = tree.as_ref().map(|t| t.app.clone());
                self.note_shown(tree.as_ref(), Vec::new());
                let limits = self.cfg().limits;
                let mut text = format!(
                    "[feedback] {} is in front now. Lines after that step in your last turn \
                     were not run. Go on from this tree:\n",
                    app.as_str()
                );
                match &tree {
                    Some(t) => text.push_str(&prompt::untrusted_block(
                        "tree",
                        &limits.render(t, &[]),
                        limits.block_bytes,
                    )),
                    None => text.push_str("ACCESSIBILITY TREE: not available\n"),
                }
                self.send_text(text)?;
                self.send_changed_frame()?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
            Flow::Zoom(region) => {
                if self.stats.turns >= self.cfg().max_turns {
                    return self.end_of_request();
                }
                self.check_cost()?;
                if self.needs_drain && !self.try_cancel_turn() {
                    self.drain()?;
                }
                let t0 = Instant::now();
                self.send_zoom(region)?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
            Flow::Replan(why) => {
                if self.stats.turns >= self.cfg().max_turns {
                    return self.end_of_request();
                }
                self.check_cost()?;
                let t0 = Instant::now();
                let tree = self.target_tree();
                self.screen_mark = tree_mark(tree.as_ref());
                self.shown_app = tree.as_ref().map(|t| t.app.clone());
                self.note_shown(tree.as_ref(), Vec::new());
                let text = match prompt::delivered_unverified(&why) {
                    // Delivered, not a failure: no re-plan is counted, and
                    // the guard remembers the screen after it.
                    Some(seen) => {
                        if let Some(sent) = self.last_sent.as_mut() {
                            sent.tree = self.screen_mark;
                        }
                        prompt::unverified_text(
                            self.delivered.len(),
                            seen,
                            tree.as_ref(),
                            now_unix_ms(),
                            self.cfg().limits,
                        )
                    }
                    None => {
                        self.stats.replans += 1;
                        prompt::feedback_text(
                            self.delivered.len(),
                            &Feedback::CheckFailed(why),
                            tree.as_ref(),
                            now_unix_ms(),
                            self.cfg().limits,
                        )
                    }
                };
                self.send_text(text)?;
                self.send_changed_frame()?;
                self.commit()?;
                self.observation_us = Some(us(t0.elapsed()));
                Ok(false)
            }
        }
    }

    /// The target app's tree. A tree of an app off the planning list is
    /// never sent: when the request names an app and the observer returns
    /// such an app's tree, the model is told no tree is available.
    ///
    /// A plan may move to another app (a launch, a switch): then the tree
    /// of the app in front is taken when the planning list
    /// ([`PlannerConfig::plan_apps`]) allows that app too. Without a list,
    /// only the request's app.
    ///
    /// A tree read since the last step was sent is used again, when it was
    /// read in full and is at most [`PlannerConfig::tree_reuse_max_age`]
    /// old: the screen it shows is the one the executor checked.
    fn target_tree(&mut self) -> Option<reflex_types::AxTree> {
        let max = self.cfg().tree_reuse_max_age;
        let reused = self.fresh.as_ref().and_then(|(at, t)| {
            (!max.is_zero() && !t.partial && at.elapsed() <= max).then(|| t.clone())
        });
        let tree = match reused {
            Some(t) => {
                self.stats.trees_reused += 1;
                t
            }
            None => {
                let t0 = Instant::now();
                let read = self.observer.tree();
                self.stats.timings.tree_reads_ms.push(ms(t0.elapsed()));
                let t = read?;
                self.fresh = Some((Instant::now(), t.clone()));
                t
            }
        };
        match &self.request.app {
            Some(app) if *app != tree.app && !self.other_app_allowed(&tree.app) => None,
            _ => Some(tree),
        }
    }

    /// True when the planning list names `app`.
    fn other_app_allowed(&self, app: &reflex_types::AppId) -> bool {
        self.cfg()
            .plan_apps
            .as_ref()
            .is_some_and(|list| crate::plan_allowed(list, Some(app), None))
    }

    /// Evaluates the goal on a fresh tree of the target app, with the
    /// model-free evaluator. Records the outcome in the stats.
    fn goal_check(&mut self) -> GoalCheck {
        let Some(goal) = self.goal.clone() else {
            return GoalCheck::Unknown;
        };
        if self.not_run {
            self.stats.goal_reached = None;
            return GoalCheck::Unknown;
        }
        self.stats.goal_checks += 1;
        let tree = self.target_tree().map(|mut t| {
            t.root.scrub_secure();
            t
        });
        // A goal that held before anything ran proves nothing until a
        // step has run.
        if self.steps_required && self.stats.steps == 0 {
            self.stats.goal_reached = Some(false);
            return GoalCheck::NotYet {
                seen: "no step has run yet".to_owned(),
                tree: tree.map(Box::new),
            };
        }
        let holds = tree
            .as_ref()
            .is_some_and(|t| crate::scope::proven_scoped(&goal, t));
        self.stats.goal_reached = Some(holds);
        if holds {
            return GoalCheck::Holds;
        }
        let refuted = || {
            let not = Predicate::Not(Box::new(goal.clone()));
            tree.as_ref()
                .is_some_and(|t| crate::scope::proven_scoped(&not, t))
        };
        if tree.as_ref().is_some_and(|t| t.partial) && !refuted() {
            self.stats.goal_reached = None;
            self.stats.goal_unknown = true;
            return GoalCheck::Unreadable;
        }
        let seen = match &tree {
            Some(t) => reflex_ax::explain(&goal, t),
            None => "the target app's tree could not be read".to_owned(),
        };
        GoalCheck::NotYet {
            seen,
            tree: tree.map(Box::new),
        }
    }

    /// The request is over without a `done` or with no turn left: it
    /// succeeds only when there is no goal, it cannot be checked, or it
    /// holds.
    /// A turn that ended (`done` or end of output) before any step ran:
    /// with a reply, the model answered, asked or declined, and the request
    /// ends on that reply (no goal loop: there is nothing to wait for);
    /// with nothing at all in the step loop, the model is asked once to
    /// write the plan or say why not. `None`: go on as usual.
    fn after_turn(&mut self, flow: &Flow) -> Result<Option<bool>, Fail> {
        // A turn the output limit cut: its last line was dropped. Asked for
        // the rest, a few times per request; neither empty nor invalid.
        if self.turn_truncated
            && matches!(flow, Flow::Ended { .. })
            && self.truncated_asks < MAX_TRUNCATED_TURNS
            && self.stats.turns < self.cfg().max_turns
        {
            self.truncated_asks += 1;
            return self.send_and_commit(TRUNCATED_TURN).map(Some);
        }
        // A turn with no line at all, at any point (seen in real runs: the
        // output limit spent on thinking before the first line): asked
        // again, a few times per request.
        if matches!(flow, Flow::Ended { lines: 0 })
            && self.stats.empty_turns < MAX_EMPTY_TURNS
            && self.stats.turns < self.cfg().max_turns
        {
            let text = if self.stats.steps == 0 && self.goal.is_none() {
                prompt::NOTHING_WRITTEN
            } else {
                EMPTY_TURN
            };
            return self.ask_again(text).map(Some);
        }
        if !matches!(flow, Flow::Done | Flow::Ended { .. })
            || self.stats.steps > 0
            || self.turn_steps > 0
        {
            return Ok(None);
        }
        if self.turn_replies > 0 {
            if self.goal.is_some() && !self.not_run {
                if let GoalCheck::Holds = self.goal_check() {
                    return Ok(Some(true));
                }
            }
            // Not a goal failure: nothing was tried.
            self.stats.goal_reached = None;
            self.stats.answered_without_steps = true;
            return Ok(Some(true));
        }
        if self.cfg().require_goal
            && self.goal.is_none()
            && !self.skip_turn
            && self.stats.empty_turns < MAX_EMPTY_TURNS
            && self.stats.turns < self.cfg().max_turns
        {
            return self.ask_again(prompt::NOTHING_WRITTEN).map(Some);
        }
        Ok(None)
    }

    /// Sends `text` and commits a new turn, counted as an empty turn.
    fn ask_again(&mut self, text: &str) -> Result<bool, Fail> {
        self.stats.empty_turns += 1;
        self.send_and_commit(text)
    }

    fn send_and_commit(&mut self, text: &str) -> Result<bool, Fail> {
        self.check_cost()?;
        if self.needs_drain && !self.try_cancel_turn() {
            self.drain()?;
        }
        self.send_text(text.to_owned())?;
        self.commit()?;
        Ok(false)
    }

    fn end_of_request(&mut self) -> Result<bool, Fail> {
        match self.goal_check() {
            GoalCheck::Holds | GoalCheck::Unknown => Ok(true),
            GoalCheck::Unreadable => Err(self.goal_unreadable()),
            GoalCheck::NotYet { .. } => Err(self.goal_failed()),
        }
    }

    /// The goal could not be read: the request ends with
    /// [`PlanError::GoalNotReached`], [`PlanStats::goal_unknown`] set and
    /// `goal_reached` left `None`, so the caller can say "not verified".
    fn goal_unreadable(&mut self) -> Fail {
        let fail = self.goal_failed();
        self.stats.goal_reached = None;
        self.stats.goal_unknown = true;
        fail
    }

    fn goal_failed(&mut self) -> Fail {
        self.stats.goal_reached = Some(false);
        Fail::Plan(PlanError::GoalNotReached {
            steps: self.stats.steps,
            replans: self.stats.replans,
        })
    }

    /// Before a model turn: fails the request when what it has cost, plus
    /// the dearest turn so far as the estimate of the next one, would pass
    /// `max_request_cost_usd`. So a request stops before the turn that
    /// would cross the cap, not after it.
    fn check_cost(&mut self) -> Result<(), Fail> {
        let Some(limit) = self.cfg().max_request_cost_usd else {
            return Ok(());
        };
        let mut spent = self.usage_acc;
        if let Some(s) = &self.session {
            spent.add(&usage_diff(&s.usage(), &self.usage_base));
        }
        let Some(c) = spent.cost_usd else {
            return Ok(());
        };
        self.dearest_turn = self.dearest_turn.max(c - self.spent_at_last_check);
        self.spent_at_last_check = c;
        if c + self.dearest_turn > limit {
            self.stats.budget_stops += 1;
            return Err(Fail::Plan(PlanError::Llm(LlmError::Provider(format!(
                "request budget reached: ${c:.4} spent, the next turn could pass ${limit:.4}"
            )))));
        }
        Ok(())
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
        self.turn_started = Some(self.t_ref);
        self.turn_first_output = None;
        self.turn_first_line = None;
        self.turn_truncated = false;
        Ok(())
    }

    /// Realtime only: sends a frame when the observer has a changed one.
    /// Whether a frame of the target app's window may be sent now. Reads a
    /// fresh tree: a secure field anywhere in it, or a tree that cannot be
    /// read in full, refuses the frame.
    fn frame_permission(&self) -> Result<(), FrameRefusal> {
        let cfg = self.cfg();
        if !cfg.allow_frames {
            return Err(FrameRefusal::FramesOff);
        }
        let Some(app) = &self.request.app else {
            return Err(FrameRefusal::NoTargetApp);
        };
        let bundle = self.request.app_map.as_ref().map(|m| m.bundle_id.as_str());
        if !crate::plan_allowed(&cfg.frame_apps, Some(app), bundle) {
            return Err(FrameRefusal::AppNotAllowed);
        }
        let Some(tree) = self.observer.tree() else {
            return Err(FrameRefusal::TreeUnreadable);
        };
        if tree.app != *app {
            return Err(FrameRefusal::OtherApp);
        }
        if tree.partial {
            return Err(FrameRefusal::PartialTree);
        }
        if has_secure_field(&tree.root) {
            return Err(FrameRefusal::SecureField);
        }
        Ok(())
    }

    /// Realtime only: sends a frame when the observer has a changed one and
    /// [`Self::frame_permission`] allows it, checked before the capture and
    /// again after it, so a secure field that appeared meanwhile still
    /// stops the frame. A refused frame is counted and nothing is sent.
    fn send_changed_frame(&mut self) -> Result<(), Fail> {
        if !self.realtime() {
            return Ok(());
        }
        if let Err(why) = self.frame_permission() {
            self.stats.frames_refused.push(why);
            return Ok(());
        }
        let Some(frame) = self.observer.changed_frame() else {
            return Ok(());
        };
        if let Err(why) = self.frame_permission() {
            self.stats.frames_refused.push(why);
            // The gate counted this frame as sent: forget it, so the next
            // allowed frame goes out even if the screen looks the same.
            self.observer.forget_frames();
            return Ok(());
        }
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

    /// Whether a zoom line may be honoured at all: the realtime backend
    /// with frames allowed. Otherwise it is refused with
    /// [`prompt::ZOOM_FRAMES_OFF`].
    fn zoom_allowed(&self) -> bool {
        self.realtime() && self.cfg().allow_frames
    }

    /// Sends a closer look at `region`: the window from the zoom source,
    /// cropped and scaled under the frame cap, under the same rules as any
    /// frame (checked before the capture and again after it). When none
    /// can be taken, a fixed reason is sent instead.
    fn send_zoom(&mut self, region: crate::frames::ZoomRegion) -> Result<(), Fail> {
        let why = match self.zoomed(region) {
            Ok(frame) => {
                self.stats.zooms += 1;
                let captured = frame.captured_unix_ms;
                self.send_text(format!(
                    "[zoom] closer look at x={:.3} y={:.3} width={:.3} height={:.3} of the \
                     window, captured {captured} Unix ms; the frame follows.\n",
                    region.x, region.y, region.width, region.height
                ))?;
                self.session()?
                    .send(SessionInput::Frame(frame))
                    .map_err(llm)?;
                self.stats.frames.push(FrameSent {
                    captured_unix_ms: captured,
                    capture_to_sent_us: now_unix_us().saturating_sub(captured.saturating_mul(1000)),
                });
                return Ok(());
            }
            Err(why) => why,
        };
        self.stats.zooms_refused += 1;
        self.send_text(prompt::zoom_unavailable(why))
    }

    fn zoomed(
        &mut self,
        region: crate::frames::ZoomRegion,
    ) -> Result<reflex_types::Frame, &'static str> {
        if let Err(r) = self.frame_permission() {
            self.stats.frames_refused.push(r);
            return Err("frames are not allowed for this window now");
        }
        let source = self.core.zoom.clone().ok_or("no capture is available")?;
        let full = source
            .full_frame(self.request.app.as_ref())
            .ok_or("the window could not be captured")?;
        if let Err(r) = self.frame_permission() {
            self.stats.frames_refused.push(r);
            return Err("frames are not allowed for this window now");
        }
        crate::frames::zoom_frame(&full, region, crate::frames::DEFAULT_MAX_SIDE).map_err(|e| {
            match e {
                crate::frames::ZoomError::BadRegion => "the region is not inside the frame",
                crate::frames::ZoomError::Encoded(_) => "the capture is not in a raw pixel format",
                crate::frames::ZoomError::EmptyFrame | crate::frames::ZoomError::BadData => {
                    "the capture is not usable"
                }
            }
        })
    }

    fn start_turn(&mut self, note: Option<String>) -> Result<(), Fail> {
        let t0 = Instant::now();
        let tree = self.target_tree();
        self.screen_mark = tree_mark(tree.as_ref());
        self.shown_app = tree.as_ref().map(|t| t.app.clone());
        let words = self
            .context
            .vocabulary
            .map(|v| v.lines(tree.as_ref()))
            .unwrap_or_default();
        // Only the target app's note: matched on its id and its map's
        // bundle id.
        let notes = self.context.instructions.and_then(|i| {
            let stored = self.core.stored_map(self.request);
            let bundle = self
                .request
                .app_map
                .as_ref()
                .or(stored.as_ref())
                .map(|m| m.bundle_id.clone());
            i.for_request(self.request.app.as_ref(), bundle.as_deref())
        });
        let recent = self.context.memory.map(|m| m.lines()).unwrap_or_default();
        let extras = prompt::TurnExtras {
            vocabulary: &words,
            notes: notes.as_deref(),
            recent: &recent,
            pointer: self.context.pointer,
        };
        let mut text =
            prompt::user_turn_extras(self.request, tree.as_ref(), &extras, self.cfg().limits);
        self.note_shown(
            tree.as_ref(),
            crate::tree_budget::request_words(&self.request.request),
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
                Ok(SessionOutput::Delta(d)) => {
                    last = Instant::now();
                    // The rest of a turn read to its end and dropped.
                    if let Some(out) = self.stats.model_output.as_mut() {
                        out.push(&d);
                    }
                }
                Ok(SessionOutput::Idle) if last.elapsed() > idle => break,
                Ok(SessionOutput::Idle) => {}
                Err(_) => break,
            }
        }
        self.needs_drain = false;
        Ok(())
    }

    /// Reads one turn and records its times.
    fn read_turn(&mut self) -> Result<Flow, Fail> {
        let flow = self.read_turn_lines();
        self.stats.prose_lines = self.parser.prose_lines();
        self.stats.repaired_lines = self.parser.repaired_lines();
        if let Some(started) = self.turn_started.take() {
            if self.turn_truncated {
                self.stats.truncated_turns += 1;
            }
            self.stats.timings.turns.push(TurnTimes {
                first_output_ms: self.turn_first_output,
                first_line_ms: self.turn_first_line,
                total_ms: ms(started.elapsed()),
                output_limit: self.turn_truncated,
            });
        }
        flow
    }

    /// Remembers the tree just written for the model.
    fn note_shown(&mut self, tree: Option<&reflex_types::AxTree>, words: Vec<String>) {
        self.shown_src = tree.map(|t| (t.clone(), words));
        self.shown = None;
        self.steps_since_shown = 0;
    }

    /// Pins every `index` in `action` on the tree last written
    /// ([`crate::shown`]).
    fn pin_index(&mut self, action: &mut reflex_types::StepAction) -> Result<(), &'static str> {
        if self.shown.is_none() {
            let limits = self.cfg().limits;
            let (tree, words) = self
                .shown_src
                .as_ref()
                .ok_or(crate::shown::INDEX_UNRESOLVED)?;
            self.shown = Some(crate::shown::Shown::new(tree, words, limits));
        }
        let shown = self.shown.as_ref().ok_or(crate::shown::INDEX_UNRESOLVED)?;
        shown.pin_action(action)
    }

    /// Notes the time of the first output, and of the first line used.
    fn note_output(&mut self, line_used: bool) {
        let Some(started) = self.turn_started else {
            return;
        };
        let at = Some(ms(started.elapsed()));
        if self.turn_first_output.is_none() {
            self.turn_first_output = at;
        }
        if line_used && self.turn_first_line.is_none() {
            self.turn_first_line = at;
        }
    }

    fn read_turn_lines(&mut self) -> Result<Flow, Fail> {
        if self.cfg().keep_model_output {
            self.stats
                .model_output
                .get_or_insert_with(ModelOutput::default)
                .turns
                .push(String::new());
        }
        self.skip_turn = false;
        self.turn_replies = 0;
        self.turn_steps = 0;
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
                Ok(SessionOutput::Delta(d)) if d == OUTPUT_LIMIT_MARK => {
                    last = Instant::now();
                    self.turn_truncated = true;
                }
                Ok(SessionOutput::Delta(d)) => {
                    last = Instant::now();
                    self.note_output(false);
                    if let Some(out) = self.stats.model_output.as_mut() {
                        out.push(&d);
                    }
                    for item in self.parser.push(d.as_bytes()) {
                        lines += 1;
                        let skipping = self.skip_turn;
                        let invalid = self.stats.invalid_lines;
                        let ok = item.is_ok();
                        let flow = self.handle(item, &mut replan)?;
                        self.note_output(ok && self.stats.invalid_lines == invalid);
                        // After an invalid line the rest of the turn is
                        // skipped: stop it now if the provider can.
                        if !skipping && self.skip_turn && replan.is_none() && self.try_cancel_turn()
                        {
                            return Ok(Flow::Ended { lines });
                        }
                        match flow {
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
                                if matches!(flow, Flow::Stop | Flow::Moved(_)) {
                                    self.try_cancel_turn();
                                }
                                return Ok(flow);
                            }
                        }
                    }
                }
                Ok(SessionOutput::TurnDone) => {
                    for item in self.parser.finish() {
                        // The line the output limit cut short is dropped,
                        // not refused: the model is asked for the rest.
                        if self.turn_truncated && item.is_err() {
                            continue;
                        }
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
        self.refused_lines += 1;
        self.invalid_line(to_model, safe)
    }

    /// An invalid line whose only fault is its format (not JSON, a wrong
    /// shape, a predicate that does not parse): the model is told the fix.
    /// Allowed once more than a refusal: the request fails at
    /// `max_invalid_lines` refusals, or at one more invalid line in all.
    fn invalid_format(&mut self, to_model: String, safe: String) -> Result<Option<Flow>, Fail> {
        self.stats.format_errors += 1;
        self.invalid_line(to_model, safe)
    }

    fn invalid_line(&mut self, to_model: String, safe: String) -> Result<Option<Flow>, Fail> {
        self.stats.invalid_lines += 1;
        // The lines after it were written assuming it ran: skipped, and
        // the model writes them again after reading the rejection.
        self.skip_turn = true;
        self.stats.rejections.push(safe.clone());
        let max = self.cfg().max_invalid_lines;
        if self.refused_lines >= max || self.stats.invalid_lines > max {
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
            _ if self.skip_turn => {
                self.stats.skipped_after_invalid += 1;
                return Ok(None);
            }
            Err(e) => return self.invalid_format(e.to_string(), e.safe_message()),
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
            WireLine::Goal(text) => {
                let parsed = match text.parse::<Predicate>() {
                    Ok(p) => p,
                    Err(e) => {
                        let m = format!(
                            "goal does not parse: {}{}",
                            e.message,
                            crate::validate::predicate_hint(&e.message)
                        );
                        return self.invalid_format(m.clone(), m);
                    }
                };
                // Literal values only: a goal with a placeholder has no
                // slots to fill it.
                let goal = match parsed.render(&SlotValues::new()) {
                    Ok(p) => p,
                    Err(_) => {
                        let m = "goal must use literal values, no {placeholder}".to_owned();
                        return self.invalid(m.clone(), m);
                    }
                };
                // The planner checks the goal on a tree alone: an atom only
                // the source can answer would leave it unknown forever.
                if source_only(&goal) {
                    let m = "goal must be checkable on the app's tree: hidden(..), \
                             window.minimized and window.full_screen are not"
                        .to_owned();
                    return self.invalid(m.clone(), m);
                }
                // A later goal line (models restate it after feedback): the
                // same goal is taken as is, one that keeps every part and
                // adds more with `&&` replaces it, and any other is not
                // taken. A goal is never weakened or swapped mid-request,
                // and a restatement never fails the plan.
                if let Some(current) = &self.goal {
                    if goal == *current {
                        self.stats.goals_restated += 1;
                    } else if strengthens(&goal, current) {
                        self.stats.goals_refined += 1;
                        self.goal = Some(goal);
                        self.stats.goal = Some(text);
                    } else {
                        self.stats.goals_kept += 1;
                        let note = prompt::goal_kept_text(&current.to_string());
                        self.send_text(note)?;
                    }
                    return Ok(None);
                }
                // A goal true before anything ran cannot tell a done request
                // from one not started: refused, the rest of the turn too.
                if self.stats.steps == 0 && !self.not_run {
                    let holds = self
                        .target_tree()
                        .is_some_and(|t| reflex_ax::proven(&goal, &t));
                    // A request that only names keys has no visible
                    // effect to check: `frontmost(app)` alone is taken,
                    // and holds only once a step has run.
                    if holds && only_frontmost(&goal) {
                        self.steps_required = true;
                        self.goal = Some(goal);
                        self.stats.goal = Some(text);
                        return Ok(None);
                    }
                    if holds {
                        self.stats.goals_already_true += 1;
                        self.skip_turn = true;
                        self.send_text(prompt::GOAL_ALREADY_TRUE.to_owned())?;
                        return Ok(None);
                    }
                }
                self.goal = Some(goal);
                self.stats.goal = Some(text);
                Ok(None)
            }
            WireLine::Zoom(region) => {
                if !self.zoom_allowed() {
                    self.stats.zooms_refused += 1;
                    // Asking again and again is an invalid line.
                    if self.stats.zooms_refused > MAX_ZOOMS {
                        let m = "zoom is not available for this request".to_owned();
                        return self.invalid(m.clone(), m);
                    }
                    self.send_text(prompt::ZOOM_FRAMES_OFF.to_owned())?;
                    return Ok(None);
                }
                if self.stats.zooms + self.stats.zooms_refused >= MAX_ZOOMS {
                    self.stats.zooms_refused += 1;
                    self.send_text(prompt::ZOOM_LIMIT.to_owned())?;
                    return Ok(None);
                }
                Ok(Some(Flow::Zoom(region)))
            }
            WireLine::Reply(text) => {
                self.stats.replies += 1;
                self.turn_replies += 1;
                Ok(self.show(PlanEvent::Reply(text)))
            }
            WireLine::Annotate(a) => match self.validator.annotation(&a) {
                Err(r) => self.invalid(r.0.clone(), r.0),
                Ok(()) => Ok(self.show(PlanEvent::Annotate(a))),
            },
            WireLine::Step(mut step) => {
                if self.request.show_only {
                    self.stats.dropped_steps += 1;
                    self.send_text(prompt::SHOW_ME_DROPPED.to_owned())?;
                    return Ok(None);
                }
                if self.cfg().require_goal && self.goal.is_none() {
                    let m = "write the {\"goal\": PREDICATE} line before the first step".to_owned();
                    return self.invalid(m.clone(), m);
                }
                if let Err(r) = self.validator.step(&step) {
                    // A predicate that does not parse is a format error,
                    // with its fixed hint; anything else is a refusal.
                    if r.0.starts_with("expect does not parse") {
                        return self.invalid_format(r.0.clone(), r.0);
                    }
                    return self.invalid(r.0.clone(), r.0);
                }
                // An index counts what the model was shown; the executor
                // counts every match in document order. Pinned here, on
                // the tree written for this turn, or refused.
                if crate::shown::has_index(&step.action) {
                    if let Err(why) = self.pin_index(&mut step.action) {
                        return self.invalid(why.to_owned(), why.to_owned());
                    }
                }
                if let Some((tree, _)) = &self.shown_src {
                    let mut checked = crate::shown::check_role_only(tree, &step.action);
                    // The tree is partial: an identifier missing from it
                    // may still exist.
                    if checked.is_ok() && self.steps_since_shown == 0 && !tree.partial {
                        checked = crate::shown::check_identifiers(tree, &step.action);
                    }
                    if let Err(why) = checked {
                        return self.invalid(why.to_owned(), why.to_owned());
                    }
                }
                // The loop guard: the step just delivered but not verified,
                // or delivered with no change on screen, is never sent again
                // on an unchanged screen. The tree is read only for such a
                // repeat.
                let key = step_key(&step);
                // A moving key or a scroll may change what the tree does not
                // show (a text selection, a caret, a scroll offset): after
                // `ok` it may be sent again on an unchanged tree.
                let invisible = match &step.action {
                    reflex_types::StepAction::Scroll { .. } => true,
                    reflex_types::StepAction::Press(chord) => moving_key(chord),
                    _ => false,
                };
                if let Some(sent) = self
                    .last_sent
                    .as_ref()
                    .filter(|s| s.key == key && !s.progressive)
                {
                    let before = sent.tree;
                    let now = tree_mark(self.target_tree().as_ref());
                    let changed = before.is_some() && now.is_some() && before != now;
                    if !changed {
                        self.stats.repeat_refused = true;
                        self.needs_drain = true;
                        self.try_cancel_turn();
                        return Err(Fail::Plan(PlanError::Malformed(REPEATED_STEP.to_owned())));
                    }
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
                self.turn_steps += 1;
                let index = self.stats.steps;
                // The screen may change from here: no tree read before
                // this step is used again.
                self.fresh = None;
                self.steps_since_shown += 1;
                let fb = (self.on_event)(PlanEvent::Step { step, timing });
                self.delivered
                    .push(format!("step {index} {summary}: {}", feedback_word(&fb)));
                let t0 = Instant::now();
                if fb == Feedback::NotRun {
                    self.not_run = true;
                }
                let before = self.screen_mark.take();
                let mut moved_to = None;
                self.last_sent = match &fb {
                    Feedback::Ok => {
                        let now = self.target_tree();
                        let after = tree_mark(now.as_ref());
                        self.screen_mark = after;
                        moved_to = now
                            .map(|t| t.app)
                            .filter(|a| self.shown_app.as_ref().is_some_and(|s| s != a));
                        Some(LastSent {
                            key,
                            tree: after,
                            progressive: invisible
                                || before.is_none()
                                || after.is_none()
                                || before != after,
                        })
                    }
                    // The tree after it is read with the fresh state.
                    Feedback::CheckFailed(why) if prompt::delivered_unverified(why).is_some() => {
                        Some(LastSent {
                            key,
                            tree: None,
                            progressive: false,
                        })
                    }
                    _ => None,
                };
                match fb {
                    Feedback::CheckFailed(why) if prompt::delivered_unverified(&why).is_some() => {
                        self.stats.unverified_steps += 1;
                        self.send_text(format!(
                            "[feedback] step {index}: delivered; the check could not be read; \
                             a fresh state follows. Stop this plan.\n"
                        ))?;
                        Ok(Some(Flow::Replan(why)))
                    }
                    Feedback::Ok | Feedback::NotRun => {
                        let text = prompt::feedback_text(
                            index,
                            &fb,
                            None,
                            now_unix_ms(),
                            self.cfg().limits,
                        );
                        self.send_text(text)?;
                        if let Some(app) = moved_to {
                            // Another app is in front now (a launch, a
                            // switch): the rest of this turn was written
                            // for the old one. A new turn with its tree.
                            self.stats.app_switches += 1;
                            return Ok(Some(Flow::Moved(app)));
                        }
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
        Feedback::CheckFailed(why) if prompt::delivered_unverified(why).is_some() => {
            "delivered_unverified"
        }
        Feedback::CheckFailed(_) => "check_failed",
        Feedback::NotConfirmed => "not_confirmed",
        Feedback::NotRun => "not_run",
        Feedback::Stop => "stop",
    }
}
