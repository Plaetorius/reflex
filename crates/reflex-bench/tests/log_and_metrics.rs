//! The log, the percentile math, the summarize grouping and the
//! confirmation metrics, on hand-built data with known answers.

use reflex_bench::confirm::confirmations;
use reflex_bench::log::{ActionLine, BenchLine, LineContext, RunLine};
use reflex_bench::stats::{nearest_rank, Dist, MIN_SAMPLES_P50, MIN_SAMPLES_P95};
use reflex_bench::summarize::{action_total_us, summarize, BackendKey};
use reflex_bench::{read_logs, JsonlRecorder, LoadedLog, TaggedRecorder};
use reflex_types::{
    ActionRecord, Clocks, ConfirmationRecord, ExecMode, GateDecision, PlanBackend, Recorder, Rung,
    StepAction, Tier, Verdict,
};
use std::io::Write;
use std::sync::Arc;

fn record(tier: Tier, rung: Rung, step: usize, clocks: Clocks) -> ActionRecord {
    ActionRecord {
        request_id: "r".into(),
        kind: reflex_types::ActionKind::Run,
        ts_unix_ms: 1,
        request: "req".into(),
        tier,
        routine: None,
        step_index: step,
        action: StepAction::Press("cmd+k".into()),
        rung,
        mode: ExecMode::Background,
        clocks,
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

fn line(ctx: LineContext, irreversible: Option<bool>, record: ActionRecord) -> BenchLine {
    BenchLine::Action(Box::new(ActionLine {
        ctx,
        irreversible,
        injected: false,
        record,
    }))
}

fn ctx(task: &str, backend: Option<PlanBackend>, session: Option<&str>) -> LineContext {
    LineContext {
        bench: "test".into(),
        task: Some(task.into()),
        app: Some("fixture".into()),
        run: Some(0),
        backend,
        session: session.map(Into::into),
        synthetic_upstream: backend.is_some(),
        target: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn clocks(
    obs: Option<u64>,
    tr: Option<u64>,
    inf: Option<u64>,
    disp: Option<u64>,
    app: Option<u64>,
    fb: Option<u64>,
    conn: Option<u64>,
) -> Clocks {
    Clocks {
        connection_us: conn,
        observation_us: obs,
        transport_us: tr,
        inference_us: inf,
        dispatch_us: disp,
        app_response_us: app,
        feedback_us: fb,
    }
}

// ---------- recorder ----------

#[test]
fn recorder_round_trips_records_and_creates_the_parent_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a/b/log.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    let r1 = record(Tier::Reflex, Rung::Ax, 0, Clocks::default());
    let mut r2 = record(Tier::Plan, Rung::Keyboard, 1, Clocks::default());
    r2.clocks.inference_us = Some(42);
    out.record(&r1);
    TaggedRecorder::new(out.clone(), ctx("t", Some(PlanBackend::Text), Some("s")))
        .with_labels(vec![false, true])
        .record(&r2);
    assert_eq!(out.written(), 2);
    assert_eq!(out.errors(), 0);

    let log = read_logs(&[&path]).unwrap();
    assert!(log.corrupt.is_empty());
    let actions: Vec<&ActionLine> = log.actions().collect();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].record, r1);
    assert_eq!(actions[0].irreversible, None);
    assert_eq!(actions[1].record, r2);
    // The label is looked up by the record's step index.
    assert_eq!(actions[1].irreversible, Some(true));
    assert_eq!(actions[1].ctx.backend, Some(PlanBackend::Text));
}

#[test]
fn recorder_appends_and_never_truncates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.jsonl");
    for _ in 0..3 {
        let out = JsonlRecorder::open(&path).unwrap();
        out.record(&record(Tier::Reflex, Rung::Ax, 0, Clocks::default()));
    }
    assert_eq!(read_logs(&[&path]).unwrap().lines.len(), 3);
}

