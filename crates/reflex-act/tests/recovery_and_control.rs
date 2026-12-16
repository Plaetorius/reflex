//! Acceptance tests for recovery, control flow, planning feedback, and validation.

use fixture_app::{app_id, FixtureWorld};
use reflex_act::{
    AutoConfirmer, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext, RunStatus,
    StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn context() -> RunContext {
    RunContext::new("r1", "message maria hello", Tier::Reflex).with_app("fixture")
}

fn step(action: StepAction, expect: &str) -> Step {
    Step::new(action).expecting(expect)
}

fn build(
    world: Arc<FixtureWorld>,
    mode: ExecMode,
    checker: Arc<dyn Checker>,
    confirmer: Arc<AutoConfirmer>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
) -> Executor {
    let sink: Arc<dyn InputSink> = world.clone();
    let source: Arc<dyn AxSource> = world;
    Executor::builder(
        sink,
        source,
        checker,
        Arc::new(WordGate::new()),
        confirmer,
        kill,
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder)
    .build()
}

struct DropSink {
    world: Arc<FixtureWorld>,
    calls: AtomicUsize,
    drops: usize,
    stop_after_first: Option<Arc<ManualKillSwitch>>,
}

impl InputSink for DropSink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call < self.drops {
            return Ok(());
        }
        let result = self.world.perform(app, action, background);
        if result.is_ok() {
            if let Some(kill) = &self.stop_after_first {
                kill.request_stop();
            }
        }
        result
    }
}

struct TimedOutChecker;

impl Checker for TimedOutChecker {
    fn wait_for(&self, _: &AppId, _: &Predicate, _: Duration, _: &CancelToken) -> CheckOutcome {
        CheckOutcome::TimedOut
    }
}

struct ErrorSource {
    world: Arc<FixtureWorld>,
}

impl AxSource for ErrorSource {
    fn trusted(&self) -> bool {
        true
    }

    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }

    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Err(AxError::Platform("snapshot unavailable".into()))
    }

    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

fn wrapped_executor(
    world: Arc<FixtureWorld>,
    sink: Arc<dyn InputSink>,
    mode: ExecMode,
    checker: Option<Arc<dyn Checker>>,
    confirmer: Arc<AutoConfirmer>,
    kill: Arc<ManualKillSwitch>,
    recorder: Arc<MemoryRecorder>,
) -> Executor {
    let source: Arc<dyn AxSource> = world.clone();
    Executor::builder(
        sink,
        source.clone(),
        checker.unwrap_or_else(|| Arc::new(EventChecker::new(source))),
        Arc::new(WordGate::new()),
        confirmer,
        kill,
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder)
    .build()
}

