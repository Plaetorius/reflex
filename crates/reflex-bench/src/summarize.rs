//! `summarize`: time-to-done first (amendment 2: per task, route, app and
//! tier, ranked by median), then the seven clocks per path as the
//! breakdown, tier 3 split into client, network and model time, connection
//! time per session, and success rates from run lines.
//!
//! **Which request record counts.** A request can have two lines: the
//! executor's ([`RequestSource::Executor`], millisecond resolution) and the
//! runner's ([`RequestSource::Runner`], microseconds). Per request id the
//! executor's is used when there is one, the runner's otherwise
//! ([`TtdSource::Auto`]; `--ttd-source` picks one source); every
//! time-to-done row says which sources its numbers came from.
//!
//! A path is tier × tier 3 backend × actuation rung. The total of an action
//! is the sum of the six per-action clocks that ran (observation, transport,
//! inference, dispatch, app response, feedback). Connection is paid once per
//! session and is never part of an action's total; it is reported per
//! session.

use crate::log::{ActionLine, BenchLine, LoadedLog, RequestLine, RequestSource};
use crate::stats::{legend, ms, ms_marked, Dist};
use crate::table::Table;
use reflex_types::{Clocks, PlanBackend, Rung, Tier};
use serde::Serialize;
use std::collections::BTreeMap;

/// Tier × backend × rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct PathKey {
    /// The understanding tier.
    pub tier: Tier,
    /// The tier 3 backend; `None` for tiers 1 and 2.
    pub backend: Option<BackendKey>,
    /// The actuation rung.
    pub rung: Option<Rung>,
}

/// [`PlanBackend`] with an order, for use as a map key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKey {
    /// [`PlanBackend::Text`].
    Text,
    /// [`PlanBackend::Realtime`].
    Realtime,
}

impl From<PlanBackend> for BackendKey {
    fn from(b: PlanBackend) -> Self {
        match b {
            PlanBackend::Text => BackendKey::Text,
            PlanBackend::Realtime => BackendKey::Realtime,
        }
    }
}

/// Short name of a tier: `t1`, `t2`, `t3`.
pub fn tier_name(t: Tier) -> &'static str {
    match t {
        Tier::Reflex => "t1",
        Tier::Decide => "t2",
        Tier::Plan => "t3",
    }
}

/// Lowercase name of a rung.
pub fn rung_name(r: Rung) -> &'static str {
    match r {
        Rung::Api => "api",
        Rung::Link => "link",
        Rung::Ax => "ax",
        Rung::Keyboard => "keyboard",
        Rung::Pixel => "pixel",
    }
}

impl PathKey {
    /// The path of one action.
    pub fn of(a: &ActionLine) -> Self {
        PathKey {
            tier: a.record.tier,
            backend: a.ctx.backend.map(Into::into),
            rung: Some(a.record.rung),
        }
    }
}

impl std::fmt::Display for PathKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let backend = match self.backend {
            None => "-",
            Some(BackendKey::Text) => "text",
            Some(BackendKey::Realtime) => "realtime",
        };
        let rung = self.rung.map(rung_name).unwrap_or("-");
        write!(f, "{}/{backend}/{rung}", tier_name(self.tier))
    }
}

/// The names of the clocks, in table order. `total` is last.
pub const CLOCK_NAMES: [&str; 8] = [
    "connection",
    "observation",
    "transport",
    "inference",
    "dispatch",
    "app_response",
    "feedback",
    "total",
];

/// The value of a named clock of [`CLOCK_NAMES`]; `total` is
/// [`action_total_us`].
pub fn clock(c: &Clocks, name: &str) -> Option<u64> {
    match name {
        "connection" => c.connection_us,
        "observation" => c.observation_us,
        "transport" => c.transport_us,
        "inference" => c.inference_us,
        "dispatch" => c.dispatch_us,
        "app_response" => c.app_response_us,
        "feedback" => c.feedback_us,
        "total" => action_total_us(c),
        _ => None,
    }
}

