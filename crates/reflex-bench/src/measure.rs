//! `reflex-bench results`: the one command that produces the measured
//! numbers for the docs.
//!
//! It runs everything that can run offline, without a real app and without
//! the user's voice, and gathers the numbers into one [`Results`]:
//!
//! 1. request resolution on the matcher corpus, tier 1 only, with no app
//!    and with the expected app in front ([`crate::matching`]): tier 1 hit
//!    rate, wrong matches, share left for tier 3, time to decision;
//! 2. the misheard corpus: recovered, nothing, wrong;
//! 3. the fixture task suite ([`crate::suite`]) on the headless fixture
//!    model: time-to-done and time to first action per tier, success,
//!    confirmations per request, false confirmations, missed irreversible;
//! 4. failure injection ([`crate::inject`]), with dropped inputs (H10) and
//!    with inputs applied late: recovered, wrong end state with a reported
//!    success, failed visibly.
//!
//! The raw logs of 3 and 4 are written next to the results files
//! (`suite.jsonl`, `inject.jsonl`, `inject-late.jsonl`), so every number
//! has its raw data. The load average is read at the start and the end; a
//! busy machine makes every latency "not quotable" ([`crate::provenance`]).

use crate::confirm;
use crate::fixture::FixtureTarget;
use crate::inject::{self, InjectConfig};
use crate::log::{shown_path, JsonlRecorder, RequestLine};
use crate::matching::{self, CorpusRun, Front, MisheardRun};
use crate::pending;
use crate::provenance::{load_average, Commit, LoadRecord, Machine};
use crate::results::{Basis, Better, Metric, Results, Section, Settings, Unit, SCHEMA};
use crate::sinks::Fault;
use crate::stats::Dist;
use crate::suite::{self, SuiteConfig};
use crate::summarize::{self, TtdSource};
use crate::task::Task;
use reflex_types::Tier;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The bundle id the misheard table's view commands belong to: they are
/// scored with this app in front, as the `reflex-match` test does.
pub const MISHEARD_FRONT: &str = "com.apple.iCal";

/// What one `results` run does.
#[derive(Debug, Clone)]
pub struct MeasureConfig {
    /// The command line as shown in the results.
    pub command: String,
    /// Where the results and raw logs go.
    pub out: PathBuf,
    /// Fixture tasks.
    pub tasks: Vec<Task>,
    /// Their file, as shown.
    pub tasks_name: String,
    /// Labeled utterances replacing the shipped set (JSONL text), with its
    /// shown name.
    pub utterances: Option<(String, String)>,
    /// Runs per fixture task, per tier and backend.
    pub runs: u32,
    /// The fixture model's response delay.
    pub response_delay: Duration,
    /// Faulted runs per fault (dropped, late), at most one per checked
    /// step of each tier 1 task: the default injects every such step once.
    /// 0 skips injection.
    pub failures: usize,
    /// How late a late input is applied, in milliseconds. Above the
    /// injection's check timeout (200 ms), so the check times out first.
    pub late_ms: u64,
    /// A label for the machine, for example `Apple M4`.
    pub machine_label: Option<String>,
}

impl MeasureConfig {
    /// Defaults: the built-in fixture tasks, 5 runs, no delay, 50 failures.
    pub fn new(out: PathBuf) -> MeasureConfig {
        MeasureConfig {
            command: "reflex-bench results".into(),
            out,
            tasks: crate::task::TaskFile::fixture().tasks,
            tasks_name: "crates/reflex-bench/tasks/fixture.json".into(),
            utterances: None,
            runs: 5,
            response_delay: Duration::ZERO,
            failures: usize::MAX,
            late_ms: 300,
            machine_label: None,
        }
    }
}

/// Microseconds to milliseconds.
fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

/// p50 and p95 metrics of a distribution in microseconds, shown in ms.
fn dist_ms(prefix: &str, label: &str, d: Option<Dist>, basis: Basis) -> [Metric; 2] {
    let n = d.map_or(0, |d| d.n);
    let one = |p: &str, v: Option<u64>| {
        Metric::new(
            &format!("{prefix}_{p}"),
            &format!("{label} {p}"),
            v.map(ms),
            Unit::Ms,
            Better::Lower,
        )
        .with_n(n)
        .basis(basis)
    };
    [one("p50", d.map(|d| d.p50)), one("p95", d.map(|d| d.p95))]
}

