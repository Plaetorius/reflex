//! Tests text planning, streaming, timing, and feedback behavior.
use reflex_plan::{PlannerConfig, ScriptedProvider, Sent, TextPlanner, Turn};
use reflex_types::{
    AppId, AudioClip, AxNode, AxTree, CancelToken, Feedback, LlmError, Observer, PlanBackend,
    PlanError, PlanEvent, PlanRequest, Planner, SessionInput,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

struct Trees(AtomicUsize);
impl Observer for Trees {
    fn tree(&self) -> Option<AxTree> {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let mut root = AxNode::new("Application");
        root.title = Some(format!("tree-{n}"));
        Some(AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: n as u64,
            partial: false,
            pid: None,
            frontmost: true,
            window_title: None,
            root,
            cuts: Vec::new(),
        })
    }
    fn changed_frame(&self) -> Option<reflex_types::Frame> {
        None
    }
}
fn observer() -> Trees {
    Trees(AtomicUsize::new(0))
}
fn request(show_only: bool) -> PlanRequest {
    PlanRequest {
        request: "find search".into(),
        now_unix_ms: 123456,
        app: Some(AppId::from("fixture")),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only,
    }
}
fn planner(p: &ScriptedProvider, config: PlannerConfig) -> TextPlanner {
    TextPlanner::new(Arc::new(p.clone()), config)
}
fn step(key: &str) -> String {
    format!(r#"{{"action":{{"press":"{key}"}},"slots":{{}},"expect":null,"risk":null}}"#)
}
const DONE: &str = "{\"done\":true}\n";
fn lines(steps: &[&str]) -> String {
    format!(
        "{}{}",
        steps.join("\n"),
        if steps.is_empty() {
            String::new()
        } else {
            "\n".to_owned()
        }
    ) + DONE
}
fn run(
    _p: &ScriptedProvider,
    planner: &TextPlanner,
    req: &PlanRequest,
    feedback: impl FnMut(PlanEvent) -> Feedback,
) -> Result<reflex_types::LlmUsage, PlanError> {
    let mut callback = feedback;
    planner.plan(req, &observer(), &CancelToken::new(), &mut callback)
}

#[test]
fn connection_is_explicit_and_idempotent() {
    let p = ScriptedProvider::new();
    p.set_connect_delay(Duration::from_millis(55));
    let x = planner(&p, PlannerConfig::default());
    assert_eq!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::NotConnected)
    );
    let elapsed = x.connect(&CancelToken::new()).unwrap();
    assert!(elapsed >= Duration::from_millis(50));
    assert_eq!(x.connection_time(), Some(elapsed));
    assert_eq!(x.connect(&CancelToken::new()).unwrap(), Duration::ZERO);
    assert_eq!(p.sessions(), 1);
    let cfg = p
        .log()
        .into_iter()
        .find_map(|e| {
            if let Sent::Connect(c) = e.sent {
                Some(c)
            } else {
                None
            }
        })
        .unwrap();
    assert!(cfg.json_schema.is_some());
    assert!(cfg.system.contains("focused("));
}

#[test]
fn streaming_chunks_and_timing_are_observable() {
    let a = step("cmd+k");
    let b = step("enter");
    for (index, turn) in [
        Turn::new()
            .delta(&format!("{a}\n"))
            .delay(Duration::from_millis(400))
            .delta(&format!("{b}\n{DONE}")),
        Turn::chunked(&lines(&[&a, &b]), 7),
        Turn::chunked(&lines(&[&a, &b]), 1),
    ]
    .into_iter()
    .enumerate()
    {
        let p = ScriptedProvider::new();
        p.set_round_trip(Duration::from_millis(10));
        p.push_turn(turn);
        let x = planner(&p, PlannerConfig::default());
        x.connect(&CancelToken::new()).unwrap();
        let start = Instant::now();
        let mut got = Vec::new();
        run(&p, &x, &request(false), |e| {
            got.push((e, Instant::now()));
            Feedback::Ok
        })
        .unwrap();
        assert_eq!(got.len(), 2);
        assert!(
            matches!(&got[0].0,PlanEvent::Step{step,..} if step.action==reflex_types::StepAction::Press("cmd+k".into()))
        );
        assert!(
            matches!(&got[1].0,PlanEvent::Step{step,..} if step.action==reflex_types::StepAction::Press("enter".into()))
        );
        if index == 0 {
            // Streamed: the first step came before the 400 ms pause, not
            // with the second after it.
            assert!(got[0].1 >= start);
            assert!(got[1].1.duration_since(got[0].1) >= Duration::from_millis(400));
        }
        for e in got {
            if let PlanEvent::Step { timing, .. } = e.0 {
                assert_eq!(timing.transport_us, Some(10000));
                assert!(timing.observation_us.is_some());
                assert!(timing.inference_us.is_some());
            }
        }
        assert_eq!(x.last_stats().transport, Some(Duration::from_millis(10)));
    }
}

