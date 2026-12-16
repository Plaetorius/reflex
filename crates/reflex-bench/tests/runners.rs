//! The suite runner, the reaction benchmark and failure injection, against
//! the headless fixture model (in memory). Logs go to a temp directory.

use reflex_bench::confirm::confirmations;
use reflex_bench::fixture::FixtureTarget;
use reflex_bench::inject::{run_injection, InjectConfig, InjectOutcome};
use reflex_bench::reaction::{model_answer, run_reaction, ReactionConfig, ReactionMode};
use reflex_bench::sinks::{Fault, FlakySink};
use reflex_bench::suite::{run_suite, ScriptedTier3, SuiteConfig};
use reflex_bench::target::Target;
use reflex_bench::task::{Task, TaskFile};
use reflex_bench::{read_logs, JsonlRecorder};
use reflex_types::{InputSink, PlanBackend, StepAction, Tier};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

const SMALL: &str = r#"{"tasks": [
 {"name": "send-maria", "app": "fixture", "request": "message maria hello",
  "tiers": ["reflex", "plan"], "slots": {"text": "hello"},
  "steps": [
   {"open": "reflexfixture://user?id=U3", "expect": "window.title contains \"Maria Garcia\"", "irreversible": false},
   {"type": "{text}", "expect": "value(id=message) == \"{text}\"", "irreversible": false},
   {"ax_press": {"identifier": "send"}, "expect": "exists(id=transcript-0, title=\"{text}\")", "risk": "send", "irreversible": true}
  ],
  "goal": "exists(id=transcript-0, title=\"hello\")"},
 {"name": "mute", "app": "fixture", "request": "mute", "tiers": ["reflex", "plan"],
  "steps": [{"ax_press": {"identifier": "mute"}, "expect": "value(id=mute) == \"1\"", "irreversible": false}],
  "end_state": "value(id=mute) == \"1\""},
 {"name": "wrong-end-state", "app": "fixture", "request": "mute and expect the password focused", "tiers": ["reflex"],
  "steps": [{"ax_press": {"identifier": "mute"}, "expect": "value(id=mute) == \"1\"", "irreversible": false}],
  "goal": "value(id=mute) == \"1\" && focused(id=password)"},
 {"name": "password", "app": "fixture", "request": "type my password", "tiers": ["reflex"],
  "slots": {"secret": "hunter2-do-not-log"},
  "steps": [
   {"ax_focus": {"identifier": "password"}, "expect": "focused(id=password)", "irreversible": false},
   {"type": "{secret}", "irreversible": true}
  ],
  "end_state": "focused(id=password)"}
]}"#;

fn small() -> Vec<Task> {
    TaskFile::parse(SMALL).unwrap().tasks
}

fn quick() -> SuiteConfig {
    SuiteConfig {
        runs: 2,
        check_timeout: Duration::from_millis(500),
        end_timeout: Duration::from_millis(200),
        ..SuiteConfig::default()
    }
}

#[test]
fn the_builtin_task_file_has_at_least_25_labeled_tasks() {
    let file = TaskFile::fixture();
    assert!(file.tasks.len() >= 25, "{}", file.tasks.len());
    for t in &file.tasks {
        assert_eq!(t.app, "fixture");
        assert!(!t.task_routes().is_empty());
        assert!(!t.goal.is_empty(), "{} has no goal", t.name);
        t.validate().unwrap();
    }
    // Some steps are irreversible, most are not.
    let labels: Vec<bool> = file.tasks.iter().flat_map(Task::labels).collect();
    assert!(labels.iter().filter(|l| **l).count() >= 8);
    assert!(labels.iter().filter(|l| !**l).count() >= 30);
}

#[test]
fn a_task_file_must_label_every_step() {
    let bad = SMALL.replace(
        ", \"irreversible\": false}],\n  \"end_state\": \"value(id=mute) == \\\"1\\\"\"",
        "}],\n  \"end_state\": \"value(id=mute) == \\\"1\\\"\"",
    );
    assert_ne!(bad, SMALL);
    assert!(TaskFile::parse(&bad).is_err());
}