fn corpus_section(run: &CorpusRun, corpus: &str) -> Section {
    let r = &run.report;
    let lat = |id: &str, label: &str, l: &reflex_match::bench::Latency| {
        [
            Metric::new(
                &format!("{id}_p50"),
                &format!("{label} p50"),
                (l.samples > 0).then_some(l.p50_us),
                Unit::Us,
                Better::Lower,
            )
            .with_n(l.samples),
            Metric::new(
                &format!("{id}_p95"),
                &format!("{label} p95"),
                (l.samples > 0).then_some(l.p95_us),
                Unit::Us,
                Better::Lower,
            )
            .with_n(l.samples),
        ]
    };
    let mut metrics = vec![
        Metric::count(
            "utterances",
            "labeled utterances",
            r.utterances,
            Better::Neither,
        ),
        Metric::count("routines", "routines loaded", r.routines, Better::Neither),
        Metric::rate(
            "tier1_hit",
            "tier 1 hit rate (expected routine settled at tier 1)",
            r.tier1_hit.n,
            r.tier1_hit.of,
            Better::Higher,
        ),
        Metric::count(
            "wrong_match",
            "wrong matches (a routine other than the expected one fired)",
            r.wrong_routine.n,
            Better::Lower,
        )
        .with_n(r.wrong_routine.of),
        Metric::rate(
            "wrong_match_rate",
            "wrong-match rate (H2)",
            r.wrong_routine.n,
            r.wrong_routine.of,
            Better::Lower,
        ),
        Metric::count(
            "wrong_on_negation",
            "wrong fires on negated requests",
            r.wrong_fire_on_negation.n,
            Better::Lower,
        )
        .with_n(r.wrong_fire_on_negation.of),
        Metric::rate(
            "none_correct",
            "requests for no routine that matched none",
            r.none_correct.n,
            r.none_correct.of,
            Better::Higher,
        ),
        Metric::rate(
            "accuracy",
            "settled on the labeled answer",
            r.accuracy.n,
            r.accuracy.of,
            Better::Higher,
        ),
        Metric::rate(
            "tier3_share",
            "share of requests handed to tier 3",
            r.escalated,
            r.utterances,
            Better::Lower,
        ),
    ];
    metrics.extend(lat(
        "decision_final",
        "time to decision per final transcript",
        &r.final_latency,
    ));
    metrics.extend(lat(
        "decision_partial",
        "time to decision per partial transcript",
        &r.partial_latency,
    ));
    let (id, title, setup) = match run.front.as_str() {
        "none" => (
            "matcher.typed",
            "Request resolution, no app in front",
            "Tier 1 only, as the app runs it (no decision model, D30). No app in front, as for a \
             typed request: the matching scope keeps global routines and those whose request \
             names their app (v2 7.4).",
        ),
        _ => (
            "matcher.front",
            "Request resolution, expected app in front",
            "Tier 1 only, as the app runs it. The expected routine's app is in front for each \
             utterance.",
        ),
    };
    Section {
        id: id.into(),
        title: title.into(),
        corpus: corpus.into(),
        setup: setup.into(),
        informs: vec!["H1 (proxy)".into(), "H2".into(), "tier 1 target".into()],
        metrics,
        notes: vec![
            "The corpus is hand-written, not a user's requests: it is not evidence for H1 or H2 \
             on real use."
                .into(),
            "Time to decision is one matcher call on this machine, from a transcript event to \
             its decisions; speech recognition and the executor are not in it."
                .into(),
            "Tier 3 share counts every utterance whose last decision went to tier 3, including \
             those that should match nothing."
                .into(),
        ],
    }
}

fn misheard_section(runs: &[MisheardRun]) -> Section {
    let mut metrics = Vec::new();
    for r in runs {
        let tag = if r.front == "none" {
            "none"
        } else {
            "calendar"
        };
        let what = if r.front == "none" {
            "no app in front".to_owned()
        } else {
            "Calendar in front".to_owned()
        };
        metrics.push(Metric::rate(
            &format!("{tag}_recovered"),
            &format!("recovered, {what}"),
            r.recovered,
            r.meant_a_routine,
            Better::Higher,
        ));
        metrics.push(
            Metric::count(
                &format!("{tag}_nothing"),
                &format!("nothing fired, {what}"),
                r.nothing,
                Better::Neither,
            )
            .with_n(r.lines),
        );
        metrics.push(
            Metric::count(
                &format!("{tag}_wrong"),
                &format!("wrong routine fired, {what}"),
                r.wrong,
                Better::Lower,
            )
            .with_n(r.lines),
        );
    }
    Section {
        id: "misheard".into(),
        title: "Misheard short commands".into(),
        corpus: "crates/reflex-match/data/misheard.jsonl (apps: fn apps() of crates/reflex-match/tests/misheard.rs)".into(),
        setup: "Tier 1 only, bundled maps and the table's installed apps, as the reflex-match \
                test builds its matcher. Each line is a transcript as the speech model heard it."
            .into(),
        informs: vec!["H2".into()],
        metrics,
        notes: vec![
            "Recovered = the meant routine fired and nothing else, over the lines that mean a \
             routine. Lines that mean nothing count only towards \"nothing\" or \"wrong\"."
                .into(),
            "Text in, not audio: the speech model is not run.".into(),
        ],
    }
}