/// The six per-action clocks summed, connection excluded. `None` when none
/// of them ran.
pub fn action_total_us(c: &Clocks) -> Option<u64> {
    let parts = [
        c.observation_us,
        c.transport_us,
        c.inference_us,
        c.dispatch_us,
        c.app_response_us,
        c.feedback_us,
    ];
    parts
        .iter()
        .any(Option::is_some)
        .then(|| parts.iter().flatten().sum())
}

/// Client time of a tier 3 action: observation + dispatch + feedback.
/// `None` when none of them ran.
pub fn client_us(c: &Clocks) -> Option<u64> {
    let parts = [c.observation_us, c.dispatch_us, c.feedback_us];
    parts
        .iter()
        .any(Option::is_some)
        .then(|| parts.iter().flatten().sum())
}

/// One path's clocks.
#[derive(Debug, Clone, Serialize)]
pub struct PathSummary {
    /// The path, as text: `tier/backend/rung`.
    pub path: String,
    /// The path.
    pub key: PathKey,
    /// Action lines on this path.
    pub actions: usize,
    /// Per clock name, the distribution of the actions where it ran.
    /// Connection here counts each action that carries it (the first after
    /// a session opened); see [`Tier3Summary::connection`] for per session.
    pub clocks: BTreeMap<String, Option<Dist>>,
}

/// Tier 3 time split three ways, per backend (amendment 1).
#[derive(Debug, Clone, Serialize)]
pub struct Tier3Summary {
    /// The backend.
    pub backend: BackendKey,
    /// Tier 3 actions.
    pub actions: usize,
    /// Client: observation + dispatch + feedback, per action.
    pub client: Option<Dist>,
    /// Network: transport, per action.
    pub network: Option<Dist>,
    /// Model: inference, per action.
    pub model: Option<Dist>,
    /// Connection: one sample per session.
    pub connection: Option<Dist>,
    /// Sessions seen.
    pub sessions: usize,
    /// True when any of these lines came from a scripted provider: network,
    /// model and connection time are then synthetic.
    pub synthetic: bool,
}

/// Success of runs, from run lines.
#[derive(Debug, Clone, Serialize)]
pub struct SuccessRow {
    /// The task, or the path, this row is about.
    pub name: String,
    /// Runs.
    pub runs: usize,
    /// Runs whose end-state predicate passed, unverified runs excluded.
    pub ok: usize,
    /// Runs the executor ended as delivered-goal-unverified (an
    /// irreversible step went out, the goal could not be verified). Not
    /// success, not a clean failure.
    pub unverified: usize,
}

impl SuccessRow {
    /// `ok / runs`, from 0 to 1.
    pub fn rate(&self) -> f64 {
        if self.runs == 0 {
            0.0
        } else {
            self.ok as f64 / self.runs as f64
        }
    }
}

/// Time-to-done of a group of requests (amendment 2).
#[derive(Debug, Clone, Serialize)]
pub struct TtdRow {
    /// The task, route, app or tier.
    pub name: String,
    /// Requests.
    pub requests: usize,
    /// Requests whose goal held.
    pub ok: usize,
    /// Time-to-done of the requests whose goal held, microseconds.
    pub time_to_done: Option<Dist>,
    /// Time-to-first-action, microseconds. Secondary.
    pub time_to_first_action: Option<Dist>,
    /// Steps run, summed.
    pub steps_run: u64,
    /// Steps skipped as already satisfied or redundant, summed.
    pub steps_skipped: u64,
    /// The sources of the records used: `executor`, `runner` or both.
    pub sources: String,
}

/// Time-to-done tables, each sorted by median time-to-done, fastest first;
/// rows with no successful request last.
#[derive(Debug, Clone, Serialize)]
pub struct TimeToDone {
    /// Per task, with tier and backend.
    pub by_task: Vec<TtdRow>,
    /// Per route (`RequestRecord.route`: a route key such as `link#0`, or
    /// `plan/<backend>`, or `policy/<name>`).
    pub by_route: Vec<TtdRow>,
    /// Per app.
    pub by_app: Vec<TtdRow>,
    /// Per tier, with backend for tier 3.
    pub by_tier: Vec<TtdRow>,
}