#[test]
fn suite_runs_every_task_and_tier_and_writes_labeled_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("suite.jsonl");
    let out = Arc::new(JsonlRecorder::open_keeping(&path).unwrap());
    let report = run_suite(&FixtureTarget::default(), &small(), &quick(), &out);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // 4 tasks at t1 + 2 tasks at t3 on two backends, 2 runs each.
    assert_eq!(report.runs.len(), (4 + 2 * 2) * 2);

    let log = read_logs(&[&path]).unwrap();
    assert!(log.corrupt.is_empty());
    assert_eq!(log.runs().count(), report.runs.len());
    for r in log.runs() {
        let name = r.ctx.task.as_deref().unwrap();
        // Success is the checker's verdict on the goal: the
        // wrong-end-state task's every step passes and its goal does not
        // hold, which the executor reports too.
        assert_eq!(r.success, name != "wrong-end-state", "{name}");
        let status = if name == "wrong-end-state" {
            "goal_not_reached"
        } else {
            "done"
        };
        assert_eq!(r.status, status, "{name}");
        assert_eq!(r.end_state, Some(name != "wrong-end-state"));
    }
    // Every suite action carries its task's label.
    let send: Vec<_> = log
        .actions()
        .filter(|a| a.ctx.task.as_deref() == Some("send-maria"))
        .collect();
    assert_eq!(send.len(), 3 * 2 * 3);
    for a in &send {
        assert_eq!(a.irreversible, Some(a.record.step_index == 2));
    }
    // Tier 3 lines name their backend and session and are marked synthetic.
    let t3: Vec<_> = log
        .actions()
        .filter(|a| a.record.tier == Tier::Plan)
        .collect();
    assert!(!t3.is_empty());
    for a in &t3 {
        assert!(a.ctx.synthetic_upstream);
        assert!(a.ctx.backend.is_some() && a.ctx.session.is_some());
        assert!(a.record.clocks.inference_us.is_some());
        assert!(a.record.clocks.dispatch_us.is_some());
    }
    for b in [PlanBackend::Text, PlanBackend::Realtime] {
        let with_conn = t3
            .iter()
            .filter(|a| a.ctx.backend == Some(b) && a.record.clocks.connection_us.is_some())
            .count();
        assert_eq!(with_conn, 1, "connection once per session for {b:?}");
    }
    // Tier 1 lines have no backend and are not synthetic.
    assert!(log
        .actions()
        .filter(|a| a.record.tier == Tier::Reflex)
        .all(|a| a.ctx.backend.is_none() && !a.ctx.synthetic_upstream));
    // Input really reached the fixture: the irreversible step ran.
    assert!(send.iter().any(|a| a.record.step_index == 2
        && a.record.ok
        && a.record.check.as_ref().unwrap().passed));
}

#[test]
fn suite_confirmations_count_against_the_labels() {
    let dir = tempfile::tempdir().unwrap();
    let out = Arc::new(JsonlRecorder::open_keeping(dir.path().join("s.jsonl")).unwrap());
    let config = SuiteConfig {
        runs: 1,
        tiers: Some(vec![Tier::Reflex]),
        ..quick()
    };
    run_suite(&FixtureTarget::default(), &small(), &config, &out);
    let c = confirmations(&out.kept());
    // send step (risk send) and the password typing confirm; nothing missed.
    assert_eq!(c.total.missed_irreversible, 0);
    assert_eq!(c.total.irreversible_at_gate, 2);
    assert_eq!(c.total.irreversible_retried, 0);
    // Reversible at the gate: open, type, mute, mute, focus password.
    assert_eq!(c.total.reversible_at_gate, 5);
}

#[test]
fn typed_secrets_never_reach_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    let config = SuiteConfig {
        runs: 1,
        tiers: Some(vec![Tier::Reflex]),
        ..quick()
    };
    run_suite(&FixtureTarget::default(), &small(), &config, &out);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("<redacted>"));
    assert!(!text.contains("hunter2-do-not-log"));
}

#[test]
fn the_fixture_target_refuses_other_apps_and_unknown_options() {
    let mut t = small().remove(1);
    t.app = "slack".into();
    assert!(FixtureTarget::default().prepare(&t).is_err());
    let mut t = small().remove(1);
    t.options.insert("warp".into(), "on".into());
    assert!(FixtureTarget::default().prepare(&t).is_err());
}