#[test]
fn one_handle_shared_by_many_threads_writes_whole_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.jsonl");
    let out = Arc::new(JsonlRecorder::open(&path).unwrap());
    let threads = 8;
    let per = 250;
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let out = Arc::clone(&out);
            std::thread::spawn(move || {
                let rec = TaggedRecorder::new(out, ctx(&format!("task-{t}"), None, None));
                for i in 0..per {
                    let mut r = record(Tier::Reflex, Rung::Ax, i, Clocks::default());
                    // A long field makes interleaved writes likely to show.
                    r.request = format!("{t}-{i}-{}", "x".repeat(2000));
                    rec.record(&r);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(out.written(), (threads * per) as u64);
    let log = read_logs(&[&path]).unwrap();
    assert!(log.corrupt.is_empty(), "{:?}", log.corrupt);
    assert_eq!(log.lines.len(), threads * per);
    for t in 0..threads {
        let name = format!("task-{t}");
        let mut steps: Vec<usize> = log
            .actions()
            .filter(|a| a.ctx.task.as_deref() == Some(name.as_str()))
            .map(|a| a.record.step_index)
            .collect();
        steps.sort_unstable();
        assert_eq!(steps, (0..per).collect::<Vec<_>>());
    }
}

#[test]
fn corrupt_lines_are_skipped_counted_and_never_printed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.jsonl");
    let good = serde_json::to_string(&line(
        ctx("t", None, None),
        Some(false),
        record(Tier::Reflex, Rung::Ax, 0, Clocks::default()),
    ))
    .unwrap();
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "{good}").unwrap();
    writeln!(f, "SECRET-GARBAGE not json").unwrap();
    writeln!(f).unwrap();
    writeln!(f, "{}", &good[..good.len() / 2]).unwrap();
    writeln!(f, "{{\"kind\": \"action\", \"SECRET-SHAPE\": 1}}").unwrap();
    f.write_all(&[0xff, 0xfe, b'S', b'E', b'C', b'\n']).unwrap();
    writeln!(f, "{good}").unwrap();
    drop(f);

    let log = read_logs(&[&path]).unwrap();
    assert_eq!(log.lines.len(), 2);
    let at: Vec<usize> = log.corrupt.iter().map(|c| c.line).collect();
    assert_eq!(at, vec![2, 4, 5, 6]);
    let note = log.corrupt_note().unwrap();
    assert!(note.contains("4 corrupt"));
    assert!(!note.contains("SEC"));
}

// ---------- percentiles ----------

#[test]
fn nearest_rank_on_known_inputs() {
    // The worked example of the nearest-rank method.
    let v = [15, 20, 35, 40, 50];
    assert_eq!(nearest_rank(&v, 5.0), Some(15));
    assert_eq!(nearest_rank(&v, 30.0), Some(20));
    assert_eq!(nearest_rank(&v, 40.0), Some(20));
    assert_eq!(nearest_rank(&v, 50.0), Some(35));
    assert_eq!(nearest_rank(&v, 100.0), Some(50));

    let hundred: Vec<u64> = (1..=100).collect();
    assert_eq!(nearest_rank(&hundred, 50.0), Some(50));
    assert_eq!(nearest_rank(&hundred, 95.0), Some(95));
    let ten: Vec<u64> = (1..=10).collect();
    assert_eq!(nearest_rank(&ten, 50.0), Some(5));
    assert_eq!(nearest_rank(&ten, 95.0), Some(10));
    assert_eq!(nearest_rank(&[7], 95.0), Some(7));
    assert_eq!(nearest_rank(&[], 50.0), None);
    // Out-of-range p is clamped, never panics.
    assert_eq!(nearest_rank(&ten, 0.0), Some(1));
    assert_eq!(nearest_rank(&ten, 250.0), Some(10));
}

#[test]
fn dist_sorts_and_marks_low_sample_counts() {
    let d = Dist::of([9, 1, 5, 3, 7]).unwrap();
    assert_eq!((d.n, d.min, d.max, d.p50, d.p95), (5, 1, 9, 5, 9));
    assert!(!d.p50_low_n);
    assert!(d.p95_low_n);
    let few = Dist::of(vec![1; MIN_SAMPLES_P50 - 1]).unwrap();
    assert!(few.p50_low_n && few.p95_low_n);
    let enough = Dist::of(vec![1; MIN_SAMPLES_P95]).unwrap();
    assert!(!enough.p50_low_n && !enough.p95_low_n);
    assert!(Dist::of(Vec::<u64>::new()).is_none());
}

// ---------- summarize ----------

