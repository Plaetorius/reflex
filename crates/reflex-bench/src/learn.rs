//! Route learning check (amendment 2, change 3): a routine with two routes
//! runs repeatedly; each run's time-to-done is fed back into `Stats.routes`;
//! once both routes have [`RouteStats::PROVEN_AFTER`] successes, the faster
//! one is tried first ([`Routine::routes_by_time_to_done`]).
//!
//! The fixture has no route costs of its own, so a [`CostModel`] makes the
//! deep link (the ladder's default first choice) slower than the keyboard
//! route. The result is a check of the learning loop on a simulated cost
//! model, not a measurement of a real app.
//!
//! The stats are folded by the store's rule
//! ([`reflex_store::SqliteStore::record_route_run`], via [`RouteLearner`])
//! from the executor's route result, and the order is the one the executor
//! uses.
//!
//! Exploration: while a route has fewer than `PROVEN_AFTER` successes and
//! the executor's order would not pick it, it is run alone, so both get
//! measured. Every other round runs the whole routine and the executor
//! picks the route.

use crate::cost::{CostModel, CostSink};
use crate::fixture::FixtureTarget;
use crate::log::{BenchLine, JsonlRecorder, TaggedRecorder};
use crate::request::{run_single_route, runner_line, Measure, RequestFacts, RouteLearner};
use crate::suite::{base_ctx, end_state, executor};
use crate::table::Table;
use crate::target::{Env, Target};
use crate::task::{Task, TaskFile};
use reflex_act::{RunContext, RunStatus};
use reflex_types::{CancelToken, RouteStats, Rung, SpeedMode, Tier};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// The two-route task: open Maria's conversation by deep link, or by
/// search and return.
pub const LEARN_TASK: &str = r#"{"tasks": [{
 "name": "learn-open-maria", "app": "fixture", "request": "open maria", "verb": "open",
 "routes": [
  [{"open": "reflexfixture://user?id=U3", "expect": "window.title contains \"Maria Garcia\"", "irreversible": false}],
  [{"press": "cmd+k", "expect": "focused(id=search)", "irreversible": false},
   {"type": "Maria", "expect": "children(id=results) == 1", "irreversible": false},
   {"press": "return", "expect": "window.title contains \"Maria Garcia\"", "irreversible": false}]
 ],
 "goal": "window.title contains \"Maria Garcia\" && focused(id=message)"
}]}"#;

/// The learning task.
pub fn learn_task() -> Task {
    // Checked by a test.
    TaskFile::parse(LEARN_TASK)
        .expect("the built-in learning task is valid")
        .tasks
        .remove(0)
}

/// The default cost model of the check: a slow deep link (60 ms) and fast
/// keys (5 ms each).
pub fn default_cost() -> CostModel {
    CostModel {
        cold_launch: Duration::ZERO,
        connection: Duration::ZERO,
        per_rung: BTreeMap::from([
            (Rung::Link, Duration::from_millis(60)),
            (Rung::Keyboard, Duration::from_millis(5)),
        ]),
    }
}

/// One round.
#[derive(Debug, Clone, Serialize)]
pub struct LearnRow {
    /// Round number, from zero.
    pub round: usize,
    /// The order `routes_by_time_to_done` gave before the round.
    pub order: Vec<String>,
    /// The route that ran.
    pub ran: String,
    /// True when it ran to explore, not because it was first.
    pub explored: bool,
    /// Its time-to-done, microseconds.
    pub time_to_done_us: Option<u64>,
    /// True when it reached the goal.
    pub ok: bool,
    /// Every route's stats after the round.
    pub stats: BTreeMap<String, RouteStats>,
}

/// The learning check's result.
#[derive(Debug, Clone, Serialize)]
pub struct LearnReport {
    /// Every round.
    pub rows: Vec<LearnRow>,
    /// The order before any run.
    pub initial_order: Vec<String>,
    /// The order after the last round.
    pub final_order: Vec<String>,
    /// The route with the lower measured median, once both are proven.
    pub faster: Option<String>,
    /// True when the final order starts with the faster route.
    pub faster_first: bool,
    /// The cost model.
    pub cost: CostModel,
}