/// Which request lines the time-to-done tables use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TtdSource {
    /// Per request, the executor's line when there is one, else the
    /// runner's.
    #[default]
    Auto,
    /// Only the executor's lines (millisecond resolution).
    Executor,
    /// Only the runner's lines (microseconds; every request has one).
    Runner,
}

impl std::str::FromStr for TtdSource {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(TtdSource::Auto),
            "executor" => Ok(TtdSource::Executor),
            "runner" => Ok(TtdSource::Runner),
            o => Err(format!("{o:?} is not auto, executor or runner")),
        }
    }
}

/// One request line per request id, by `source`. In log order.
pub fn chosen_requests(log: &LoadedLog, source: TtdSource) -> Vec<&RequestLine> {
    let wanted = |r: &RequestLine| match source {
        TtdSource::Auto => true,
        TtdSource::Executor => r.source == RequestSource::Executor,
        TtdSource::Runner => r.source == RequestSource::Runner,
    };
    let rank = |r: &RequestLine| u8::from(r.source == RequestSource::Executor);
    let mut by_id: BTreeMap<(&str, &str), (usize, &RequestLine)> = BTreeMap::new();
    for (i, r) in log.requests().enumerate().filter(|(_, r)| wanted(r)) {
        let key = (r.ctx.bench.as_str(), r.record.request_id.as_str());
        by_id
            .entry(key)
            .and_modify(|(_, kept)| {
                if rank(r) > rank(kept) {
                    *kept = r;
                }
            })
            .or_insert((i, r));
    }
    let mut chosen: Vec<(usize, &RequestLine)> = by_id.into_values().collect();
    chosen.sort_by_key(|(i, _)| *i);
    chosen.into_iter().map(|(_, r)| r).collect()
}

/// The tier of a request, with backend for tier 3: `t1`, `t3/text`.
fn request_tier(r: &RequestLine) -> String {
    match r.ctx.backend {
        Some(b) => format!(
            "{}/{}",
            tier_name(r.record.tier),
            match BackendKey::from(b) {
                BackendKey::Text => "text",
                BackendKey::Realtime => "realtime",
            }
        ),
        None => tier_name(r.record.tier).to_owned(),
    }
}

