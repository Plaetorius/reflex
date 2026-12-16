//! One request, end to end (amendment 2): time-to-done, time-to-first-action,
//! the route that reached the goal, and route learning.
//!
//! **Where the numbers come from.** Two sources, both written, each line
//! tagged with its `source`:
//!
//! - `executor`: the [`RequestRecord`] the executor sends to
//!   [`reflex_types::Recorder::record_request`] after a routine run (tier
//!   1). The request end is the one the runner passes in
//!   (`RunContext::with_request_end`); done is when the executor saw the
//!   goal hold. Millisecond resolution.
//! - `runner`: measured here, in [`Measure`], for every request, tier 3
//!   included (plan steps produce no request record):
//!
//! - request end = the moment the runner submits the request to the
//!   executor or the planner;
//! - first action = the first call into the target's input sink
//!   ([`StampSink`]);
//! - done = the moment the checker ([`EventChecker`]) first sees the task's
//!   goal predicate true, watched on the app's change events from request
//!   end.
//!
//! Runner lines carry microsecond fields. [`crate::summarize`] reports
//! the executor's lines where a request has one and the runner's
//! otherwise, and prints which.
//!
//! **Route choice** is the executor's ([`Routine::routes_by_time_to_done`]).
//! [`RouteLearner`] feeds each run's [`reflex_act::RouteResult`] back into
//! `Stats.routes`, with the store's rule.

use crate::log::{LineContext, RequestLine, RequestSource};
use crate::sinks::StampSink;
use crate::target::Env;
use reflex_act::{Executor, RunContext, RunOutcome};
use reflex_ax::EventChecker;
use reflex_store::SqliteStore;
use reflex_types::{
    CancelToken, Checker, Predicate, RequestRecord, RouteStats, Routine, SlotValues, Store, Tier,
};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest a goal watcher waits, whatever happens.
const WATCH_LIMIT: Duration = Duration::from_secs(120);

/// Measures one request from the runner's side. Start it right before the
/// request is submitted; run the request on [`Measure::env`]; then call
/// [`Measure::finish`].
pub struct Measure {
    t0: Instant,
    unix0: u64,
    stamp: Arc<StampSink>,
    env: Env,
    done_rx: Receiver<Option<Instant>>,
    cancel: CancelToken,
}

impl Measure {
    /// Starts watching `goal` on `env` and stamping deliveries. The request
    /// end is now.
    pub fn start(env: &Env, goal: Predicate) -> Self {
        let stamp = Arc::new(StampSink::new(Arc::clone(&env.sink)));
        let timed = Env {
            sink: stamp.clone(),
            ..env.clone()
        };
        let cancel = CancelToken::new();
        let (tx, done_rx) = mpsc::channel();
        let (source, app, token) = (Arc::clone(&env.source), env.app.clone(), cancel.clone());
        let t0 = Instant::now();
        let unix0 = reflex_types::now_unix_ms();
        std::thread::spawn(move || {
            let checker = EventChecker::new(source);
            let outcome = checker.wait_for(&app, &goal, WATCH_LIMIT, &token);
            // The moment the checker returned true is the moment it saw it.
            let seen = outcome.passed().then(Instant::now);
            let _ = tx.send(seen);
        });
        Measure {
            t0,
            unix0,
            stamp,
            env: timed,
            done_rx,
            cancel,
        }
    }

    /// The environment to run the request on: the target's, with deliveries
    /// stamped.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// The request end, Unix milliseconds.
    pub fn request_end_unix_ms(&self) -> u64 {
        self.unix0
    }