/// Requests of one tier key (`t1`, `t3/text`, `t3/realtime`).
fn tier_key(r: &RequestLine) -> String {
    match r.ctx.backend {
        Some(b) => format!(
            "{}/{}",
            summarize::tier_name(r.record.tier),
            match summarize::BackendKey::from(b) {
                summarize::BackendKey::Text => "text",
                summarize::BackendKey::Realtime => "realtime",
            }
        ),
        None => summarize::tier_name(r.record.tier).to_owned(),
    }
}

fn suite_section(
    log: &crate::LoadedLog,
    tasks: &[Task],
    config: &MeasureConfig,
    errors: &[String],
    target: &str,
) -> Section {
    let requests = summarize::chosen_requests(log, TtdSource::Runner);
    let compound: BTreeMap<&str, bool> = tasks
        .iter()
        .map(|t| (t.name.as_str(), t.compound))
        .collect();
    let mut groups: BTreeMap<String, Vec<&RequestLine>> = BTreeMap::new();
    for r in &requests {
        groups.entry(tier_key(r)).or_default().push(r);
        if r.record.tier == Tier::Reflex {
            let kind = if r
                .ctx
                .task
                .as_deref()
                .and_then(|t| compound.get(t))
                .copied()
                .unwrap_or(false)
            {
                "t1-compound"
            } else {
                "t1-single"
            };
            groups.entry(kind.into()).or_default().push(r);
        }
    }
    let mut metrics = Vec::new();
    for (key, rs) in &groups {
        let basis = if key.starts_with("t3") {
            Basis::Synthetic
        } else {
            Basis::Measured
        };
        let id = key.replace(['/', '-'], "_");
        let ok = rs.iter().filter(|r| r.record.ok).count();
        metrics.push(
            Metric::rate(
                &format!("{id}_success"),
                &format!("{key}: goal reached"),
                ok,
                rs.len(),
                Better::Higher,
            )
            .basis(basis),
        );
        metrics.extend(dist_ms(
            &format!("{id}_ttd"),
            &format!("{key}: time-to-done"),
            Dist::of(rs.iter().filter(|r| r.record.ok).filter_map(|r| r.ttd_us())),
            basis,
        ));
        metrics.extend(dist_ms(
            &format!("{id}_ttfa"),
            &format!("{key}: time to first action"),
            Dist::of(rs.iter().filter_map(|r| r.ttfa_us())),
            basis,
        ));
        let shown: u64 = rs.iter().map(|r| u64::from(r.record.confirmations)).sum();
        metrics.push(
            Metric::new(
                &format!("{id}_confirmations"),
                &format!("{key}: confirmations per request"),
                (!rs.is_empty()).then(|| shown as f64 / rs.len() as f64),
                Unit::PerRequest,
                Better::Lower,
            )
            .with_n(rs.len())
            .basis(basis),
        );
    }
    let c = confirm::confirmations(log);
    metrics.push(Metric::rate(
        "false_confirmation_rate",
        "false confirmations (reversible steps the gate asked about)",
        c.total.false_confirmations,
        c.total.reversible_at_gate,
        Better::Lower,
    ));
    metrics.push(
        Metric::count(
            "missed_irreversible",
            "irreversible steps allowed without confirmation",
            c.total.missed_irreversible,
            Better::Lower,
        )
        .with_n(c.total.irreversible_at_gate),
    );
    metrics.push(Metric::count(
        "suite_errors",
        "runs that could not be prepared",
        errors.len(),
        Better::Lower,
    ));
    Section {
        id: "suite".into(),
        title: "Fixture task suite".into(),
        corpus: config.tasks_name.clone(),
        setup: format!(
            "{} task(s), {} run(s) per task per tier and backend, on `{target}` (the headless \
             fixture model, in memory). Tier 1 runs the task's routine; tier 3 runs it as a \
             scripted plan. Raw log: `suite.jsonl`.",
            config.tasks.len(),
            config.runs
        ),
        informs: vec![
            "H11".into(),
            "H12 (compound tasks, Reflex side only)".into(),
        ],
        metrics,
        notes: vec![
            "Times are the runner's monotonic clocks: request submitted to goal observed \
             true (time-to-done), and to the first input delivered (time to first action). \
             The fixture's app response is its configured delay, not a real app's."
                .into(),
            "Tier 3 rows use a scripted provider with zero network and model time: they \
             measure the client path only and say nothing about a real model."
                .into(),
            "The suite does not resolve the request text: each task names its routine. \
             Resolution is measured in the request resolution sections."
                .into(),
        ],
    }
}

