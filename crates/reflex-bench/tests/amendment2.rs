//! Amendment 2: request records and time-to-done tables, goals and compound
//! tasks, route learning, the cost model and the H13 harness. Everything
//! runs on the headless fixture model; logs go to a temp directory.

use reflex_bench::cost::{CostModel, CostSink};
use reflex_bench::fixture::FixtureTarget;
use reflex_bench::h13::{
    self, DecisionKind, DecisionSource, H13Config, H13File, Policy, PolicySource, Timing,
};
use reflex_bench::learn;
use reflex_bench::log::{ActionLine, BenchLine, LineContext, RequestLine, RequestSource};
use reflex_bench::request::RouteLearner;
use reflex_bench::suite::{run_suite, SuiteConfig};
use reflex_bench::summarize::{self, chosen_requests, time_to_done, TtdSource};
use reflex_bench::target::Target;
use reflex_bench::task::TaskFile;
use reflex_bench::{read_logs, JsonlRecorder, LoadedLog, TaggedRecorder};
use reflex_types::{
    ActionRecord, Clocks, ExecMode, InputSink, Recorder, RequestRecord, RouteStats, Rung,
    StepAction, Tier,
};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn ctx(task: &str) -> LineContext {
    LineContext {
        bench: "test".into(),
        task: Some(task.into()),
        app: Some("fixture".into()),
        run: Some(0),
        backend: None,
        session: None,
        synthetic_upstream: false,
        target: Some("fixture-headless response_delay_ms=0".into()),
    }
}

fn action(step: usize) -> ActionRecord {
    ActionRecord {
        request_id: "r".into(),
        kind: reflex_types::ActionKind::Run,
        ts_unix_ms: 1,
        request: "req".into(),
        tier: Tier::Reflex,
        routine: None,
        step_index: step,
        action: StepAction::Press("cmd+k".into()),
        rung: Rung::Keyboard,
        mode: ExecMode::Background,
        clocks: Clocks::default(),
        check: None,
        gate: None,
        confirmation: None,
        retries: 0,
        usage: Default::default(),
        local_model_calls: 0,
        ok: true,
        error: None,
        skipped: false,
    }
}

fn request(id: &str, route: &str, ttd_ms: Option<u64>, skipped: u32) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: "req".into(),
        tier: Tier::Reflex,
        routine: Some("fixture.r".into()),
        app: Some("fixture".into()),
        route: Some(route.into()),
        request_end_unix_ms: 1_000,
        first_action_unix_ms: Some(1_001),
        done_unix_ms: ttd_ms.map(|t| 1_000 + t),
        steps_run: 2,
        steps_skipped: skipped,
        confirmations: 0,
        ok: ttd_ms.is_some(),
        source: None,
        dry_run: false,
        outcome: None,
    }
}

fn req_line(
    task: &str,
    source: RequestSource,
    ttd_us: Option<u64>,
    rec: RequestRecord,
) -> BenchLine {
    BenchLine::Request(RequestLine {
        ctx: ctx(task),
        source,
        time_to_done_us: ttd_us,
        time_to_first_action_us: None,
        record: rec,
    })
}

// ---------- request records in the log ----------

#[test]
fn the_recorder_stores_request_records_and_reads_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let rec = JsonlRecorder::open(&path).unwrap();
    let r = request("q1", "link#0", Some(12), 1);
    rec.record_request(&r);
    rec.record(&action(0));
    let log = read_logs(&[&path]).unwrap();
    assert!(log.corrupt.is_empty());
    let reqs: Vec<_> = log.requests().collect();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].source, RequestSource::Executor);
    assert_eq!(reqs[0].record, r);
    assert_eq!(reqs[0].ttd_us(), Some(12_000));
    assert_eq!(log.actions().count(), 1);
}

#[test]
fn an_old_log_without_request_lines_or_skipped_fields_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.jsonl");
    // An action line as written before amendment 2: no `skipped` field.
    let mut v = serde_json::to_value(BenchLine::Action(Box::new(ActionLine {
        ctx: ctx("old"),
        irreversible: Some(false),
        injected: false,
        record: action(0),
    })))
    .unwrap();
    v["record"].as_object_mut().unwrap().remove("skipped");
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "{v}").unwrap();
    drop(f);
    let log = read_logs(&[&path]).unwrap();
    assert!(log.corrupt.is_empty());
    assert_eq!(log.actions().count(), 1);
    assert!(!log.actions().next().unwrap().record.skipped);
    let text = summarize::render(&summarize::summarize(&log));
    assert!(text.contains("no request lines"), "{text}");
}