/// Runs `rounds` rounds of the learning task, writing request lines.
pub fn run_learning(
    rounds: usize,
    cost: &CostModel,
    out: &Arc<JsonlRecorder>,
) -> Result<LearnReport, String> {
    let task = learn_task();
    let mut routine = task.routine();
    let learner = RouteLearner::new(&routine)?;
    let keys = |r: &reflex_types::Routine, order: &[usize]| -> Vec<String> {
        order.iter().filter_map(|&i| r.route_key(i)).collect()
    };
    let ladder: Vec<usize> = {
        let mut v: Vec<usize> = (0..routine.routes.len()).collect();
        v.sort_by_key(|&i| routine.routes[i].rung());
        v
    };
    let initial_order = keys(&routine, &routine.routes_by_time_to_done());
    let goal = task.end_predicate().map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for round in 0..rounds {
        let order = routine.routes_by_time_to_done();
        let unproven = ladder
            .iter()
            .copied()
            .find(|&i| RouteLearner::stats(&routine, i).ok < RouteStats::PROVEN_AFTER);
        // Exploring: that route alone. Otherwise the whole routine, and the
        // executor picks the route by its own order.
        let explore = unproven.filter(|&i| i != order[0]);
        let env0 = FixtureTarget::default().prepare(&task)?;
        let env = Env {
            sink: Arc::new(CostSink::new(
                Arc::clone(&env0.sink),
                cost.clone(),
                true,
                false,
            )),
            description: format!("{} + {}", env0.description, cost.describe()),
            ..env0
        };
        let ctx = base_ctx("learn", &task, u32::try_from(round).unwrap_or(0), &env);
        let request_id = format!("learn-{round}");
        let measure = Measure::start(&env, goal.clone());
        let unix0 = measure.request_end_unix_ms();
        let run_ctx = RunContext::new(request_id.clone(), task.request.clone(), Tier::Reflex)
            .with_app(env.app.clone())
            .with_request_end(unix0);
        let recorder = TaggedRecorder::holding(Arc::clone(out), ctx.clone());
        let exec = executor(
            measure.env(),
            SpeedMode::Fast,
            Duration::from_secs(2),
            Arc::new(recorder.clone()),
        );
        let outcome = match explore {
            Some(i) => run_single_route(&routine, i, &task.slot_values(), &run_ctx, &exec),
            None => exec.run_routine(&routine, &task.slot_values(), &run_ctx, &CancelToken::new()),
        };
        let Some(index) = explore.or(outcome.route.map(|r| r.index)) else {
            return Err(format!("round {round}: no route ran"));
        };
        let explored = explore.is_some();
        let key = routine.route_key(index).unwrap_or_default();
        recorder.release(&task.route_labels(index), Some(&key));
        let times = measure.finish(Duration::from_millis(500));
        let ok = outcome.status == RunStatus::Done
            && end_state(&env, &task, Duration::from_millis(200)) == Some(true);
        // The executor's time-to-done (milliseconds) is what the store keeps.
        let ttd_ms = outcome
            .route_result
            .as_ref()
            .and_then(|r| r.time_to_done_ms);
        learner.record(&mut routine, &key, ok, ttd_ms)?;
        out.write_or_count(&BenchLine::Request(runner_line(
            ctx,
            request_id,
            task.request.clone(),
            Tier::Reflex,
            unix0,
            times,
            RequestFacts {
                routine: Some(routine.id.to_string()),
                route: routine.route_key(index),
                steps_run: outcome.steps.iter().filter(|s| !s.record.skipped).count() as u32,
                steps_skipped: outcome.steps.iter().filter(|s| s.record.skipped).count() as u32,
                confirmations: 0,
                ok,
            },
        )));
        rows.push(LearnRow {
            round,
            order: keys(&routine, &order),
            ran: routine.route_key(index).unwrap_or_default(),
            explored,
            time_to_done_us: times.0.filter(|_| ok),
            ok,
            stats: routine.stats.routes.clone(),
        });
    }
    let final_order = keys(&routine, &routine.routes_by_time_to_done());
    let proven: Vec<(String, u64)> = routine
        .stats
        .routes
        .iter()
        .filter_map(|(k, s)| s.proven_ms().map(|ms| (k.clone(), ms)))
        .collect();
    let faster = (proven.len() == routine.routes.len())
        .then(|| {
            proven
                .iter()
                .min_by_key(|(_, ms)| *ms)
                .map(|(k, _)| k.clone())
        })
        .flatten();
    let faster_first = faster.is_some() && final_order.first() == faster.as_ref();
    Ok(LearnReport {
        rows,
        initial_order,
        final_order,
        faster,
        faster_first,
        cost: cost.clone(),
    })
}

/// The report as text.
pub fn render(r: &LearnReport) -> String {
    let mut out = format!(
        "Route learning check on a {} (not a real app)\n",
        r.cost.describe()
    );
    let mut t = Table::new([
        "round",
        "order before",
        "ran",
        "explore",
        "ttd",
        "ok",
        "stats after",
    ]);
    for row in &r.rows {
        let stats: Vec<String> = row
            .stats
            .iter()
            .map(|(k, s)| {
                format!(
                    "{k}: ok {}/{} p50 {}",
                    s.ok,
                    s.runs,
                    s.done_p50_ms.map_or("-".into(), |m| format!("{m}ms"))
                )
            })
            .collect();
        t.row([
            row.round.to_string(),
            row.order.join(" > "),
            row.ran.clone(),
            if row.explored { "yes" } else { "" }.to_owned(),
            row.time_to_done_us.map_or("-".into(), crate::stats::ms),
            row.ok.to_string(),
            stats.join("; "),
        ]);
    }
    out.push_str(&t.render());
    out.push_str(
        "explore = yes: that route ran alone to measure it; otherwise the whole routine ran and \
         the executor chose the route. ttd from the runner's clocks; the stats are folded from \
         the executor's time-to-done (ms) by the store's rule.\n",
    );
    out.push_str(&format!(
        "initial order (ladder): {}\nfinal order (time-to-done): {}\nfaster proven route: {}\n\
         faster route tried first after {} successes each: {}\n",
        r.initial_order.join(" > "),
        r.final_order.join(" > "),
        r.faster.as_deref().unwrap_or("-"),
        RouteStats::PROVEN_AFTER,
        if r.faster_first { "yes" } else { "NO" }
    ));
    out
}
