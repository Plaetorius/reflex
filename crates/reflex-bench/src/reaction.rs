//! The reaction benchmark (amendment 1): a moving-target click test.
//!
//! A loop observes the tree, finds the enabled Button titled `Target`,
//! presses it through the executor (checked: the counter must go up by one)
//! and repeats, for a fixed number of clicks or a fixed duration.
//!
//! - **Direct (tier 1 style):** the loop reads the tree and builds the step
//!   itself. Observation is the snapshot.
//! - **Tier 3 (text, realtime):** each click is one request to a planner on
//!   a scripted provider. The planner reads the tree (and, for realtime,
//!   a synthetic frame), sends it; the scripted model answers with a press on
//!   the cell it finds titled `Target` in the text it was sent. Network and
//!   model time are synthetic.
//!
//! **See-to-click** is from the moment the target appeared to the moment
//! the press left the executor (the call into the input sink):
//! the appearance is the `TitleChanged` event of the target's move (its
//! `AxEvent::at`), and for the first target, the moment the loop started
//! after seeding. **Snapshot-to-click** is from the start of the loop's own
//! snapshot (direct) or of the planner request (tier 3) to the same moment.
//! **Time-to-done** (the amendment 2 metric, first in the table) is from the
//! target appearing to the press's check confirming the hit (the counter
//! went up by one) and the step returning. Clicks per minute = successful
//! clicks / wall time of the loop.

use crate::log::{JsonlRecorder, LineContext, TaggedRecorder};
use crate::sinks::StampSink;
use crate::stats::Dist;
use crate::suite::{executor, micros, Script, ScriptedTier3};
use crate::target::Env;
use reflex_act::{RunContext, StepStatus};
use reflex_types::{
    AxEventKind, AxNode, AxTree, CancelToken, Clocks, PlanBackend, Selector, SlotValues, SpeedMode,
    Step, StepAction, Tier,
};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Identifier of the reaction grid group in the fixture contract.
pub const GRID_ID: &str = "reaction";
/// Identifier of the reaction counter in the fixture contract.
pub const COUNTER_ID: &str = "reaction-count";
/// Title of the one enabled cell.
pub const TARGET_TITLE: &str = "Target";

/// Settings of one reaction loop.
#[derive(Debug, Clone)]
pub struct ReactionConfig {
    /// Stop after this many successful clicks.
    pub clicks: u32,
    /// Also stop once this much time has passed, when set.
    pub duration: Option<Duration>,
    /// Stop after this many failed attempts in a row.
    pub max_misses: u32,
    /// The seed the grid was placed from (printed with the result).
    pub seed: u64,
    /// The target's response delay (printed with the result).
    pub response_delay: Duration,
    /// Check timeout of each press.
    pub check_timeout: Duration,
}

impl Default for ReactionConfig {
    fn default() -> Self {
        ReactionConfig {
            clicks: 100,
            duration: None,
            max_misses: 5,
            seed: 7,
            response_delay: Duration::ZERO,
            check_timeout: Duration::from_millis(2000),
        }
    }
}

/// Which loop to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReactionMode {
    /// The loop reads the tree and presses itself (tier 1 style).
    Direct,
    /// Each click is a tier 3 request on this backend, scripted provider.
    Planner(PlanBackend),
}

impl ReactionMode {
    /// `direct`, `t3-text` or `t3-realtime`.
    pub fn name(&self) -> &'static str {
        match self {
            ReactionMode::Direct => "direct",
            ReactionMode::Planner(PlanBackend::Text) => "t3-text",
            ReactionMode::Planner(PlanBackend::Realtime) => "t3-realtime",
        }
    }
}

/// The result of one reaction loop.
#[derive(Debug, Clone, Serialize)]
pub struct ReactionResult {
    /// `direct`, `t3-text` or `t3-realtime`.
    pub mode: String,
    /// `t1` or `t3`.
    pub tier: String,
    /// The grid's seed.
    pub seed: u64,
    /// The target's response delay in milliseconds.
    pub response_delay_ms: u64,
    /// Presses attempted.
    pub attempts: u32,
    /// Presses whose check passed.
    pub clicks: u32,
    /// The counter at the end, read from the tree.
    pub final_count: Option<u64>,
    /// Wall time of the loop, in microseconds.
    pub elapsed_us: u64,
    /// Successful clicks per minute.
    pub clicks_per_minute: f64,
    /// Time-to-done per click, microseconds: target appearing to the hit
    /// confirmed. Successful clicks.
    pub time_to_done: Option<Dist>,
    /// See-to-click, microseconds, successful clicks.
    pub see_to_click: Option<Dist>,
    /// Snapshot-to-click, microseconds, successful clicks.
    pub snapshot_to_click: Option<Dist>,
    /// True when network and model time came from a scripted provider.
    pub synthetic: bool,
    /// What the target was.
    pub target: String,
}