#[test]
fn a_holding_recorder_labels_by_the_route_that_ran() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.jsonl");
    let out = Arc::new(JsonlRecorder::open_keeping(&path).unwrap());
    let rec = TaggedRecorder::holding(Arc::clone(&out), ctx("t"));
    rec.record(&action(0));
    rec.record_request(&request("q", "ui#0", Some(3), 0));
    assert_eq!(out.kept().lines.len(), 0, "held until the route is known");
    rec.release(&[true], Some("ui#1"));
    let log = out.kept();
    assert_eq!(log.actions().next().unwrap().irreversible, Some(true));
    assert_eq!(
        log.requests().next().unwrap().record.route.as_deref(),
        Some("ui#1")
    );
    // Releasing twice writes nothing more.
    rec.release(&[false], None);
    assert_eq!(out.kept().lines.len(), 2);
}

// ---------- time-to-done tables ----------

#[test]
fn the_executor_record_wins_and_tables_sort_by_median_time_to_done() {
    let log = LoadedLog {
        lines: vec![
            // Request a: both sources; the executor's is used.
            req_line(
                "a",
                RequestSource::Runner,
                Some(9_999),
                request("a1", "link#0", Some(9), 0),
            ),
            req_line(
                "a",
                RequestSource::Executor,
                None,
                request("a1", "link#0", Some(4), 1),
            ),
            // Request b: runner only, faster.
            req_line(
                "b",
                RequestSource::Runner,
                Some(1_500),
                request("b1", "ui#0", Some(1), 0),
            ),
            // Request c: failed, no time.
            req_line(
                "c",
                RequestSource::Executor,
                None,
                request("c1", "api#0", None, 0),
            ),
        ],
        corrupt: Vec::new(),
    };
    let chosen = chosen_requests(&log, TtdSource::Auto);
    assert_eq!(chosen.len(), 3);
    assert_eq!(chosen[0].source, RequestSource::Executor);
    assert_eq!(chosen_requests(&log, TtdSource::Runner).len(), 2);
    assert_eq!(chosen_requests(&log, TtdSource::Executor).len(), 2);
    let runner = time_to_done(&log, TtdSource::Runner);
    assert_eq!(runner.by_route[1].name, "link#0");
    assert_eq!(runner.by_route[1].time_to_done.as_ref().unwrap().p50, 9_999);
    let t = time_to_done(&log, TtdSource::Auto);
    let names: Vec<&str> = t.by_route.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        ["ui#0", "link#0", "api#0"],
        "fastest first, no time last"
    );
    assert_eq!(t.by_route[1].time_to_done.as_ref().unwrap().p50, 4_000);
    assert_eq!(t.by_route[1].steps_skipped, 1);
    assert_eq!(t.by_route[1].sources, "executor");
    assert_eq!(t.by_route[2].ok, 0);
    assert_eq!(t.by_tier.len(), 1);
    assert_eq!(t.by_tier[0].requests, 3);
    assert_eq!(t.by_tier[0].sources, "executor+runner");
    let text = summarize::render(&summarize::summarize(&log));
    let ttd_at = text.find("Time-to-done per task").unwrap();
    let clocks_at = text.find("Breakdown: clocks per path").unwrap();
    assert!(ttd_at < clocks_at, "time-to-done leads");
}

// ---------- goals and compound tasks ----------

#[test]
fn the_builtin_file_has_goals_and_fifteen_compound_tasks() {
    let file = TaskFile::fixture();
    assert!(file.tasks.iter().all(|t| !t.goal.is_empty()));
    let compound: Vec<_> = file.tasks.iter().filter(|t| t.compound).collect();
    assert!(compound.len() >= 15, "{}", compound.len());
    for t in &compound {
        let n = t.task_routes()[0].len();
        assert!(
            (2..=4).contains(&n) || t.task_routes().len() > 1,
            "{}: {n} steps",
            t.name
        );
    }
    assert!(compound.iter().any(|t| t.task_routes().len() > 1));
    assert!(compound.iter().any(|t| !t.setup.is_empty()));
}