fn ttd_rows<'a>(
    requests: &[&'a RequestLine],
    key: impl Fn(&'a RequestLine) -> String,
) -> Vec<TtdRow> {
    let mut groups: BTreeMap<String, Vec<&RequestLine>> = BTreeMap::new();
    for r in requests {
        groups.entry(key(r)).or_default().push(r);
    }
    let mut rows: Vec<TtdRow> = groups
        .into_iter()
        .map(|(name, rs)| {
            let mut sources: Vec<&str> = rs
                .iter()
                .map(|r| match r.source {
                    RequestSource::Executor => "executor",
                    RequestSource::Runner => "runner",
                })
                .collect();
            sources.sort_unstable();
            sources.dedup();
            TtdRow {
                name,
                requests: rs.len(),
                ok: rs.iter().filter(|r| r.record.ok).count(),
                time_to_done: Dist::of(
                    rs.iter().filter(|r| r.record.ok).filter_map(|r| r.ttd_us()),
                ),
                time_to_first_action: Dist::of(rs.iter().filter_map(|r| r.ttfa_us())),
                steps_run: rs.iter().map(|r| u64::from(r.record.steps_run)).sum(),
                steps_skipped: rs.iter().map(|r| u64::from(r.record.steps_skipped)).sum(),
                sources: sources.join("+"),
            }
        })
        .collect();
    rows.sort_by_key(|r| {
        (
            r.time_to_done.as_ref().map_or(u64::MAX, |d| d.p50),
            r.name.clone(),
        )
    });
    rows
}

/// The time-to-done tables of a log, from the request lines `source` picks.
pub fn time_to_done(log: &LoadedLog, source: TtdSource) -> TimeToDone {
    let requests = chosen_requests(log, source);
    TimeToDone {
        by_task: ttd_rows(&requests, |r| {
            format!(
                "{} [{}]",
                r.ctx.task.as_deref().unwrap_or("?"),
                request_tier(r)
            )
        }),
        by_route: ttd_rows(&requests, |r| {
            r.record.route.clone().unwrap_or_else(|| "-".into())
        }),
        by_app: ttd_rows(&requests, |r| {
            r.record
                .app
                .as_ref()
                .map(|a| a.as_str().to_owned())
                .or_else(|| r.ctx.app.clone())
                .unwrap_or_else(|| "-".into())
        }),
        by_tier: ttd_rows(&requests, request_tier),
    }
}

/// A time-to-done table: time-to-done first, then time-to-first-action,
/// success and steps.
pub fn ttd_table(rows: &[TtdRow], first: &str) -> String {
    let mut t = Table::new([
        first,
        "ttd p50",
        "ttd p95",
        "n",
        "ttfa p50",
        "requests",
        "ok",
        "steps run",
        "skipped",
        "source",
    ]);
    for r in rows {
        let (p50, p95, n) = match &r.time_to_done {
            Some(d) => (
                ms_marked(d.p50, d.p50_low_n),
                ms_marked(d.p95, d.p95_low_n),
                d.n.to_string(),
            ),
            None => ("-".into(), "-".into(), "0".into()),
        };
        t.row([
            r.name.clone(),
            p50,
            p95,
            n,
            r.time_to_first_action
                .as_ref()
                .map_or("-".into(), |d| ms_marked(d.p50, d.p50_low_n)),
            r.requests.to_string(),
            r.ok.to_string(),
            r.steps_run.to_string(),
            r.steps_skipped.to_string(),
            r.sources.clone(),
        ]);
    }
    t.render()
}

/// Everything `summarize` prints.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    /// Lines read.
    pub lines: usize,
    /// Lines skipped as corrupt.
    pub corrupt: usize,
    /// Time-to-done, the north-star metric. Printed first.
    pub time_to_done: TimeToDone,
    /// Per path.
    pub paths: Vec<PathSummary>,
    /// Per tier 3 backend.
    pub tier3: Vec<Tier3Summary>,
    /// Success per task (with tier and backend in the name).
    pub success_by_task: Vec<SuccessRow>,
    /// Success per path.
    pub success_by_path: Vec<SuccessRow>,
    /// Distinct target descriptions seen, for example
    /// `fixture-headless response_delay_ms=0`.
    pub targets: Vec<String>,
}

/// Builds the summary of a loaded log, time-to-done from
/// [`TtdSource::Auto`].
pub fn summarize(log: &LoadedLog) -> Summary {
    summarize_with(log, TtdSource::Auto)
}