/// The identifier of the enabled `Target` cell inside the grid, and the
/// counter's value.
pub fn find_target(tree: &AxTree) -> (Option<String>, Option<u64>) {
    let grid = tree.root.find(&Selector::id(GRID_ID));
    let mut cell = None;
    if let Some(grid) = grid {
        grid.walk(&mut |n: &AxNode| {
            if cell.is_none()
                && n.enabled
                && n.title.as_deref() == Some(TARGET_TITLE)
                && n.role
                    .trim_start_matches("AX")
                    .eq_ignore_ascii_case("Button")
            {
                cell.clone_from(&n.identifier);
            }
        });
    }
    let count = tree
        .root
        .find(&Selector::id(COUNTER_ID))
        .and_then(|n| n.value.as_deref())
        .and_then(|v| v.trim().parse().ok());
    (cell, count)
}

/// The press of one cell, checked by the counter reaching `next`.
pub fn press_step(cell: &str, next: u64) -> Step {
    Step::new(StepAction::AxPress(Selector::id(cell)))
        .expecting(&format!("value(id={COUNTER_ID}) == \"{next}\""))
}

/// The scripted model's answer to a turn: find the target cell and the
/// counter in the tree text the planner sent, press the cell, expect the
/// counter to go up. `None` when the text holds no target.
pub fn model_answer(sent: &str) -> Option<String> {
    let attr = |line: &str, key: &str| -> Option<String> {
        let start = line.find(&format!("{key}=\""))? + key.len() + 2;
        let end = line[start..].find('"')? + start;
        Some(line[start..end].to_owned())
    };
    let mut cell = None;
    let mut count: Option<u64> = None;
    for line in sent.lines() {
        if line.contains(&format!("title=\"{TARGET_TITLE}\"")) && !line.contains(" disabled") {
            cell = cell.or_else(|| attr(line, "id"));
        }
        if line.contains(&format!("id=\"{COUNTER_ID}\"")) {
            count = attr(line, "value").and_then(|v| v.parse().ok());
        }
    }
    let step = reflex_types::PlanStep {
        action: StepAction::AxPress(Selector::id(&cell?)),
        slots: Default::default(),
        expect: Some(format!(
            "value(id={COUNTER_ID}) == \"{}\"",
            count.unwrap_or(0) + 1
        )),
        risk: None,
        via: None,
        check: None,
    };
    Some(format!(
        "{}\n{{\"done\": true}}\n",
        serde_json::to_string(&step).ok()?
    ))
}