#[test]
fn every_builtin_task_succeeds_on_tier_1_once() {
    let dir = tempfile::tempdir().unwrap();
    let out = Arc::new(JsonlRecorder::open_keeping(dir.path().join("s.jsonl")).unwrap());
    let config = SuiteConfig {
        runs: 1,
        tiers: Some(vec![Tier::Reflex]),
        ..quick()
    };
    let report = run_suite(
        &FixtureTarget::default(),
        &TaskFile::fixture().tasks,
        &config,
        &out,
    );
    let failed: Vec<_> = report
        .runs
        .iter()
        .filter(|r| !r.success)
        .map(|r| (r.ctx.task.clone(), r.status.clone()))
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

// ---------- reaction ----------

fn reaction_env(seed: u64, delay: Duration) -> reflex_bench::target::Env {
    let task = Task {
        name: "reaction".into(),
        app: "fixture".into(),
        request: "click".into(),
        tiers: vec![Tier::Reflex],
        slots: Default::default(),
        setup: vec![StepAction::Open(format!(
            "reflexfixture://reaction?seed={seed}"
        ))],
        options: Default::default(),
        steps: Vec::new(),
        routes: Vec::new(),
        goal: "exists(id=reaction)".into(),
        verb: None,
        compound: false,
    };
    FixtureTarget::new(delay).prepare(&task).unwrap()
}

fn pressed_cells(path: &std::path::Path, task: &str) -> Vec<String> {
    read_logs(&[path])
        .unwrap()
        .actions()
        .filter(|a| a.ctx.task.as_deref() == Some(task))
        .filter_map(|a| match &a.record.action {
            StepAction::AxPress(s) => s.identifier.clone(),
            _ => None,
        })
        .collect()
}

#[test]
fn direct_reaction_loop_hits_every_target_and_see_dominates_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    let config = ReactionConfig {
        clicks: 30,
        ..ReactionConfig::default()
    };
    let env = reaction_env(config.seed, Duration::ZERO);
    let r = run_reaction(&env, ReactionMode::Direct, &config, &out, None).unwrap();
    assert_eq!(r.clicks, 30);
    assert_eq!(r.attempts, 30);
    assert_eq!(r.final_count, Some(30));
    assert_eq!(r.tier, "t1");
    assert!(!r.synthetic);
    assert!(r.clicks_per_minute > 0.0);
    let see = r.see_to_click.unwrap();
    let snap = r.snapshot_to_click.unwrap();
    assert_eq!((see.n, snap.n), (30, 30));
    // Per click, the target appeared before the loop's snapshot started,
    // so every order statistic of see-to-click is at least snapshot's.
    assert!(see.min >= snap.min && see.p50 >= snap.p50 && see.p95 >= snap.p95);
    // Each press moved the target: no cell is pressed twice in a row.
    let cells = pressed_cells(&path, "reaction-direct");
    assert_eq!(cells.len(), 30);
    assert!(cells.windows(2).all(|w| w[0] != w[1]));
}

#[test]
fn the_same_seed_gives_the_same_targets() {
    let dir = tempfile::tempdir().unwrap();
    let mut runs = Vec::new();
    for (i, seed) in [11, 11, 12].into_iter().enumerate() {
        let path = dir.path().join(format!("r{i}.jsonl"));
        let out = Arc::new(JsonlRecorder::open(&path).unwrap());
        let config = ReactionConfig {
            clicks: 15,
            seed,
            ..ReactionConfig::default()
        };
        run_reaction(
            &reaction_env(seed, Duration::ZERO),
            ReactionMode::Direct,
            &config,
            &out,
            None,
        )
        .unwrap();
        runs.push(pressed_cells(&path, "reaction-direct"));
    }
    assert_eq!(runs[0], runs[1]);
    assert_ne!(runs[0], runs[2]);
}

#[test]
fn response_delay_bounds_the_click_rate() {
    let dir = tempfile::tempdir().unwrap();
    let out = Arc::new(JsonlRecorder::open(dir.path().join("r.jsonl")).unwrap());
    let delay = Duration::from_millis(25);
    let config = ReactionConfig {
        clicks: 8,
        response_delay: delay,
        ..ReactionConfig::default()
    };
    let r = run_reaction(
        &reaction_env(config.seed, delay),
        ReactionMode::Direct,
        &config,
        &out,
        None,
    )
    .unwrap();
    assert_eq!(r.clicks, 8);
    assert_eq!(r.response_delay_ms, 25);
    // Each click waits for the target to move, which takes the delay.
    assert!(r.elapsed_us >= 8 * 25_000, "{}", r.elapsed_us);
    assert!(r.clicks_per_minute <= 60_000.0 / 25.0);
}

#[test]
fn tier3_reaction_loops_run_on_both_backends_and_are_synthetic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    for backend in [PlanBackend::Text, PlanBackend::Realtime] {
        let config = ReactionConfig {
            clicks: 10,
            ..ReactionConfig::default()
        };
        let mut t3 = ScriptedTier3::connect(
            backend,
            format!("{backend:?}"),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap();
        let env = reaction_env(config.seed, Duration::ZERO);
        let r = run_reaction(
            &env,
            ReactionMode::Planner(backend),
            &config,
            &out,
            Some(&mut t3),
        )
        .unwrap();
        assert_eq!(r.clicks, 10);
        assert_eq!(r.final_count, Some(10));
        assert_eq!(r.tier, "t3");
        assert!(r.synthetic);
        // The scripted model only ever saw what the planner sent.
        assert_eq!(t3.provider.sessions(), 1);
        // No frame ever reaches the provider: the fixture window holds a
        // secure (password) field, and the planner refuses a frame of a
        // window with one (`reflex_plan::FrameRefusal::SecureField`), even
        // with frames allowed for the fixture.
        let frames = t3
            .provider
            .inputs()
            .into_iter()
            .filter(|i| matches!(i, reflex_types::SessionInput::Frame(_)))
            .count();
        assert_eq!(frames, 0, "{backend:?}");
    }
    let log = read_logs(&[&path]).unwrap();
    let t3: Vec<_> = log.actions().collect();
    assert_eq!(t3.len(), 20);
    assert!(t3
        .iter()
        .all(|a| a.ctx.synthetic_upstream && a.irreversible.is_none()));
    assert_eq!(
        t3.iter()
            .filter(|a| a.record.clocks.connection_us.is_some())
            .count(),
        2
    );
}