fn sample_log() -> LoadedLog {
    let t1 = |task: &str, rung, c| {
        line(
            ctx(task, None, None),
            Some(false),
            record(Tier::Reflex, rung, 0, c),
        )
    };
    let t3 = |task: &str, b, s: &str, rung, step, c| {
        line(
            ctx(task, Some(b), Some(s)),
            Some(false),
            record(Tier::Plan, rung, step, c),
        )
    };
    let mut lines = vec![
        // Tier 1, ax: dispatch 10, 20, 30; app response 100; feedback 1.
        t1(
            "a",
            Rung::Ax,
            clocks(None, None, None, Some(10), Some(100), Some(1), None),
        ),
        t1(
            "a",
            Rung::Ax,
            clocks(None, None, None, Some(20), Some(100), Some(1), None),
        ),
        t1(
            "a",
            Rung::Ax,
            clocks(None, None, None, Some(30), Some(100), Some(1), None),
        ),
        // Tier 1, keyboard: one action.
        t1(
            "b",
            Rung::Keyboard,
            clocks(None, None, None, Some(5), None, None, None),
        ),
        // Tier 3 text, session s1: the first action carries connection 1000.
        t3(
            "c",
            PlanBackend::Text,
            "s1",
            Rung::Ax,
            0,
            clocks(
                Some(3),
                Some(50),
                Some(200),
                Some(7),
                Some(0),
                Some(2),
                Some(1000),
            ),
        ),
        t3(
            "c",
            PlanBackend::Text,
            "s1",
            Rung::Ax,
            1,
            clocks(
                Some(5),
                Some(50),
                Some(400),
                Some(9),
                Some(0),
                Some(2),
                None,
            ),
        ),
        // Session s2 of the same backend: connection 3000.
        t3(
            "c",
            PlanBackend::Text,
            "s2",
            Rung::Keyboard,
            0,
            clocks(
                Some(1),
                Some(60),
                Some(100),
                Some(4),
                None,
                None,
                Some(3000),
            ),
        ),
        // Realtime, session s3.
        t3(
            "d",
            PlanBackend::Realtime,
            "s3",
            Rung::Ax,
            0,
            clocks(
                Some(2),
                Some(10),
                Some(20),
                Some(3),
                Some(0),
                Some(1),
                Some(500),
            ),
        ),
    ];
    for (task, tier, backend, rung, success) in [
        ("a", Tier::Reflex, None, Some(Rung::Ax), true),
        ("a", Tier::Reflex, None, Some(Rung::Ax), false),
        (
            "c",
            Tier::Plan,
            Some(PlanBackend::Text),
            Some(Rung::Keyboard),
            true,
        ),
    ] {
        lines.push(BenchLine::Run(RunLine {
            ctx: ctx(task, backend, None),
            tier,
            rung,
            status: "done".into(),
            end_state: Some(success),
            success,
            steps: 1,
            skipped_confirmations: 0,
            elapsed_us: 1,
        }));
    }
    LoadedLog {
        lines,
        corrupt: Vec::new(),
    }
}

#[test]
fn summarize_groups_by_tier_backend_and_rung() {
    let s = summarize(&sample_log());
    let paths: Vec<&str> = s.paths.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "t1/-/ax",
            "t1/-/keyboard",
            "t3/text/ax",
            "t3/text/keyboard",
            "t3/realtime/ax"
        ]
    );
    let t1ax = &s.paths[0];
    assert_eq!(t1ax.actions, 3);
    let d = t1ax.clocks["dispatch"].unwrap();
    assert_eq!((d.n, d.p50, d.p95, d.min, d.max), (3, 20, 30, 10, 30));
    let total = t1ax.clocks["total"].unwrap();
    assert_eq!((total.min, total.max), (111, 131));
    assert!(t1ax.clocks["inference"].is_none());
    // Connection is never part of an action's total.
    let t3ax = &s.paths[2];
    let total = t3ax.clocks["total"].unwrap();
    assert_eq!(total.min, 3 + 50 + 200 + 7 + 2);
}

#[test]
fn tier3_splits_client_network_model_and_counts_connection_per_session() {
    let s = summarize(&sample_log());
    assert_eq!(s.tier3.len(), 2);
    let text = &s.tier3[0];
    assert_eq!(text.backend, BackendKey::Text);
    assert_eq!(text.actions, 3);
    assert_eq!(text.sessions, 2);
    // Client = observation + dispatch + feedback: 12, 16, 5.
    let client = text.client.unwrap();
    assert_eq!((client.min, client.p50, client.max), (5, 12, 16));
    let network = text.network.unwrap();
    assert_eq!((network.n, network.min, network.max), (3, 50, 60));
    let model = text.model.unwrap();
    assert_eq!((model.min, model.p50, model.max), (100, 200, 400));
    let conn = text.connection.unwrap();
    assert_eq!((conn.n, conn.min, conn.max), (2, 1000, 3000));
    assert!(text.synthetic);
    let rt = &s.tier3[1];
    assert_eq!(rt.backend, BackendKey::Realtime);
    assert_eq!(rt.connection.unwrap().n, 1);
}

#[test]
fn success_rates_come_from_run_lines() {
    let s = summarize(&sample_log());
    let a = s
        .success_by_task
        .iter()
        .find(|r| r.name.starts_with("a "))
        .unwrap();
    assert_eq!((a.runs, a.ok), (2, 1));
    assert!((a.rate() - 0.5).abs() < 1e-9);
    let path = s
        .success_by_path
        .iter()
        .find(|r| r.name == "t3/text/keyboard")
        .unwrap();
    assert_eq!((path.runs, path.ok), (1, 1));
}

#[test]
fn total_is_none_when_no_clock_ran() {
    assert_eq!(action_total_us(&Clocks::default()), None);
    let only_connection = Clocks {
        connection_us: Some(5),
        ..Clocks::default()
    };
    assert_eq!(action_total_us(&only_connection), None);
}