/// Runs one reaction loop on `env`, which must already hold a seeded grid.
/// `t3` is required for [`ReactionMode::Planner`].
pub fn run_reaction(
    env: &Env,
    mode: ReactionMode,
    config: &ReactionConfig,
    out: &Arc<JsonlRecorder>,
    t3: Option<&mut ScriptedTier3>,
) -> Result<ReactionResult, String> {
    let stamp = Arc::new(StampSink::new(Arc::clone(&env.sink)));
    let timed = Env {
        sink: stamp.clone(),
        ..env.clone()
    };
    let backend = match mode {
        ReactionMode::Direct => None,
        ReactionMode::Planner(b) => Some(b),
    };
    let ctx = LineContext {
        bench: "reaction".into(),
        task: Some(format!("reaction-{}", mode.name())),
        app: Some(env.app.to_string()),
        run: None,
        backend,
        session: t3.as_ref().map(|t| t.session_id.clone()),
        synthetic_upstream: backend.is_some(),
        target: Some(env.description.clone()),
    };
    let exec = executor(
        &timed,
        SpeedMode::Fast,
        config.check_timeout,
        Arc::new(TaggedRecorder::new(Arc::clone(out), ctx)),
    );
    let events = env
        .source
        .subscribe(&env.app)
        .map_err(|e| format!("subscribe: {e}"))?;
    let tier = if backend.is_some() {
        Tier::Plan
    } else {
        Tier::Reflex
    };
    let mut t3 = t3;
    if backend.is_some() && t3.is_none() {
        return Err("a tier 3 loop needs a tier 3 session".into());
    }

    let cancel = CancelToken::new();
    let started = Instant::now();
    let mut appeared = started;
    let (mut attempts, mut clicks, mut misses) = (0u32, 0u32, 0u32);
    let mut see = Vec::new();
    let mut snap = Vec::new();
    let mut done = Vec::new();
    while clicks < config.clicks
        && misses < config.max_misses
        && config.duration.is_none_or(|d| started.elapsed() < d)
    {
        let calls_before = stamp.calls();
        let t_obs = Instant::now();
        let ok = match (&mut t3, backend) {
            (None, _) => {
                let tree = env
                    .source
                    .snapshot(&env.app)
                    .map_err(|e| format!("snapshot: {e}"))?;
                let observation = t_obs.elapsed();
                let (Some(cell), count) = find_target(&tree) else {
                    return Err("no enabled Target cell in the tree".into());
                };
                let run_ctx = RunContext::new(
                    format!("reaction-direct-{attempts}"),
                    "click the target",
                    tier,
                )
                .with_app(env.app.clone())
                .with_upstream(Clocks {
                    observation_us: Some(micros(observation)),
                    ..Clocks::default()
                });
                let step = press_step(&cell, count.unwrap_or(0) + 1);
                let o = exec.run_step(
                    &step,
                    &SlotValues::new(),
                    &run_ctx,
                    attempts as usize,
                    &cancel,
                );
                o.status == StepStatus::Done
            }
            (Some(t3), _) => {
                t3.script(Script::FromState(model_answer));
                let run_ctx = RunContext::new(
                    format!("reaction-{}-{attempts}", mode.name()),
                    "click the target",
                    tier,
                )
                .with_app(env.app.clone());
                let n = attempts as usize;
                let (outcomes, error) = t3.run(&exec, &timed, &run_ctx, |_, _| n);
                error.is_none()
                    && outcomes.len() == 1
                    && outcomes.iter().all(|o| o.status == StepStatus::Done)
            }
        };
        let confirmed = Instant::now();
        attempts += 1;
        let delivered = stamp.stamps().get(calls_before).copied();
        // The target moved when the press landed: take the latest title
        // change as the moment the next target appeared.
        let moved = events
            .try_iter()
            .filter(|e| e.kind == AxEventKind::TitleChanged)
            .map(|e| e.at)
            .max();
        if ok {
            clicks += 1;
            misses = 0;
            done.push(micros(confirmed.saturating_duration_since(appeared)));
            if let Some(d) = delivered {
                see.push(micros(d.saturating_duration_since(appeared)));
                snap.push(micros(d.saturating_duration_since(t_obs)));
            }
        } else {
            misses += 1;
        }
        if let Some(m) = moved {
            appeared = m;
        }
    }
    let elapsed = started.elapsed();
    let final_count = env
        .source
        .snapshot(&env.app)
        .ok()
        .and_then(|t| find_target(&t).1);
    let minutes = elapsed.as_secs_f64() / 60.0;
    Ok(ReactionResult {
        mode: mode.name().into(),
        tier: crate::summarize::tier_name(tier).into(),
        seed: config.seed,
        response_delay_ms: u64::try_from(config.response_delay.as_millis()).unwrap_or(u64::MAX),
        attempts,
        clicks,
        final_count,
        elapsed_us: micros(elapsed),
        clicks_per_minute: if minutes > 0.0 {
            f64::from(clicks) / minutes
        } else {
            0.0
        },
        time_to_done: Dist::of(done),
        see_to_click: Dist::of(see),
        snapshot_to_click: Dist::of(snap),
        synthetic: backend.is_some(),
        target: env.description.clone(),
    })
}

/// The results as a text table.
pub fn render(results: &[ReactionResult]) -> String {
    use crate::stats::{legend, ms, ms_marked};
    let mut t = crate::table::Table::new([
        "mode",
        "ttd p50",
        "ttd p95",
        "delay_ms",
        "seed",
        "clicks",
        "attempts",
        "clicks/min",
        "see p50",
        "see p95",
        "snap p50",
        "snap p95",
        "see max",
    ]);
    for r in results {
        let d = |d: &Option<Dist>, p95: bool| match d {
            None => "-".to_owned(),
            Some(d) if p95 => ms_marked(d.p95, d.p95_low_n),
            Some(d) => ms_marked(d.p50, d.p50_low_n),
        };
        t.row([
            r.mode.clone(),
            d(&r.time_to_done, false),
            d(&r.time_to_done, true),
            r.response_delay_ms.to_string(),
            r.seed.to_string(),
            r.clicks.to_string(),
            r.attempts.to_string(),
            format!("{:.0}", r.clicks_per_minute),
            d(&r.see_to_click, false),
            d(&r.see_to_click, true),
            d(&r.snapshot_to_click, false),
            d(&r.snapshot_to_click, true),
            r.see_to_click
                .map(|d| ms(d.max))
                .unwrap_or_else(|| "-".into()),
        ]);
    }
    let mut out = t.render();
    out.push_str(
        "ttd = from the target appearing to the hit confirmed by the press's check. \
         see = from the target appearing (its move event, or the loop start for the first) to \
         the press entering the input sink. snap = from the start of the snapshot (direct) or \
         of the planner request (t3) to the same moment. delay_ms = the fixture model's \
         configured response delay: the target moves that long after a press.\n",
    );
    if results.iter().any(|r| r.synthetic) {
        out.push_str(
            "SYNTHETIC: t3 rows use a scripted provider. Their network and model times are not \
             measurements of any real provider; only the client-side work is real.\n",
        );
    }
    let mut targets: Vec<&str> = results.iter().map(|r| r.target.as_str()).collect();
    targets.dedup();
    for t in targets {
        out.push_str(&format!(
            "target: {t} (headless fixture model: app response is the model's configured delay, \
             not a real app's)\n"
        ));
    }
    out.push_str(&legend());
    out.push('\n');
    out
}