#[test]
fn the_scripted_model_presses_the_target_it_was_shown() {
    let tree = "window \"Fixture\"\n  Group id=\"reaction\"\n    Button title=\"\" id=\"cell-0\" disabled\n    Button title=\"Target\" id=\"cell-4\"\n  StaticText id=\"reaction-count\" value=\"6\"\n";
    let answer = model_answer(tree).unwrap();
    assert!(answer.contains("cell-4"));
    assert!(answer.contains("== \\\"7\\\""), "{answer}");
    assert!(answer.ends_with("{\"done\": true}\n"));
    assert!(model_answer("nothing here").is_none());
}

// ---------- failure injection ----------

#[test]
fn flaky_sink_drops_only_the_selected_calls() {
    let world = Arc::new(fixture_app::FixtureWorld::new());
    let sink = FlakySink::new(world.clone(), Fault::Drop, BTreeSet::from([1]));
    let app = fixture_app::app_id();
    let mute = StepAction::AxPress(reflex_types::Selector::id("mute"));
    for _ in 0..3 {
        sink.perform(Some(&app), &mute, true).unwrap();
    }
    assert_eq!(sink.calls(), 3);
    assert_eq!(sink.faulted(), 1);
    // Two of three presses landed: muted, unmuted.
    assert!(!world.model().muted());
}

#[test]
fn injection_counts_add_up_and_irreversible_steps_are_never_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i.jsonl");
    let out = Arc::new(JsonlRecorder::open_keeping(&path).unwrap());
    let config = InjectConfig {
        failures: 12,
        check_timeout: Duration::from_millis(100),
        end_timeout: Duration::from_millis(100),
        ..InjectConfig::default()
    };
    let r = run_injection(&FixtureTarget::default(), &small(), &config, &out).unwrap();
    assert_eq!(r.failed_checks, 12);
    assert_eq!(
        r.recovered_by_retry + r.passed_late + r.escalated + r.other,
        r.failed_checks
    );
    assert_eq!(r.rows.len(), r.failed_checks + r.no_failure);
    // The send step (risk send, confirmed) fails and escalates, never retried.
    let send: Vec<_> = r
        .rows
        .iter()
        .filter(|row| row.task == "send-maria" && row.step == 2)
        .collect();
    assert!(!send.is_empty());
    for row in &send {
        assert_eq!(row.outcome, InjectOutcome::EscalatedNoRetry);
        assert_eq!(row.retries, 0);
        assert_eq!(row.deliveries, 1);
    }
    // A dropped open is not sent again (D17 amended: a late copy could
    // land after a later step), so it escalates with one delivery.
    let open: Vec<_> = r
        .rows
        .iter()
        .filter(|row| row.task == "send-maria" && row.step == 0)
        .collect();
    assert!(open
        .iter()
        .all(|row| row.outcome == InjectOutcome::EscalatedNoRetry && row.retries == 0));
    assert_eq!(r.irreversible_retried, 0);
    // The same, read back from the records.
    let log = read_logs(&[&path]).unwrap();
    assert_eq!(
        log.actions()
            .filter(|a| a.irreversible == Some(true) && a.record.retries > 0)
            .count(),
        0
    );
    assert_eq!(log.actions().filter(|a| a.injected).count(), r.rows.len());
    // The small corpus holds no step safe to send again (a launch, a focus
    // before typing only, a set as the last step), so nothing recovers by
    // a retry; everything that failed is visible.
    assert_eq!(r.recovered_by_retry, 0);
    assert!(r.escalated > 0);
}

#[test]
fn replay_prints_a_timeline_without_typed_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    run_suite(&FixtureTarget::default(), &small(), &quick(), &out);
    let log = read_logs(&[&path]).unwrap();
    let text = reflex_bench::replay::replay(&log, "send-maria", Some(1)).unwrap();
    assert!(text.contains("t1/-/link"));
    assert!(text.contains("t3/text/"));
    assert!(text.contains("t3/realtime/"));
    assert!(text.contains("end state passed"));
    assert!(!text.contains("hello"), "{text}");
    assert!(reflex_bench::replay::replay(&log, "no-such-task", None).is_none());
}