#[test]
fn compound_tasks_reach_their_goals_and_skip_what_already_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.jsonl");
    let out = Arc::new(JsonlRecorder::open_keeping(&path).unwrap());
    let tasks: Vec<_> = TaskFile::fixture()
        .tasks
        .into_iter()
        .filter(|t| t.compound)
        .collect();
    let config = SuiteConfig {
        runs: 1,
        tiers: Some(vec![Tier::Reflex]),
        check_timeout: Duration::from_millis(500),
        end_timeout: Duration::from_millis(200),
        ..SuiteConfig::default()
    };
    let report = run_suite(&FixtureTarget::default(), &tasks, &config, &out);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let failed: Vec<_> = report
        .runs
        .iter()
        .filter(|r| !r.success || r.status != "done")
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
    let log = out.kept();
    // Each tier 1 request has the executor's record and the runner's.
    for source in [RequestSource::Executor, RequestSource::Runner] {
        assert_eq!(
            log.requests().filter(|r| r.source == source).count(),
            tasks.len()
        );
    }
    let exec = |name: &str| {
        log.requests()
            .find(|r| r.source == RequestSource::Executor && r.ctx.task.as_deref() == Some(name))
            .unwrap()
            .record
            .clone()
    };
    // The partial goal (muted) already holds: the mute step is skipped.
    let r = exec("c-open-maria-and-mute-already-muted");
    assert!(r.ok);
    assert_eq!((r.steps_run, r.steps_skipped), (1, 1));
    // The deep link route goes first: the launch step never runs.
    let r = exec("c-launch-and-open-maria-link-skips-launch");
    assert_eq!(r.route.as_deref(), Some("link#0"));
    assert_eq!(r.steps_run, 1);
    // With the API switched off the send falls back to the deep link route.
    let r = exec("c-send-wei-api-off-falls-back");
    assert!(r.ok);
    assert_eq!(r.route.as_deref(), Some("link#0"));
}

// ---------- route learning ----------

#[test]
fn after_three_successes_each_the_faster_route_goes_first() {
    let dir = tempfile::tempdir().unwrap();
    let out = Arc::new(JsonlRecorder::open_keeping(dir.path().join("l.jsonl")).unwrap());
    let report = learn::run_learning(8, &learn::default_cost(), &out).unwrap();
    assert_eq!(
        report.initial_order,
        ["link#0", "ui#0"],
        "ladder order first"
    );
    assert_eq!(report.final_order, ["ui#0", "link#0"]);
    assert_eq!(report.faster.as_deref(), Some("ui#0"));
    assert!(report.faster_first);
    for row in &report.rows {
        assert!(row.ok, "round {}", row.round);
    }
    // Rounds 6 and 7 were not exploration: the executor chose ui#0.
    assert!(report.rows[6..]
        .iter()
        .all(|r| !r.explored && r.ran == "ui#0"));
    let stats = &report.rows.last().unwrap().stats;
    assert!(stats["link#0"].ok >= RouteStats::PROVEN_AFTER);
    assert!(stats["ui#0"].proven_ms().unwrap() < stats["link#0"].proven_ms().unwrap());
    assert!(learn::render(&report).contains("faster route tried first after 3 successes each: yes"));
}

#[test]
fn a_failure_costs_a_route_its_proven_time() {
    let mut routine = learn::learn_task().routine();
    let learner = RouteLearner::new(&routine).unwrap();
    for ms in [10, 20, 30] {
        learner
            .record(&mut routine, "ui#0", true, Some(ms))
            .unwrap();
    }
    assert_eq!(routine.stats.routes["ui#0"].proven_ms(), Some(20));
    assert_eq!(routine.routes_by_time_to_done()[0], 1);
    learner.record(&mut routine, "ui#0", false, None).unwrap();
    assert_eq!(routine.stats.routes["ui#0"].proven_ms(), None);
    assert_eq!(routine.routes_by_time_to_done(), vec![0, 1]);
}

// ---------- cost model ----------