#[test]
fn feedback_replans_limits_and_show_me_are_reported() {
    let a = step("cmd+k");
    let b = step("enter");
    let c = step("escape");
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&lines(&[&a, &b])));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let mut n = 0;
    run(&p, &x, &request(false), |_| {
        n += 1;
        if n == 1 {
            Feedback::Ok
        } else {
            Feedback::NotRun
        }
    })
    .unwrap();
    let texts = p.texts();
    let user = texts
        .iter()
        .position(|s| s.contains("find search"))
        .unwrap();
    assert!(texts[user].contains("123456"));
    assert!(texts
        .iter()
        .skip(user + 1)
        .any(|s| s.contains("[feedback]") && s.contains("ok")));
    assert!(texts
        .iter()
        .skip(user + 1)
        .any(|s| s.contains("[feedback]") && s.contains("not_run")));

    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&lines(&[&a, &b])));
    p.push_turn(Turn::text(&lines(&[&c])));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let mut got = Vec::new();
    run(&p, &x, &request(false), |e| {
        let first = got.is_empty();
        got.push(e);
        if first {
            Feedback::CheckFailed("expected X, saw Y".into())
        } else {
            Feedback::Ok
        }
    })
    .unwrap();
    assert_eq!(got.len(), 2);
    assert!(
        matches!(&got[1],PlanEvent::Step{step,..} if step.action==reflex_types::StepAction::Press("escape".into()))
    );
    assert_eq!(x.last_stats().replans, 1);
    assert!(x.last_stats().discarded_steps >= 1);
    assert_eq!(p.commits(), 2);
    assert!(p.texts().iter().any(|s| s.contains("check_failed")
        && s.contains("expected X, saw Y")
        && s.contains("tree-")));
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&lines(&[&a, &b])));
    let x = planner(
        &p,
        PlannerConfig {
            max_replans: 0,
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    run(&p, &x, &request(false), |_| {
        Feedback::CheckFailed("expected X, saw Y".into())
    })
    .unwrap();
    assert!(x.last_stats().replans_exhausted);
    assert_eq!(p.commits(), 1);

    for fb in [Feedback::NotConfirmed, Feedback::Stop] {
        let p = ScriptedProvider::new();
        p.push_turn(Turn::text(&lines(&[&a, &b])));
        p.push_turn(Turn::text(&lines(&[&c])));
        let x = planner(&p, PlannerConfig::default());
        x.connect(&CancelToken::new()).unwrap();
        let mut count = 0;
        run(&p, &x, &request(false), |_| {
            count += 1;
            fb.clone()
        })
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(p.commits(), 1);
        assert!(p
            .texts()
            .iter()
            .any(|s| s.contains(if fb == Feedback::Stop {
                "stop"
            } else {
                "not_confirmed"
            })));
        run(&p, &x, &request(false), |_| Feedback::Ok).unwrap();
        assert_eq!(p.commits(), 2);
    }

    let output = [
        r#"{"reply":"hello"}"#.to_owned(),
        a,
        r#"{"annotate":{"kind":"circle","target":{"identifier":"search"}}}"#.to_owned(),
        r#"{"done":true}"#.to_owned(),
    ]
    .join("\n");
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&output));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let mut got = Vec::new();
    run(&p, &x, &request(true), |e| {
        got.push(e);
        Feedback::Ok
    })
    .unwrap();
    assert_eq!(got.len(), 2);
    assert!(matches!(got[0], PlanEvent::Reply(_)));
    assert!(matches!(got[1], PlanEvent::Annotate(_)));
    assert_eq!(x.last_stats().dropped_steps, 1);
    assert!(p.texts()[0].contains("show-me"));
}

