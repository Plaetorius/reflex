//! Acceptance tests for routine execution, safety, records, and concurrency.

use fixture_app::{app_id, ids, FixtureWorld, APP_ID, ARG_TEXT, ARG_USER_ID, SEND_MESSAGE_CALL};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, Pauses,
    RouteUsed, RunContext, RunStatus, SkipReason, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

fn context() -> RunContext {
    RunContext::new("r1", "message maria hello", Tier::Reflex).with_app("fixture")
}

fn slots(entity: bool) -> SlotValues {
    let mut s = BTreeMap::new();
    s.insert(
        "person".into(),
        if entity {
            SlotValue::Entity(Entity {
                name: "Maria Garcia".into(),
                app: APP_ID.into(),
                kind: SlotType::Contact,
                ids: BTreeMap::from([(ARG_USER_ID.into(), "U3".into())]),
                resolved_by: ResolvedBy::Api,
                last_used: None,
            })
        } else {
            SlotValue::Text("Maria Garcia".into())
        },
    );
    s.insert("text".into(), SlotValue::Text("hello".into()));
    s
}

fn step(action: StepAction, expect: &str) -> Step {
    Step::new(action).expecting(expect)
}
fn routine() -> Routine {
    let ui = vec![
        step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        step(
            StepAction::Type("{person}".into()),
            r#"value(id=search) == "{person}""#,
        ),
        step(
            StepAction::Choose("{person}".into()),
            "window.title contains {person}",
        ),
        step(
            StepAction::Type("{text}".into()),
            r#"value(id=message) == "{text}""#,
        ),
        Step::new(StepAction::Press("return".into()))
            .with_risk("send")
            .expecting(r#"exists(role=Row, title="{text}")"#),
    ];
    Routine {
        id: "fixture.send_message".into(),
        triggers: vec!["message {person} {text}".into()],
        negatives: vec!["read messages from {person}".into()],
        opposites: vec!["unsend {text} to {person}".into()],
        slots: BTreeMap::from([
            (
                "person".into(),
                SlotSpec {
                    ty: SlotType::Contact,
                    app: Some(APP_ID.into()),
                    resolve: Resolve::Literal,
                    missing: Missing::Ask,
                },
            ),
            (
                "text".into(),
                SlotSpec {
                    ty: SlotType::String,
                    app: None,
                    resolve: Resolve::Literal,
                    missing: Missing::Ask,
                },
            ),
        ]),
        reversible: false,
        goal: None,
        verb: None,
        routes: vec![
            Route::Api {
                call: SEND_MESSAGE_CALL.into(),
                args: BTreeMap::from([
                    (ARG_USER_ID.into(), "{person.user_id}".into()),
                    (ARG_TEXT.into(), "{text}".into()),
                ]),
                expect: Some(r#"exists(role=Row, title="{text}")"#.into()),
                risk: Some("send".into()),
            },
            Route::Link {
                open: "reflexfixture://user?id={person.user_id}".into(),
                expect: Some("window.title contains {person.name}".into()),
                then: vec![
                    step(
                        StepAction::Type("{text}".into()),
                        r#"value(id=message) == "{text}""#,
                    ),
                    Step::new(StepAction::Press("return".into()))
                        .with_risk("send")
                        .expecting(r#"exists(role=Row, title="{text}")"#),
                ],
            },
            Route::Ui { steps: ui },
        ],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

fn build(
    world: Arc<FixtureWorld>,
    mode: ExecMode,
    confirmer: Arc<AutoConfirmer>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
    speed: SpeedMode,
) -> Executor {
    let sink: Arc<dyn InputSink> = world.clone();
    let source: Arc<dyn AxSource> = world.clone();
    Executor::builder(
        sink,
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        confirmer,
        kill,
    )
    .mode(mode)
    .speed(speed)
    .recorder(recorder)
    .build()
}

#[test]
fn maria_routine_validates_and_dry_run_is_recorded_without_delivery() {
    let r = routine();
    assert!(!r.validate().iter().any(|i| i.fatal));
    let world = Arc::new(FixtureWorld::new());
    let conf = Arc::new(AutoConfirmer::yes());
    let rec = Arc::new(MemoryRecorder::new());
    let exec = build(
        world.clone(),
        ExecMode::DryRun,
        conf.clone(),
        Arc::new(ManualKillSwitch::new()),
        rec.clone(),
        SpeedMode::Fast,
    );
    assert_eq!(exec.mode(), ExecMode::DryRun);
    let out = exec.run_routine(&r, &slots(false), &context(), &CancelToken::new());
    assert_eq!(out.status, RunStatus::DryRun);
    assert_eq!(out.route.unwrap().index, 2);
    assert_eq!(out.steps.len(), 5);
    assert_eq!(out.skipped.len(), 2);
    assert!(out
        .skipped
        .iter()
        .all(|s| matches!(s.reason, SkipReason::MissingSlot(_))));
    // Amendment 2: the search field starts focused, so `cmd+k` (expecting
    // `focused(id=search)`) is already satisfied and skipped, ungated.
    assert_eq!(out.steps[0].status, StepStatus::Skipped);
    assert!(out.steps[0].record.skipped && out.steps[0].record.gate.is_none());
    assert!(out.steps[1..]
        .iter()
        .all(|s| s.status == StepStatus::DryRun && s.deliveries == 0 && s.record.gate.is_some()));
    assert!(out.steps.iter().all(|s| s.deliveries == 0));
    assert_eq!(rec.len(), 5);
    assert!(rec
        .records()
        .iter()
        .all(|r| r.mode == ExecMode::DryRun && r.ok));
    assert_eq!(conf.calls(), 0);
    assert!(world.transcript().is_empty());
}

#[test]
fn dry_run_never_calls_the_input_sink() {
    struct PanickingSink;
    impl InputSink for PanickingSink {
        fn perform(&self, _: Option<&AppId>, _: &StepAction, _: bool) -> Result<(), ActError> {
            panic!("dry run called the input sink")
        }
    }
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let confirmer = Arc::new(AutoConfirmer::yes());
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = Executor::builder(
        Arc::new(PanickingSink),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .recorder(recorder.clone())
    .speed(SpeedMode::Fast)
    .build();
    let out = exec.run_routine(&routine(), &slots(true), &context(), &CancelToken::new());
    assert_eq!(out.status, RunStatus::DryRun);
    assert_eq!(out.steps.len(), 1);
    assert_eq!(out.steps[0].status, StepStatus::DryRun);
    assert_eq!(out.steps[0].deliveries, 0);
    assert_eq!(confirmer.calls(), 0);
    assert!(matches!(
        out.steps[0].record.gate,
        Some(GateDecision {
            verdict: Verdict::Confirm,
            ..
        })
    ));
    assert_eq!(recorder.len(), 1);
    assert!(world.transcript().is_empty());
}

#[test]
fn live_modes_select_api_link_and_keyboard_routes() {
    for mode in [ExecMode::Background, ExecMode::Drive] {
        let w = Arc::new(FixtureWorld::new());
        let e = build(
            w.clone(),
            mode,
            Arc::new(AutoConfirmer::yes()),
            Arc::new(ManualKillSwitch::new()),
            Arc::new(MemoryRecorder::new()),
            SpeedMode::Fast,
        );
        let o = e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new());
        assert_eq!(o.status, RunStatus::Done);
        assert_eq!(
            o.route,
            Some(RouteUsed {
                index: 0,
                rung: Rung::Api
            })
        );
        assert_eq!(w.transcript_of("U3"), vec!["hello"]);
    }
    let w = Arc::new(FixtureWorld::new());
    w.set_api_enabled(false);
    let e = build(
        w.clone(),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    );
    let o = e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new());
    assert_eq!(
        o.route,
        Some(RouteUsed {
            index: 1,
            rung: Rung::Link
        })
    );
    assert_eq!(o.skipped.len(), 1);
    assert!(matches!(o.skipped[0].reason, SkipReason::Unsupported(_)));
    assert_eq!(w.transcript_of("U3"), vec!["hello"]);
    let w = Arc::new(FixtureWorld::new());
    w.set_api_enabled(false);
    let e = build(
        w.clone(),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    );
    let o = e.run_routine(&routine(), &slots(false), &context(), &CancelToken::new());
    assert_eq!(
        o.route,
        Some(RouteUsed {
            index: 2,
            rung: Rung::Keyboard
        })
    );
    assert!(matches!(
        o.skipped[0].reason,
        SkipReason::Unsupported(_) | SkipReason::MissingSlot(_)
    ));
    assert!(matches!(o.skipped[1].reason, SkipReason::MissingSlot(_)));
    assert_eq!(w.transcript_of("U3"), vec!["hello"]);
}

#[test]
fn gate_confirmations_and_secure_text_are_observable() {
    let w = Arc::new(FixtureWorld::new());
    let yes = Arc::new(AutoConfirmer::yes());
    let rec = Arc::new(MemoryRecorder::new());
    let e = build(
        w.clone(),
        ExecMode::Background,
        yes.clone(),
        Arc::new(ManualKillSwitch::new()),
        rec.clone(),
        SpeedMode::Fast,
    );
    let o = e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new());
    assert_eq!(o.status, RunStatus::Done);
    assert!(o.steps[0]
        .record
        .confirmation
        .as_ref()
        .is_some_and(|c| c.approved));
    assert!(yes.calls() > 0);
    let w = Arc::new(FixtureWorld::new());
    let no = Arc::new(AutoConfirmer::no());
    let e = build(
        w.clone(),
        ExecMode::Background,
        no,
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    );
    let o = e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new());
    assert_eq!(o.status, RunStatus::NotConfirmed);
    assert!(w.transcript().is_empty());
    assert!(!o.escalate && !o.demote);
    let w = Arc::new(FixtureWorld::new());
    w.perform(
        Some(&app_id()),
        &StepAction::AxFocus(Selector::id(ids::PASSWORD)),
        true,
    )
    .unwrap();
    let conf = Arc::new(AutoConfirmer::yes());
    let rec = Arc::new(MemoryRecorder::new());
    let e = build(
        w.clone(),
        ExecMode::Background,
        conf.clone(),
        Arc::new(ManualKillSwitch::new()),
        rec.clone(),
        SpeedMode::Fast,
    );
    let out = e.run_step(
        &Step::new(StepAction::Type("hunter2".into())),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(out.status, StepStatus::Done);
    assert_eq!(out.record.action, StepAction::Type("<redacted>".into()));
    assert!(!format!("{out:?}").contains("hunter2"));
    assert!(conf.descriptions().iter().all(|d| !d.contains("hunter2")));
}

#[test]
fn checks_records_trace_and_plan_feedback_are_public_contracts() {
    let w = Arc::new(FixtureWorld::new());
    w.perform(
        Some(&app_id()),
        &StepAction::Open("reflexfixture://user?id=U3".into()),
        true,
    )
    .unwrap();
    w.set_response_delay(Duration::from_millis(150));
    let rec = Arc::new(MemoryRecorder::new());
    let e = build(
        w.clone(),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        rec.clone(),
        SpeedMode::Fast,
    );
    let s = step(
        StepAction::Type("hi".into()),
        r#"value(id=message) == "hi""#,
    );
    let out = e.run_step(&s, &SlotValues::new(), &context(), 0, &CancelToken::new());
    assert_eq!(out.status, StepStatus::Done);
    assert!(out.record.clocks.app_response_us.unwrap() >= 140_000);
    assert!(out.record.clocks.feedback_us.is_some() && out.record.clocks.dispatch_us.is_some());
    let plan = PlanStep {
        action: StepAction::Press("cmd+k".into()),
        slots: BTreeMap::new(),
        expect: Some("focused(id=search)".into()),
        risk: None,
        via: None,
        check: None,
    };
    let (po, fb) = e.run_plan_step(&plan, &context(), 1, &CancelToken::new());
    assert_eq!(fb, Feedback::Ok);
    let trace = po.to_trace_step(&plan);
    assert!(trace.before.is_some() && trace.after.is_some());
    assert_eq!(trace.check, po.record.check);
    assert!(trace.check_passed);
    assert!(!trace.retried);
    assert_eq!(trace.step, plan);
    let failing = Step {
        timeout_ms: Some(100),
        ..step(
            StepAction::Type("x".into()),
            r#"value(id=message) == "never""#,
        )
    };
    let fo = e.run_step(
        &failing,
        &SlotValues::new(),
        &context(),
        2,
        &CancelToken::new(),
    );
    assert!(
        matches!(fo.status,StepStatus::CheckFailed{ref explanation} if !explanation.is_empty())
    );
}

#[test]
fn stopped_untrusted_and_unmonitored_runs_are_refused() {
    let w = Arc::new(FixtureWorld::new());
    let kill = Arc::new(ManualKillSwitch::new());
    kill.request_stop();
    let e = build(
        w.clone(),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        kill,
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    );
    assert_eq!(
        e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new())
            .status,
        RunStatus::Stopped
    );
    assert!(w.action_log().is_empty());
    for mode in [ExecMode::Background, ExecMode::Drive] {
        let w = Arc::new(FixtureWorld::new());
        let e = build(
            w.clone(),
            mode,
            Arc::new(AutoConfirmer::yes()),
            Arc::new(ManualKillSwitch::unmonitored()),
            Arc::new(MemoryRecorder::new()),
            SpeedMode::Fast,
        );
        assert!(matches!(
            e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new())
                .status,
            RunStatus::Failed(ExecError::Act(ActError::NoKillSwitch))
        ));
        assert!(w.action_log().is_empty());
    }
    let w = Arc::new(FixtureWorld::new());
    w.set_trusted(false);
    let e = build(
        w.clone(),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    );
    assert!(matches!(
        e.run_routine(&routine(), &slots(true), &context(), &CancelToken::new())
            .status,
        RunStatus::Failed(ExecError::Ax(AxError::NotTrusted))
    ));
}

#[test]
fn speed_configuration_controls_step_pace_without_changing_timeout() {
    for (speed, pause) in [
        (SpeedMode::Fast, Duration::ZERO),
        (SpeedMode::Balanced, Duration::from_millis(30)),
        (SpeedMode::Deliberate, Duration::from_millis(80)),
    ] {
        let w = Arc::new(FixtureWorld::new());
        let cfg = ExecConfig {
            pauses: Pauses {
                fast: Duration::ZERO,
                balanced: Duration::from_millis(30),
                deliberate: Duration::from_millis(80),
            },
            ..ExecConfig::default()
        };
        let src: Arc<dyn AxSource> = w.clone();
        let e = Executor::builder(
            w.clone(),
            src.clone(),
            Arc::new(EventChecker::new(src)),
            Arc::new(WordGate::new()),
            Arc::new(AutoConfirmer::yes()),
            Arc::new(ManualKillSwitch::new()),
        )
        .mode(ExecMode::Background)
        .speed(speed)
        .config(cfg)
        .build();
        let o = e.run_step(
            &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
            &SlotValues::new(),
            &context(),
            0,
            &CancelToken::new(),
        );
        assert_eq!(o.status, StepStatus::Done);
        assert_eq!(o.pace, pause);
        assert_eq!(o.check_timeout, Some(Duration::from_millis(2000)));
    }
}

#[test]
fn executor_is_send_sync_and_shared_calls_complete() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Executor>();
    let w = Arc::new(FixtureWorld::new());
    let e = Arc::new(build(
        w,
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
        SpeedMode::Fast,
    ));
    let mut threads = vec![];
    for i in 0..2 {
        let e = e.clone();
        threads.push(std::thread::spawn(move || {
            e.run_step(
                &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
                &SlotValues::new(),
                &context(),
                i,
                &CancelToken::new(),
            )
            .status
        }));
    }
    for t in threads {
        assert_eq!(t.join().unwrap(), StepStatus::Done);
    }
}