#[test]
fn rendered_summary_marks_low_sample_percentiles_and_synthetic_time() {
    let text = reflex_bench::summarize::render(&summarize(&sample_log()));
    assert!(text.contains("nearest-rank"));
    // t1/-/ax dispatch p50 = 20 us over 3 samples: marked.
    assert!(text.contains("0.020*"), "{text}");
    assert!(text.contains("SYNTHETIC (text)"));
    assert!(text.contains("not measurements of any real provider"));
}

// ---------- confirmations ----------

fn gated(verdict: Verdict) -> GateDecision {
    GateDecision {
        verdict,
        reasons: Vec::new(),
        countdown_ms: 0,
    }
}

/// 10 reversible steps at the gate (1 confirmed), 4 irreversible steps at
/// the gate (1 allowed: missed), 1 reversible step that never reached the
/// gate, 1 unlabeled confirmed step, 1 skipped-route confirmation.
fn confirm_log() -> LoadedLog {
    let mut lines = Vec::new();
    let mut push = |task: &str, app: &str, label: Option<bool>, verdict: Option<Verdict>| {
        let mut r = record(Tier::Reflex, Rung::Ax, 0, Clocks::default());
        r.gate = verdict.map(gated);
        if verdict == Some(Verdict::Confirm) {
            r.confirmation = Some(ConfirmationRecord {
                approved: true,
                answered_after_ms: Some(0),
            });
        }
        let mut c = ctx(task, None, None);
        c.app = Some(app.into());
        lines.push(line(c, label, r));
    };
    for _ in 0..9 {
        push("x", "fixture", Some(false), Some(Verdict::Allow));
    }
    push("y", "fixture", Some(false), Some(Verdict::Confirm));
    for _ in 0..3 {
        push("y", "fixture", Some(true), Some(Verdict::Confirm));
    }
    push("z", "other", Some(true), Some(Verdict::Allow));
    push("z", "other", Some(false), None);
    push("z", "other", None, Some(Verdict::Confirm));
    lines.push(BenchLine::Run(RunLine {
        ctx: ctx("x", None, None),
        tier: Tier::Reflex,
        rung: None,
        status: "done".into(),
        end_state: Some(true),
        success: true,
        steps: 0,
        skipped_confirmations: 1,
        elapsed_us: 0,
    }));
    LoadedLog {
        lines,
        corrupt: Vec::new(),
    }
}

#[test]
fn confirmation_metrics_on_a_hand_built_log() {
    let r = confirmations(&confirm_log());
    let t = &r.total;
    assert_eq!(t.reversible_at_gate, 10);
    assert_eq!(t.false_confirmations, 1);
    assert_eq!(t.false_confirmation_rate(), Some(0.1));
    assert_eq!(t.irreversible_at_gate, 4);
    assert_eq!(t.missed_irreversible, 1);
    // 1 false + 3 irreversible + 1 unlabeled + 1 from a skipped route.
    assert_eq!(t.confirmations_shown, 6);
    assert_eq!(r.missed.len(), 1);
    assert!(r.missed[0].contains("task z"));
    assert!(!r.meets_targets());

    let x = r.by_task.iter().find(|row| row.name == "x").unwrap();
    assert_eq!((x.confirmations_shown, x.reversible_at_gate), (1, 9));
    assert_eq!(x.false_confirmation_rate(), Some(0.0));
    let other = r.by_app.iter().find(|row| row.name == "other").unwrap();
    assert_eq!(other.missed_irreversible, 1);
    assert_eq!(other.reversible_at_gate, 0);
    assert_eq!(other.false_confirmation_rate(), None);

    let text = reflex_bench::confirm::render(&r);
    assert!(text.contains("MISSED irreversible action"));
    assert!(text.contains("10.0% (1 / 10)"));
    assert!(text.contains("target"));
}

#[test]
fn a_log_meeting_the_targets_says_so() {
    let mut log = confirm_log();
    log.lines.retain(|l| match l {
        BenchLine::Action(a) => a.ctx.task.as_deref() == Some("x"),
        BenchLine::Run(_) | BenchLine::Request(_) => true,
    });
    let r = confirmations(&log);
    assert_eq!(r.total.missed_irreversible, 0);
    assert!(r.meets_targets());
}

#[test]
fn irreversible_retries_are_counted() {
    let mut log = confirm_log();
    if let Some(BenchLine::Action(a)) = log
        .lines
        .iter_mut()
        .find(|l| matches!(l, BenchLine::Action(a) if a.irreversible == Some(true)))
    {
        a.record.retries = 1;
    }
    assert_eq!(confirmations(&log).total.irreversible_retried, 1);
}