#[test]
fn validation_errors_cancellation_provider_failures_and_usage() {
    let a = step("cmd+k");
    let bad = r#"{"action":{"press":"hyper+k"}}"#;
    let b = step("enter");
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&format!("{a}\n{bad}\n{b}\n{DONE}")));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let mut n = 0;
    run(&p, &x, &request(false), |_| {
        n += 1;
        Feedback::Ok
    })
    .unwrap();
    // The lines after an invalid one were written assuming it ran: they
    // are skipped, and the model is asked again.
    assert_eq!(n, 1);
    assert_eq!(x.last_stats().invalid_lines, 1);
    assert_eq!(x.last_stats().skipped_after_invalid, 2);
    assert!(p.texts().iter().any(|s| s.contains("[rejected]")));
    // Invalid lines in two turns reach the limit.
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&format!("{bad}\n{bad}\n{DONE}")));
    p.push_turn(Turn::text(&format!("{bad}\n{DONE}")));
    let x = planner(
        &p,
        PlannerConfig {
            max_invalid_lines: 2,
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    assert!(matches!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::Malformed(_))
    ));
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&lines(&[&a, &b])));
    let x = planner(
        &p,
        PlannerConfig {
            max_steps: 1,
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    assert!(matches!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::Malformed(_))
    ));

    // Cancelled from another thread during a long pause in the stream:
    // once the first step is out, so the plan is surely waiting.
    let pause = Duration::from_secs(60);
    let p = ScriptedProvider::new();
    p.push_turn(
        Turn::new()
            .delta(&format!("{a}\n"))
            .delay(pause)
            .delta(&format!("{b}\n")),
    );
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let cancel = CancelToken::new();
    let c = cancel.clone();
    let (stepped, on_step) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = on_step.recv();
        c.cancel();
    });
    let start = Instant::now();
    let err = x.plan(&request(false), &observer(), &cancel, &mut |_| {
        let _ = stepped.send(());
        Feedback::Ok
    });
    thread.join().unwrap();
    assert_eq!(err, Err(PlanError::Llm(LlmError::Cancelled)));
    // Not held to the end of the pause.
    assert!(start.elapsed() < pause / 2, "{:?}", start.elapsed());

    let p = ScriptedProvider::new();
    p.push_turn(Turn::new().fail(LlmError::Provider("boom".into())));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    assert_eq!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::Llm(LlmError::Provider("boom".into())))
    );
    let p = ScriptedProvider::new();
    p.fail_next_connect(LlmError::NoKey("p".into()));
    let x = planner(&p, PlannerConfig::default());
    assert_eq!(
        x.connect(&CancelToken::new()),
        Err(PlanError::Llm(LlmError::NoKey("p".into())))
    );

    let p = ScriptedProvider::new();
    p.set_usage_per_turn(reflex_types::LlmUsage {
        calls: 1,
        tokens_in: 100,
        tokens_out: 20,
        cost_usd: Some(0.5),
    });
    p.push_turn(Turn::text(DONE));
    p.push_turn(Turn::text(DONE));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    for _ in 0..2 {
        let usage = run(&p, &x, &request(false), |_| Feedback::Ok).unwrap();
        assert_eq!(
            (usage.calls, usage.tokens_in, usage.tokens_out),
            (1, 100, 20)
        );
    }
}

#[test]
fn text_backend_sends_only_text_and_does_not_reconnect_after_close() {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::new().drop_connection());
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    assert_eq!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::Llm(LlmError::Closed))
    );
    assert_eq!(
        run(&p, &x, &request(false), |_| Feedback::Ok),
        Err(PlanError::NotConnected)
    );
    assert!(p
        .inputs()
        .iter()
        .all(|i| matches!(i, SessionInput::Text { .. })));
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(DONE));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    let mut r = request(false);
    r.audio = Some(AudioClip {
        started_unix_ms: 1,
        sample_rate: 16000,
        samples: vec![42],
    });
    run(&p, &x, &r, |_| Feedback::Ok).unwrap();
    assert!(p
        .inputs()
        .iter()
        .all(|i| matches!(i, SessionInput::Text { .. })));
}