/// Builds the summary of a loaded log, time-to-done from `source`.
pub fn summarize_with(log: &LoadedLog, source: TtdSource) -> Summary {
    let mut by_path: BTreeMap<PathKey, Vec<&ActionLine>> = BTreeMap::new();
    for a in log.actions() {
        by_path.entry(PathKey::of(a)).or_default().push(a);
    }
    let paths = by_path
        .iter()
        .map(|(key, lines)| PathSummary {
            path: key.to_string(),
            key: *key,
            actions: lines.len(),
            clocks: CLOCK_NAMES
                .iter()
                .map(|name| {
                    let d = Dist::of(lines.iter().filter_map(|a| clock(&a.record.clocks, name)));
                    ((*name).to_owned(), d)
                })
                .collect(),
        })
        .collect();

    let mut by_backend: BTreeMap<BackendKey, Vec<&ActionLine>> = BTreeMap::new();
    for a in log.actions().filter(|a| a.record.tier == Tier::Plan) {
        if let Some(b) = a.ctx.backend {
            by_backend.entry(b.into()).or_default().push(a);
        }
    }
    let tier3 = by_backend
        .into_iter()
        .map(|(backend, lines)| {
            // One connection sample per session: the first action that
            // carries the clock. Actions without a session id each count
            // as their own session.
            let mut per_session: BTreeMap<String, u64> = BTreeMap::new();
            let mut anonymous = Vec::new();
            for a in &lines {
                if let Some(c) = a.record.clocks.connection_us {
                    match &a.ctx.session {
                        Some(s) => {
                            per_session.entry(s.clone()).or_insert(c);
                        }
                        None => anonymous.push(c),
                    }
                }
            }
            let mut sessions: Vec<&String> = lines
                .iter()
                .filter_map(|a| a.ctx.session.as_ref())
                .collect();
            sessions.sort();
            sessions.dedup();
            Tier3Summary {
                backend,
                actions: lines.len(),
                client: Dist::of(lines.iter().filter_map(|a| client_us(&a.record.clocks))),
                network: Dist::of(lines.iter().filter_map(|a| a.record.clocks.transport_us)),
                model: Dist::of(lines.iter().filter_map(|a| a.record.clocks.inference_us)),
                connection: Dist::of(per_session.values().copied().chain(anonymous.clone())),
                sessions: sessions.len() + anonymous.len(),
                synthetic: lines.iter().any(|a| a.ctx.synthetic_upstream),
            }
        })
        .collect();

    let mut by_task: BTreeMap<String, SuccessRow> = BTreeMap::new();
    let mut by_run_path: BTreeMap<PathKey, SuccessRow> = BTreeMap::new();
    for r in log.runs() {
        let backend = r.ctx.backend.map(BackendKey::from);
        let key = PathKey {
            tier: r.tier,
            backend,
            rung: r.rung,
        };
        let task = format!(
            "{} [{}]",
            r.ctx.task.as_deref().unwrap_or("?"),
            PathKey { rung: None, ..key }
                .to_string()
                .trim_end_matches("/-")
        );
        for (name, row) in [
            (task.clone(), by_task.entry(task).or_insert_with(empty_row)),
            (
                key.to_string(),
                by_run_path.entry(key).or_insert_with(empty_row),
            ),
        ] {
            row.name = name;
            row.runs += 1;
            let unverified = r.status == crate::suite::UNVERIFIED;
            row.unverified += usize::from(unverified);
            row.ok += usize::from(r.success && !unverified);
        }
    }
    let mut targets: Vec<String> = log
        .lines
        .iter()
        .filter_map(|l| match l {
            BenchLine::Action(a) => a.ctx.target.clone(),
            BenchLine::Run(r) => r.ctx.target.clone(),
            BenchLine::Request(r) => r.ctx.target.clone(),
        })
        .collect();
    targets.sort();
    targets.dedup();

    Summary {
        lines: log.lines.len(),
        corrupt: log.corrupt.len(),
        time_to_done: time_to_done(log, source),
        paths,
        tier3,
        success_by_task: by_task.into_values().collect(),
        success_by_path: by_run_path.into_values().collect(),
        targets,
    }
}

fn empty_row() -> SuccessRow {
    SuccessRow {
        name: String::new(),
        runs: 0,
        ok: 0,
        unverified: 0,
    }
}

fn dist_cells(d: &Option<Dist>) -> [String; 5] {
    match d {
        None => ["0".into(), "-".into(), "-".into(), "-".into(), "-".into()],
        Some(d) => [
            d.n.to_string(),
            ms_marked(d.p50, d.p50_low_n),
            ms_marked(d.p95, d.p95_low_n),
            ms(d.min),
            ms(d.max),
        ],
    }
}