    /// Waits up to `grace` for the goal after the run, then stops watching.
    /// Returns time-to-done and time-to-first-action in microseconds.
    pub fn finish(self, grace: Duration) -> (Option<u64>, Option<u64>) {
        let done = match self.done_rx.recv_timeout(grace) {
            Ok(seen) => seen,
            Err(_) => {
                self.cancel.cancel();
                self.done_rx.recv().ok().flatten()
            }
        };
        let us = |t: Instant| micros(t.saturating_duration_since(self.t0));
        let first = self.stamp.stamps().first().copied();
        (done.map(us), first.map(us))
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The counts a request line needs besides the times.
#[derive(Debug, Clone, Default)]
pub struct RequestFacts {
    /// The routine, when one ran.
    pub routine: Option<String>,
    /// The route key that ran, for example `link#0`.
    pub route: Option<String>,
    /// Steps that ran.
    pub steps_run: u32,
    /// Steps skipped as already satisfied or redundant.
    pub steps_skipped: u32,
    /// Confirmations shown.
    pub confirmations: u32,
    /// True when the goal held at the end.
    pub ok: bool,
}

/// Builds the runner's request line.
pub fn runner_line(
    ctx: LineContext,
    request_id: String,
    request: String,
    tier: Tier,
    request_end_unix_ms: u64,
    times: (Option<u64>, Option<u64>),
    facts: RequestFacts,
) -> RequestLine {
    let (ttd, ttfa) = times;
    let at = |us: Option<u64>| us.map(|u| request_end_unix_ms + u / 1000);
    RequestLine {
        source: RequestSource::Runner,
        time_to_done_us: ttd.filter(|_| facts.ok),
        time_to_first_action_us: ttfa,
        record: RequestRecord {
            request_id,
            request,
            tier,
            routine: facts.routine.map(Into::into),
            app: ctx.app.clone().map(Into::into),
            route: facts.route,
            request_end_unix_ms,
            first_action_unix_ms: at(ttfa),
            done_unix_ms: at(ttd.filter(|_| facts.ok)),
            steps_run: facts.steps_run,
            steps_skipped: facts.steps_skipped,
            confirmations: facts.confirmations,
            ok: facts.ok,
            source: None,
            dry_run: false,
            outcome: None,
        },
        ctx,
    }
}

/// Runs route `index` of `routine` alone, under the routine's id. Used to
/// make a route run that the time-to-done order would not pick (learning
/// exploration). The executor's request record then names the route by its
/// key in the one-route routine; [`TaggedRecorder::release`] puts back the
/// key in `routine`.
///
/// [`TaggedRecorder::release`]: crate::log::TaggedRecorder::release
pub fn run_single_route(
    routine: &Routine,
    index: usize,
    slots: &SlotValues,
    ctx: &RunContext,
    exec: &Executor,
) -> RunOutcome {
    let mut single = routine.clone();
    single.routes = vec![routine.routes[index].clone()];
    let ctx = ctx.clone().with_routine(routine.id.clone());
    exec.run_routine(&single, slots, &ctx, &CancelToken::new())
}

/// Folds route results into `Stats.routes` with the store's own rule
/// ([`SqliteStore::record_route_run`]: median of the successful times since
/// the last failure, proven after [`RouteStats::PROVEN_AFTER`]), on a
/// private in-memory database. The benchmark never touches the user's
/// store.
pub struct RouteLearner {
    store: SqliteStore,
}

impl std::fmt::Debug for RouteLearner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RouteLearner")
    }
}

impl RouteLearner {
    /// A learner for `routine`, with no history.
    pub fn new(routine: &Routine) -> Result<Self, String> {
        let store = SqliteStore::open_in_memory().map_err(|e| e.to_string())?;
        store.put_routine(routine).map_err(|e| e.to_string())?;
        Ok(RouteLearner { store })
    }

    /// Records one run of the route `key` of `routine` (`ok` when its checks
    /// passed and the goal held, with its time-to-done in milliseconds) and
    /// refreshes `routine.stats` from the store.
    pub fn record(
        &self,
        routine: &mut Routine,
        key: &str,
        ok: bool,
        ttd_ms: Option<u64>,
    ) -> Result<RouteStats, String> {
        let rs = self
            .store
            .record_route_run(&routine.id, key, ok, ttd_ms.unwrap_or(0))
            .map_err(|e| e.to_string())?;
        if let Some(stored) = self.store.routine(&routine.id).map_err(|e| e.to_string())? {
            routine.stats = stored.stats;
        }
        Ok(rs)
    }

    /// The stats of one route.
    pub fn stats(routine: &Routine, index: usize) -> RouteStats {
        routine
            .route_key(index)
            .and_then(|k| routine.stats.routes.get(&k).copied())
            .unwrap_or_default()
    }
}