/// Which fault an injection section used.
#[derive(Debug, Clone, Copy)]
enum InjectKind {
    /// Deliveries dropped.
    Drop,
    /// Deliveries applied this many milliseconds late.
    Late(u64),
}

fn inject_section(r: &inject::InjectReport, kind: InjectKind) -> Section {
    let check_ms = InjectConfig::default().check_timeout.as_millis();
    let (id, title, what, log) = match kind {
        InjectKind::Drop => (
            "inject".to_owned(),
            "Failure injection: dropped inputs (H10)".to_owned(),
            "one delivery per run dropped (the app never sees it)".to_owned(),
            "inject.jsonl",
        ),
        InjectKind::Late(ms) => (
            "inject.late".to_owned(),
            format!("Failure injection: inputs applied {ms} ms late"),
            format!(
                "one delivery per run acknowledged at once and applied {ms} ms later (an app busy \
                 longer than the {check_ms} ms check timeout)"
            ),
            "inject-late.jsonl",
        ),
    };
    Section {
        id,
        title,
        corpus: "crates/reflex-bench/tasks/fixture.json (tier 1 tasks)".into(),
        setup: format!(
            "Fault: {what}; one run per checked step of each tier 1 task, {} faulted run(s); \
             check timeout {check_ms} ms. Each faulted run is classed by what the executor \
             reported for the run and by the task's goal read after every late input landed. \
             Raw log: `{log}`.",
            r.faulted_runs
        ),
        informs: vec!["H10".into(), "D51".into()],
        metrics: vec![
            Metric::count(
                "faulted_runs",
                "faulted runs (a delivery dropped or delayed)",
                r.faulted_runs,
                Better::Neither,
            ),
            Metric::count(
                "failed_checks",
                "checks the executor saw fail",
                r.failed_checks,
                Better::Neither,
            ),
            Metric::rate(
                "recovered",
                "recovered: run reported success, goal true after",
                r.recovered_end_ok,
                r.faulted_runs,
                Better::Higher,
            ),
            Metric::count(
                "wrong_end_reported_success",
                "run reported success, goal NOT true after (must be 0)",
                r.wrong_end_reported_success,
                Better::Lower,
            )
            .with_n(r.faulted_runs),
            Metric::count(
                "failed_visibly",
                "run reported failure (failed visibly)",
                r.failed_visibly,
                Better::Neither,
            )
            .with_n(r.faulted_runs),
            Metric::count(
                "resent",
                "steps whose input was sent again",
                r.recovered_by_retry + r.escalated_after_retry,
                Better::Neither,
            ),
            Metric::count(
                "irreversible_retried",
                "irreversible steps retried (must be 0)",
                r.irreversible_retried,
                Better::Lower,
            ),
        ],
        notes: vec![
            "A goal that could not be read after the run counts as not true.".into(),
            "Failing visibly is the intended outcome for a step that is not safe to send twice \
             (D51): the user or tier 3 sees it, nothing is done twice in silence."
                .into(),
        ],
    }
}

/// Whether the machine is idle enough to start a run whose latencies are
/// to be quoted: the current 1-minute load against the busy rule of
/// [`crate::provenance::BUSY_LOAD_PER_THREAD`]. `Err` says why not.
pub fn check_idle() -> Result<(), String> {
    let threads = std::thread::available_parallelism().ok().map(|n| n.get());
    let now = load_average();
    let r = LoadRecord::judge(now, now, threads);
    if r.latency_quotable {
        Ok(())
    } else {
        Err(r.reason)
    }
}