#[test]
fn the_cost_sink_charges_a_cold_launch_once_and_prepare_hides_it() {
    let task = learn::learn_task();
    let model = CostModel {
        cold_launch: Duration::from_millis(80),
        connection: Duration::ZERO,
        per_rung: Default::default(),
    };
    let press = StepAction::Press("cmd+k".into());
    let app = fixture_app::app_id();

    let env = FixtureTarget::default().prepare(&task).unwrap();
    let cold = CostSink::new(Arc::clone(&env.sink), model.clone(), false, false);
    let t = Instant::now();
    cold.perform(Some(&app), &press, true).unwrap();
    assert!(t.elapsed() >= Duration::from_millis(80));
    let t = Instant::now();
    cold.perform(Some(&app), &press, true).unwrap();
    assert!(t.elapsed() < Duration::from_millis(60), "launched once");

    let env = FixtureTarget::default().prepare(&task).unwrap();
    let prepared = CostSink::new(Arc::clone(&env.sink), model, false, false);
    prepared.prepare();
    std::thread::sleep(Duration::from_millis(90));
    let t = Instant::now();
    prepared.perform(Some(&app), &press, true).unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(60),
        "the launch ran during the wait"
    );
}

// ---------- H13 ----------

#[test]
fn the_h13_file_has_thirty_two_clause_requests_with_timings() {
    let f = H13File::builtin();
    assert_eq!(f.requests.len(), 30);
    for r in &f.requests {
        assert_eq!(r.clauses.len(), 2, "{}", r.name);
        assert!(r.first_clause_words < r.words.len());
        assert!(!r.goal.is_empty());
    }
    assert!(f.requests.iter().any(|r| !r.app_running));
    assert!(f.requests.iter().any(|r| r.needs_connection));
    assert!(f.requests.iter().any(|r| r.clauses[1].irreversible()));
    assert!(f
        .requests
        .iter()
        .any(|r| r.resolved.len() < r.clauses.iter().map(|c| c.steps.len()).sum()));
}

#[test]
fn the_three_policies_decide_at_the_right_moments() {
    let f = H13File::builtin();
    let r = &f.requests[0];
    let timing = Timing::default();
    let first = timing.first_clause(r);
    let eou = timing.end_of_utterance(r);
    assert!(first < eou);
    let kinds = |p: Policy| {
        let mut d = PolicySource(p).decisions(r, &timing);
        d.sort_by_key(|d| d.at);
        d.into_iter().map(|d| (d.at, d.kind)).collect::<Vec<_>>()
    };
    assert_eq!(kinds(Policy::WaitThenStart), [(eou, DecisionKind::Commit)]);
    assert_eq!(
        kinds(Policy::PrepareThenCommit),
        [(first, DecisionKind::Prepare), (eou, DecisionKind::Commit)]
    );
    assert_eq!(
        kinds(Policy::ActOnFirstMatch),
        [(first, DecisionKind::Act(0)), (eou, DecisionKind::Act(1))]
    );
}

#[test]
fn the_h13_harness_runs_every_policy_and_prints_its_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let out = Arc::new(JsonlRecorder::open_keeping(dir.path().join("h.jsonl")).unwrap());
    let f = H13File::builtin();
    // A cold request, one needing the connection and a warm one.
    let pick = [
        "open-maria-u3-and-mute-cold",
        "find-and-open-u1",
        "mute-and-open-u3",
    ];
    let requests: Vec<_> = f
        .requests
        .iter()
        .filter(|r| pick.contains(&r.name.as_str()))
        .cloned()
        .collect();
    assert_eq!(requests.len(), 3);
    let config = H13Config {
        timing: Timing {
            scale: 0.05,
            ..Timing::default()
        },
        ..H13Config::default()
    };
    let report = h13::run_h13(&requests, &config, &out).unwrap();
    assert_eq!(report.rows.len(), 9);
    assert!(report.rows.iter().all(|r| r.ok), "{:?}", report.rows);
    assert_eq!(report.policies.len(), 3);
    // Only act-on-first-match acts before the end of the utterance.
    for row in &report.rows {
        assert_eq!(
            row.acted_before_end,
            row.policy == "act-on-first-match",
            "{row:?}"
        );
    }
    let text = h13::render(&report);
    assert!(text.contains("cold_launch=800ms"), "{text}");
    assert!(text.contains("not a real app"));
    assert!(text.contains("Kill criterion"));
    // One request line per request and policy, from the runner.
    let log = out.kept();
    assert_eq!(log.requests().count(), 9);
    assert!(log.requests().all(|r| r.source == RequestSource::Runner));
}