/// The summary as the text tables `summarize` prints.
pub fn render(s: &Summary) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} line(s) read, {} corrupt line(s) skipped.\n",
        s.lines, s.corrupt
    ));
    for t in &s.targets {
        out.push_str(&format!("target: {t}\n"));
    }
    if s.targets.iter().any(|t| t.starts_with("fixture-headless")) {
        out.push_str(
            "The target is the headless fixture model: app_response is the model's configured \
             delay, not a real app's response time.\n",
        );
    }
    out.push_str(&render_ttd(&s.time_to_done));
    out.push_str("\nBreakdown: clocks per path (path = tier/backend/rung)\n");
    let mut t = Table::new(["path", "clock", "n", "p50", "p95", "min", "max"]);
    for p in &s.paths {
        for name in CLOCK_NAMES {
            let d = p.clocks.get(name).cloned().flatten();
            if d.is_none() && name != "total" {
                continue;
            }
            let [n, p50, p95, min, max] = dist_cells(&d);
            t.row([p.path.clone(), name.to_owned(), n, p50, p95, min, max]);
        }
    }
    out.push_str(&t.render());
    out.push_str("total = observation + transport + inference + dispatch + app_response + feedback of one action; connection is per session and never in total.\n");

    if !s.tier3.is_empty() {
        out.push_str("\nTier 3 time split (amendment 1)\n");
        let mut t = Table::new(["backend", "group", "n", "p50", "p95", "min", "max"]);
        for b in &s.tier3 {
            let name = match b.backend {
                BackendKey::Text => "text",
                BackendKey::Realtime => "realtime",
            };
            for (group, d) in [
                ("client (obs+dispatch+feedback)", &b.client),
                ("network (transport)", &b.network),
                ("model (inference)", &b.model),
                ("connection (per session)", &b.connection),
            ] {
                let [n, p50, p95, min, max] = dist_cells(d);
                t.row([name.to_owned(), group.to_owned(), n, p50, p95, min, max]);
            }
        }
        out.push_str(&t.render());
        for b in s.tier3.iter().filter(|b| b.synthetic) {
            let name = match b.backend {
                BackendKey::Text => "text",
                BackendKey::Realtime => "realtime",
            };
            out.push_str(&format!(
                "SYNTHETIC ({name}): network, model and connection times come from a scripted \
                 provider. They are not measurements of any real provider.\n"
            ));
        }
    }

    if !s.success_by_task.is_empty() {
        out.push_str("\nSuccess per task (end-state predicate, evaluated by the checker)\n");
        out.push_str(&success_table(&s.success_by_task, "task [tier/backend]"));
        out.push_str("\nSuccess per path\n");
        out.push_str(&success_table(&s.success_by_path, "path"));
        out.push_str(
            "ok = the goal (end-state predicate) held, by the checker. unverified = the \
             executor delivered an irreversible step and could not verify the goal: neither ok \
             nor a clean failure. rate = ok / runs.\n",
        );
    }
    out.push('\n');
    out.push_str(&legend());
    out.push('\n');
    out
}

/// The four time-to-done tables, with their definitions.
pub fn render_ttd(t: &TimeToDone) -> String {
    if t.by_task.is_empty() {
        return "\nTime-to-done: no request lines in this log.\n".into();
    }
    let mut out = String::from(
        "\nTime-to-done (ttd): end of request to the goal predicate true. ttfa: end of request \
         to the first input delivered. Over requests whose goal held; sorted by median ttd.\n\
         source: executor = the executor's RequestRecord (ms resolution); runner = the \
         runner's own clocks (request end = submit, done = checker sees the goal).\n",
    );
    for (title, rows, first) in [
        ("per task", &t.by_task, "task [tier]"),
        ("per route", &t.by_route, "route"),
        ("per app", &t.by_app, "app"),
        ("per tier", &t.by_tier, "tier"),
    ] {
        out.push_str(&format!("\nTime-to-done {title}\n"));
        out.push_str(&ttd_table(rows, first));
    }
    out
}

/// A success table: name, runs, ok, rate.
pub fn success_table(rows: &[SuccessRow], first: &str) -> String {
    let mut t = Table::new([first, "runs", "ok", "unverified", "rate"]);
    for r in rows {
        t.row([
            r.name.clone(),
            r.runs.to_string(),
            r.ok.to_string(),
            r.unverified.to_string(),
            format!("{:.1}%", 100.0 * r.rate()),
        ]);
    }
    t.render()
}