/// Opens a fresh log in `dir`, removing an earlier one of the same name so
/// numbers never mix two runs.
fn fresh_log(dir: &Path, name: &str) -> Result<Arc<JsonlRecorder>, String> {
    let path = dir.join(name);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", shown_path(&path)))?;
    }
    JsonlRecorder::open_keeping(&path)
        .map(Arc::new)
        .map_err(|e| format!("{}: {e}", shown_path(&path)))
}

/// Runs every offline benchmark and writes `results.json`, `results.md`
/// and the raw logs into `config.out`.
pub fn run(config: &MeasureConfig) -> Result<Results, String> {
    let load_start = load_average();
    let started = Instant::now();
    let started_unix_ms = reflex_types::now_unix_ms();
    std::fs::create_dir_all(&config.out)
        .map_err(|e| format!("{}: {e}", shown_path(&config.out)))?;
    let mut sections = Vec::new();
    let mut errors = Vec::new();

    // 1. Matcher corpus.
    let (utt_text, utt_name) = match &config.utterances {
        Some((text, name)) => (Some(text.as_str()), name.clone()),
        None => (
            None,
            "crates/reflex-match/data/utterances.jsonl (with routines.json, entities.json)".into(),
        ),
    };
    for front in [Front::None, Front::Expected] {
        match matching::run_corpus(front, utt_text) {
            Ok(run) => sections.push(corpus_section(&run, &utt_name)),
            Err(e) => errors.push(format!("matcher corpus: {e}")),
        }
    }

    // 2. Misheard corpus.
    match matching::misheard() {
        Ok(table) => {
            let mut runs = Vec::new();
            for front in [Some(MISHEARD_FRONT), None] {
                match matching::run_misheard(&table, front) {
                    Ok(r) => runs.push(r),
                    Err(e) => errors.push(format!("misheard corpus: {e}")),
                }
            }
            if !runs.is_empty() {
                sections.push(misheard_section(&runs));
            }
        }
        Err(e) => errors.push(e),
    }

    // 3. Fixture suite.
    let target = FixtureTarget::new(config.response_delay);
    let out = fresh_log(&config.out, "suite.jsonl")?;
    let suite_config = SuiteConfig {
        runs: config.runs,
        ..SuiteConfig::default()
    };
    let report = suite::run_suite(&target, &config.tasks, &suite_config, &out);
    errors.extend(report.errors.iter().map(|e| format!("suite: {e}")));
    sections.push(suite_section(
        &out.kept(),
        &config.tasks,
        config,
        &report.errors,
        &report.target,
    ));

    // 4. Failure injection: dropped, then late inputs.
    if config.failures > 0 {
        let kinds = [InjectKind::Drop, InjectKind::Late(config.late_ms)];
        for kind in kinds {
            let (log, fault) = match kind {
                InjectKind::Drop => ("inject.jsonl", Fault::Drop),
                InjectKind::Late(ms) => {
                    ("inject-late.jsonl", Fault::Late(Duration::from_millis(ms)))
                }
            };
            let out = fresh_log(&config.out, log)?;
            // One pass: every candidate step at most once.
            let pass = inject::candidate_count(&config.tasks);
            let inject_config = InjectConfig {
                failures: config.failures.min(pass),
                max_runs: pass,
                fault,
                ..InjectConfig::default()
            };
            match inject::run_injection(
                &FixtureTarget::default(),
                &config.tasks,
                &inject_config,
                &out,
            ) {
                Ok(r) => sections.push(inject_section(&r, kind)),
                Err(e) => errors.push(format!("inject {log}: {e}")),
            }
        }
    }

    let cwd = std::env::current_dir().unwrap_or_default();
    let machine = Machine::current(config.machine_label.clone());
    let load = LoadRecord::judge(load_start, load_average(), machine.parallelism);
    let results = Results {
        schema: SCHEMA,
        started_unix_ms,
        wall_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        commit: Commit::find(&cwd),
        machine,
        load,
        settings: Settings {
            command: config.command.clone(),
            runs: config.runs,
            response_delay_ms: u64::try_from(config.response_delay.as_millis()).unwrap_or(u64::MAX),
            failures: config.failures.min(inject::candidate_count(&config.tasks)),
            other: BTreeMap::from([
                ("tasks".into(), config.tasks_name.clone()),
                ("utterances".into(), utt_name),
            ]),
        },
        sections,
        pending: pending::all(),
        errors,
    };
    results.write(&config.out)?;
    Ok(results)
}