#[test]
fn committed_link_failure_does_not_fall_through_to_keyboard() {
    struct RejectTypes(Arc<FixtureWorld>);
    impl InputSink for RejectTypes {
        fn perform(
            &self,
            app: Option<&AppId>,
            action: &StepAction,
            background: bool,
        ) -> Result<(), ActError> {
            if matches!(action, StepAction::Type(_)) {
                return Err(ActError::Unsupported("typing unavailable".into()));
            }
            self.0.perform(app, action, background)
        }
    }
    let world = Arc::new(FixtureWorld::new());
    world.set_api_enabled(false);
    let sink: Arc<dyn InputSink> = Arc::new(RejectTypes(world.clone()));
    let source: Arc<dyn AxSource> = world.clone();
    let executor = Executor::builder(
        sink,
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build();
    let routine = link_routine();
    let outcome = executor.run_routine(&routine, &entity_slots(), &context(), &CancelToken::new());
    assert!(matches!(
        outcome.status,
        RunStatus::Failed(ExecError::Act(ActError::Unsupported(_)))
    ));
    assert_eq!(outcome.route.map(|route| route.index), Some(1));
    assert!(!world
        .action_log()
        .iter()
        .any(|entry| entry.action == StepAction::Press("cmd+k".into())));
}

fn entity_slots() -> SlotValues {
    SlotValues::from(BTreeMap::from([
        (
            "person".into(),
            SlotValue::Entity(Entity {
                name: "Maria Garcia".into(),
                app: "fixture".into(),
                kind: SlotType::Contact,
                ids: BTreeMap::from([("user_id".into(), "U3".into())]),
                resolved_by: ResolvedBy::Api,
                last_used: None,
            }),
        ),
        ("text".into(), SlotValue::Text("hello".into())),
    ]))
}

fn link_routine() -> Routine {
    Routine {
        id: "fixture.send_message".into(),
        triggers: vec!["message {person} {text}".into()],
        negatives: vec!["read messages from {person}".into()],
        opposites: vec!["unsend {text} to {person}".into()],
        slots: BTreeMap::from([
            (
                "person".into(),
                SlotSpec {
                    app: Some("fixture".into()),
                    ..SlotSpec::new(SlotType::Contact)
                },
            ),
            ("text".into(), SlotSpec::new(SlotType::String)),
        ]),
        reversible: false,
        goal: None,
        verb: None,
        routes: vec![
            Route::Api {
                call: "fixture.send_message".into(),
                args: BTreeMap::from([
                    ("user_id".into(), "{person.user_id}".into()),
                    ("text".into(), "{text}".into()),
                ]),
                expect: None,
                risk: None,
            },
            Route::Link {
                open: "reflexfixture://user?id={person.user_id}".into(),
                expect: Some("window.title contains {person.name}".into()),
                then: vec![step(
                    StepAction::Type("{text}".into()),
                    r#"value(id=message) == "{text}""#,
                )],
            },
            Route::Ui {
                steps: vec![step(
                    StepAction::Press("cmd+k".into()),
                    "focused(id=search)",
                )],
            },
        ],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: "fixture".into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    }
}

#[test]
fn unreadable_state_is_redacted_and_requests_confirmation() {
    let world = Arc::new(FixtureWorld::new());
    world
        .perform(
            Some(&app_id()),
            &StepAction::AxFocus(Selector::id("password")),
            true,
        )
        .unwrap();
    world.set_trusted(false);
    let recorder = Arc::new(MemoryRecorder::new());
    let executor = build(
        world,
        ExecMode::DryRun,
        Arc::new(EventChecker::new(Arc::new(FixtureWorld::new()))),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        recorder,
    );
    let outcome = executor.run_step(
        &Step::new(StepAction::Type("abc".into())),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(
        outcome.record.gate.as_ref().unwrap().verdict,
        Verdict::Confirm
    );
    assert_eq!(outcome.record.action, StepAction::Type("<redacted>".into()));
}

#[test]
fn trusted_source_with_unreadable_snapshot_types_nothing() {
    // Unread, the tree shows no window to receive the text: refused before
    // the gate (`no_window`), so nothing is typed and nothing is asked.
    let world = Arc::new(FixtureWorld::new());
    world
        .perform(
            Some(&app_id()),
            &StepAction::Open("reflexfixture://user?id=U3".into()),
            true,
        )
        .unwrap();
    let confirmer = Arc::new(AutoConfirmer::yes());
    let source: Arc<dyn AxSource> = Arc::new(ErrorSource {
        world: world.clone(),
    });
    let executor = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build();
    let outcome = executor.run_step(
        &Step::new(StepAction::Type("abc".into())),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(
        outcome.status,
        StepStatus::Failed(ExecError::NoWindow(app_id()))
    );
    assert_eq!(confirmer.calls(), 0);
    assert_eq!(outcome.deliveries, 0);
    assert_eq!(world.model().message(), "");
}

#[test]
fn late_pass_recovery_and_retry_rules_are_observable() {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let late = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(TimedOutChecker),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .build();
    let outcome = late.run_step(
        &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(outcome.status, StepStatus::Done);
    assert!(outcome.passed_late);
    assert_eq!(outcome.record.retries, 0);
    assert_eq!(outcome.deliveries, 1);

    for (drops, expected, expected_calls) in [(1, true, 2), (2, false, 2), (1, false, 1)] {
        let world = Arc::new(FixtureWorld::new());
        let wrapper = Arc::new(DropSink {
            world: world.clone(),
            calls: AtomicUsize::new(0),
            drops,
            stop_after_first: None,
        });
        let recorder = Arc::new(MemoryRecorder::new());
        let executor = wrapped_executor(
            world,
            wrapper.clone(),
            ExecMode::Background,
            None,
            Arc::new(AutoConfirmer::yes()),
            Arc::new(ManualKillSwitch::new()),
            recorder,
        );
        let mut action = Step::new(StepAction::AxSet {
            target: Selector::id("search"),
            value: "Jack".into(),
        })
        .expecting("value(id=search) == \"Jack\"");
        if drops == 1 && expected_calls == 1 {
            action = action.with_risk("send");
        }
        // A set is re-sent only as a route's last step (a late copy cannot
        // undo a later step), so it runs as a one-step routine.
        let routine = Routine {
            reversible: action.risk.is_none(),
            routes: vec![Route::Ui {
                steps: vec![action],
            }],
            ..link_routine()
        };
        let run = executor.run_routine(
            &routine,
            &SlotValues::new(),
            &context(),
            &CancelToken::new(),
        );
        let result = run.steps.last().unwrap().clone();
        assert_eq!(result.status == StepStatus::Done, expected);
        assert_eq!(wrapper.calls.load(Ordering::SeqCst), expected_calls);
        assert_eq!(result.record.retries, u32::from(expected_calls == 2));
    }

    let world = Arc::new(FixtureWorld::new());
    world
        .perform(
            Some(&app_id()),
            &StepAction::Open("reflexfixture://user?id=U3".into()),
            true,
        )
        .unwrap();
    let executor = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let result = executor.run_step(
        &Step {
            timeout_ms: Some(200),
            ..step(
                StepAction::Type("hello".into()),
                "value(id=message) == \"goodbye\"",
            )
        },
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert!(matches!(result.status, StepStatus::CheckFailed { .. }));
    assert_eq!(result.record.retries, 0);
    assert_eq!(result.deliveries, 1);
    assert_eq!(world.model().message(), "hello");
}

#[test]
fn stop_cancels_runs_and_checks_without_fallthrough() {
    let world = Arc::new(FixtureWorld::new());
    world.set_api_enabled(false);
    let kill = Arc::new(ManualKillSwitch::new());
    let wrapper = Arc::new(DropSink {
        world: world.clone(),
        calls: AtomicUsize::new(0),
        drops: 0,
        stop_after_first: Some(kill.clone()),
    });
    let executor = wrapped_executor(
        world.clone(),
        wrapper.clone(),
        ExecMode::Background,
        None,
        Arc::new(AutoConfirmer::yes()),
        kill,
        Arc::new(MemoryRecorder::new()),
    );
    let result = executor.run_routine(
        &link_routine(),
        &entity_slots(),
        &context(),
        &CancelToken::new(),
    );
    assert_eq!(result.status, RunStatus::Stopped);
    assert_eq!(result.route.map(|route| route.index), Some(1));
    assert_eq!(world.transcript_of("U3"), Vec::<String>::new());
    assert_eq!(wrapper.calls.load(Ordering::SeqCst), 2);

    let world = Arc::new(FixtureWorld::new());
    let executor = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let cancel = CancelToken::new();
    let child = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        child.cancel();
    });
    let start = Instant::now();
    let outcome = executor.run_step(
        &Step {
            timeout_ms: Some(10_000),
            ..step(StepAction::Press("cmd+k".into()), "focused(id=never)")
        },
        &SlotValues::new(),
        &context(),
        0,
        &cancel,
    );
    assert_eq!(outcome.status, StepStatus::Stopped);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn pause_clocks_dry_run_pace_and_run_step_records_are_preserved() {
    let world = Arc::new(FixtureWorld::new());
    let kill = Arc::new(ManualKillSwitch::new());
    kill.user_active_for(Duration::from_millis(300));
    let recorder = Arc::new(MemoryRecorder::new());
    let executor = build(
        world.clone(),
        ExecMode::Drive,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        kill,
        recorder.clone(),
    );
    let result = executor.run_step(
        &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        &SlotValues::new(),
        &context().with_upstream(Clocks {
            observation_us: Some(111),
            inference_us: Some(222),
            transport_us: Some(333),
            connection_us: Some(444),
            ..Clocks::default()
        }),
        0,
        &CancelToken::new(),
    );
    assert_eq!(result.status, StepStatus::Done);
    assert!(result.user_pause >= Duration::from_millis(250));
    assert!(result.record.clocks.dispatch_us.unwrap() < 250_000);
    // Upstream observation plus the engine's re-observation before delivery.
    assert!(result.record.clocks.observation_us.unwrap() >= 111);
    assert_eq!(result.record.clocks.connection_us, Some(444));

    let world = Arc::new(FixtureWorld::new());
    let kill = Arc::new(ManualKillSwitch::new());
    kill.set_user_active(true);
    let executor = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        kill,
        Arc::new(MemoryRecorder::new()),
    );
    let result = executor.run_step(
        &step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(result.user_pause, Duration::ZERO);

    let world = Arc::new(FixtureWorld::new());
    let executor = build(
        world.clone(),
        ExecMode::DryRun,
        Arc::new(EventChecker::new(world)),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let result = executor.run_step(
        &Step::new(StepAction::Press("cmd+k".into())),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(result.pace, Duration::ZERO);
}

#[test]
fn routine_records_keep_order_upstream_clocks_and_rung() {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let executor = build(
        world,
        ExecMode::Background,
        Arc::new(EventChecker::new(Arc::new(FixtureWorld::new()))),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        recorder.clone(),
    );
    let mut routine = link_routine();
    routine.routes = vec![Route::Ui {
        // Neither postcondition holds up front, so neither step is skipped
        // (amendment 2): `tab` moves focus off the search field, `cmd+k`
        // brings it back.
        steps: vec![
            step(StepAction::Press("tab".into()), "!(focused(id=search))"),
            step(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        ],
    }];
    let upstream = Clocks {
        observation_us: Some(111),
        inference_us: Some(222),
        transport_us: Some(333),
        connection_us: Some(444),
        ..Clocks::default()
    };
    let result = executor.run_routine(
        &routine,
        &entity_slots(),
        &context().with_upstream(upstream),
        &CancelToken::new(),
    );
    assert_eq!(result.status, RunStatus::Done);
    let records = recorder.records();
    assert_eq!(records.len(), 2);
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record.step_index, index);
        assert_eq!(record.request_id, "r1");
        assert_eq!(record.tier, Tier::Reflex);
        assert_eq!(record.rung, Rung::Keyboard);
    }
    // Upstream observation plus the engine's re-observation before delivery.
    assert!(records[0].clocks.observation_us.unwrap() >= 111);
    assert!(records
        .iter()
        .all(|record| record.clocks.dispatch_us.is_some()));
}

#[test]
fn every_plan_feedback_and_slot_rendering_are_visible() {
    let world = Arc::new(FixtureWorld::new());
    let executor = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let plan = |action, expect, risk| PlanStep {
        action,
        slots: BTreeMap::new(),
        expect,
        risk,
        via: None,
        check: None,
    };
    let (out, feedback) = executor.run_plan_step(
        &plan(
            StepAction::Press("cmd+k".into()),
            Some("focused(id=search)".into()),
            None,
        ),
        &context(),
        0,
        &CancelToken::new(),
    );
    assert_eq!(feedback, Feedback::Ok);
    assert_eq!(out.status, StepStatus::Done);

    let world = Arc::new(FixtureWorld::new());
    let dry = build(
        world.clone(),
        ExecMode::DryRun,
        Arc::new(EventChecker::new(world)),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    assert_eq!(
        dry.run_plan_step(
            &plan(StepAction::Press("cmd+k".into()), None, None),
            &context(),
            0,
            &CancelToken::new()
        )
        .1,
        Feedback::NotRun
    );

    let no = build(
        Arc::new(FixtureWorld::new()),
        ExecMode::Background,
        Arc::new(EventChecker::new(Arc::new(FixtureWorld::new()))),
        Arc::new(AutoConfirmer::no()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    assert_eq!(
        no.run_plan_step(
            &plan(
                StepAction::Press("return".into()),
                None,
                Some("send".into())
            ),
            &context(),
            0,
            &CancelToken::new()
        )
        .1,
        Feedback::NotConfirmed
    );

    let world = Arc::new(FixtureWorld::new());
    let failing = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world)),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    assert!(
        matches!(failing.run_plan_step(&plan(StepAction::Press("cmd+k".into()), Some("focused(id=never)".into()), None), &context(), 0, &CancelToken::new()).1, Feedback::CheckFailed(message) if !message.is_empty())
    );

    let world = Arc::new(FixtureWorld::new());
    let kill = Arc::new(ManualKillSwitch::new());
    kill.request_stop();
    let stopped = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world)),
        Arc::new(AutoConfirmer::yes()),
        kill,
        Arc::new(MemoryRecorder::new()),
    );
    assert_eq!(
        stopped
            .run_plan_step(
                &plan(StepAction::Press("cmd+k".into()), None, None),
                &context(),
                0,
                &CancelToken::new()
            )
            .1,
        Feedback::Stop
    );

    let world = Arc::new(FixtureWorld::new());
    let render = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let plan = PlanStep {
        action: StepAction::Type("{text}".into()),
        slots: BTreeMap::from([("text".into(), "yo".into())]),
        expect: None,
        risk: None,
        via: None,
        check: None,
    };
    render.run_plan_step(&plan, &context(), 0, &CancelToken::new());
    assert_eq!(world.model().search(), "yo");
}

#[test]
fn fatal_validation_issue_prevents_delivery() {
    let world = Arc::new(FixtureWorld::new());
    let mut routine = link_routine();
    routine.routes = vec![Route::Ui {
        steps: vec![Step::new(StepAction::Press("hyper+x".into()))],
    }];
    let executor = build(
        world.clone(),
        ExecMode::Background,
        Arc::new(EventChecker::new(world.clone())),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
        Arc::new(MemoryRecorder::new()),
    );
    let result = executor.run_routine(&routine, &entity_slots(), &context(), &CancelToken::new());
    assert!(matches!(
        result.status,
        RunStatus::Failed(ExecError::InvalidRoutine(_))
    ));
    assert!(world.action_log().is_empty());
}
