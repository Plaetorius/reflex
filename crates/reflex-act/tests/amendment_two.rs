//! Tests for amendment 2 in the executor: goals and skipped steps, route
//! choice by time-to-done, the request record, PREPARE and release, and
//! the dialog context handed to the gate.
//!
//! Everything runs on the in-memory fixture world, or on small fakes in
//! this file. PREPARE is tested on a fake `AppControl`: the fixture world
//! has no notion of an app process that runs, hides or quits.

use fixture_app::{ids, FixtureWorld, APP_ID, ARG_TEXT, ARG_USER_ID, SEND_MESSAGE_CALL};
use reflex_act::{
    AppControl, AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder,
    Preparation, PrepareFor, Prepared, RunContext, RunStatus, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn context() -> RunContext {
    RunContext::new("r1", "amendment two", Tier::Reflex).with_app("fixture")
}

fn exec_with(
    world: &Arc<FixtureWorld>,
    source: Arc<dyn AxSource>,
    gate: Arc<dyn SafetyGate>,
    mode: ExecMode,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
) -> Executor {
    Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        gate,
        confirmer,
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder)
    .config(ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    })
    .build()
}

struct Rig {
    world: Arc<FixtureWorld>,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
    exec: Executor,
}

fn rig(mode: ExecMode) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let confirmer = Arc::new(AutoConfirmer::yes());
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = exec_with(
        &world,
        world.clone(),
        Arc::new(WordGate::new()),
        mode,
        confirmer.clone(),
        recorder.clone(),
    );
    Rig {
        world,
        confirmer,
        recorder,
        exec,
    }
}

fn routine(routes: Vec<Route>, goal: Option<&str>) -> Routine {
    Routine {
        id: "fixture.test".into(),
        triggers: vec!["do the test".into()],
        negatives: vec![],
        opposites: vec![],
        slots: BTreeMap::new(),
        goal: goal.map(str::to_owned),
        verb: None,
        reversible: true,
        routes,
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

fn ui(steps: Vec<Step>) -> Route {
    Route::Ui { steps }
}

fn run(rig: &Rig, r: &Routine) -> reflex_act::RunOutcome {
    rig.exec
        .run_routine(r, &SlotValues::new(), &context(), &CancelToken::new())
}

fn press(key: &str, expect: &str) -> Step {
    Step::new(StepAction::Press(key.into())).expecting(expect)
}

fn type_in_search(text: &str) -> Step {
    Step::new(StepAction::Type(text.into())).expecting(&format!(r#"value(id=search) == "{text}""#))
}

fn proven(ms: u64) -> RouteStats {
    RouteStats {
        runs: 3,
        ok: 3,
        done_p50_ms: Some(ms),
    }
}

// ----- 1. Goals, not recipes -----

#[test]
fn a_goal_that_already_holds_does_nothing_and_skips_every_step() {
    let rig = rig(ExecMode::Background);
    // The fixture starts with the search field focused.
    let r = routine(
        vec![ui(vec![
            press("tab", "!(focused(id=search))"),
            press("cmd+k", "focused(id=search)"),
        ])],
        Some("focused(id=search)"),
    );
    let out = run(&rig, &r);

    assert_eq!(out.status, RunStatus::Done);
    assert_eq!(out.steps.len(), 2);
    assert!(out.steps.iter().all(|s| s.status == StepStatus::Skipped
        && s.record.skipped
        && s.record.gate.is_none()
        && s.deliveries == 0));
    assert!(rig.world.action_log().is_empty(), "nothing delivered");
    assert_eq!(rig.confirmer.calls(), 0);
    let req = &rig.recorder.requests()[0];
    assert!(req.ok);
    assert_eq!((req.steps_run, req.steps_skipped), (0, 2));
    assert_eq!(req.first_action_unix_ms, None);
    assert!(req.done_unix_ms.is_some());
}

#[test]
fn a_step_already_satisfied_is_skipped_and_the_rest_run_gated() {
    let rig = rig(ExecMode::Background);
    let r = routine(
        vec![ui(vec![
            press("cmd+k", "focused(id=search)"),
            type_in_search("Maria"),
        ])],
        Some(r#"value(id=search) == "Maria""#),
    );
    let out = run(&rig, &r);

    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.steps[0].status, StepStatus::Skipped);
    assert!(out.steps[0].record.skipped && out.steps[0].record.gate.is_none());
    assert_eq!(out.steps[1].status, StepStatus::Done);
    assert!(!out.steps[1].record.skipped && out.steps[1].record.gate.is_some());
    assert_eq!(rig.world.action_log().len(), 1, "only the typing ran");
    let req = &rig.recorder.requests()[0];
    assert_eq!((req.steps_run, req.steps_skipped), (1, 1));
    let records = rig.recorder.records();
    assert_eq!(records.len(), 2);
    assert!(records[0].skipped && !records[1].skipped);
}

#[test]
fn a_step_with_a_risk_label_is_never_skipped() {
    let rig = rig(ExecMode::Background);
    let step = press("cmd+k", "focused(id=search)").with_risk("send");
    let mut r = routine(vec![ui(vec![step])], None);
    r.reversible = false;
    let out = run(&rig, &r);
    assert!(!out.steps.is_empty(), "{:?}", out.status);
    assert_eq!(out.steps[0].status, StepStatus::Done);
    assert!(out.steps[0].record.gate.is_some());
    assert_eq!(rig.world.action_log().len(), 1);
}

#[test]
fn a_step_without_a_predicate_check_is_never_skipped() {
    let rig = rig(ExecMode::Background);
    let step = Step::new(StepAction::Press("cmd+k".into()));
    let out = run(
        &rig,
        &routine(vec![ui(vec![step])], Some("focused(id=search)")),
    );
    // The goal holds up front, so nothing runs at all ...
    assert!(rig.world.action_log().is_empty());
    assert_eq!(out.steps[0].status, StepStatus::Skipped);
    // ... but without a goal, the unchecked step runs.
    let rig = rig_fresh();
    let step = Step::new(StepAction::Press("cmd+k".into()));
    let out = run(&rig, &routine(vec![ui(vec![step])], None));
    assert_eq!(out.steps[0].status, StepStatus::Done);
    assert_eq!(rig.world.action_log().len(), 1);
}

fn rig_fresh() -> Rig {
    rig(ExecMode::Background)
}

#[test]
fn a_goal_that_does_not_hold_after_the_steps_is_a_failed_run() {
    let rig = rig(ExecMode::Background);
    let r = routine(
        vec![ui(vec![type_in_search("Maria")])],
        Some(r#"window.title contains "Nobody""#),
    );
    let out = run(&rig, &r);
    assert!(
        matches!(out.status, RunStatus::GoalNotReached { .. }),
        "{:?}",
        out.status
    );
    assert_eq!(
        out.steps[0].status,
        StepStatus::Done,
        "the step check passed"
    );
    assert!(out.escalate && out.demote);
    let result = out.route_result.clone().expect("route result");
    assert!(!result.ok);
    assert_eq!(result.time_to_done_ms, None);
    let req = &rig.recorder.requests()[0];
    assert!(!req.ok);
    assert_eq!(req.done_unix_ms, None);
    assert!(req.first_action_unix_ms.is_some());
}

// ----- 2. Route choice by time-to-done -----

fn api_and_link() -> Routine {
    routine(
        vec![
            Route::Api {
                call: SEND_MESSAGE_CALL.into(),
                args: BTreeMap::from([
                    (ARG_USER_ID.into(), "U3".into()),
                    (ARG_TEXT.into(), "hello".into()),
                ]),
                expect: Some(r#"exists(role=Row, title="hello")"#.into()),
                risk: None,
            },
            Route::Link {
                open: "reflexfixture://user?id=U3".into(),
                expect: Some("window.title contains Maria".into()),
                then: vec![],
            },
        ],
        None,
    )
}

#[test]
fn without_proven_routes_the_ladder_order_stands() {
    let rig = rig(ExecMode::Background);
    let out = run(&rig, &api_and_link());
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.route.unwrap().index, 0, "api first");
    assert_eq!(out.route_result.unwrap().key, "api#0");
}

#[test]
fn the_fastest_proven_route_is_tried_first() {
    let rig = rig(ExecMode::Background);
    let mut r = api_and_link();
    r.stats.routes.insert("link#0".into(), proven(40));
    let out = run(&rig, &r);
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.route.unwrap().index, 1, "the proven link route");
    assert!(
        rig.world.sent_messages().is_empty(),
        "the api was not called"
    );
    let result = out.route_result.clone().unwrap();
    assert_eq!(result.key, "link#0");
    assert!(result.ok);
    assert!(result.time_to_done_ms.is_some());
    assert_eq!(rig.recorder.requests()[0].route.as_deref(), Some("link#0"));
}

#[test]
fn a_proven_route_that_does_not_exist_still_falls_through() {
    let rig = rig(ExecMode::Background);
    let mut r = routine(
        vec![
            Route::Link {
                open: "reflexfixture://user?id=U3".into(),
                expect: Some("window.title contains Maria".into()),
                then: vec![],
            },
            Route::Api {
                call: "fixture.no_such_call".into(),
                args: BTreeMap::new(),
                expect: None,
                risk: None,
            },
        ],
        None,
    );
    r.stats.routes.insert("api#0".into(), proven(5));
    let out = run(&rig, &r);
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(
        out.skipped[0].index, 1,
        "the proven api route was tried first"
    );
    assert_eq!(out.route.unwrap().index, 0);
    assert_eq!(out.route_result.unwrap().key, "link#0");
}

#[test]
fn dry_run_reports_no_route_result() {
    let rig = rig(ExecMode::DryRun);
    let out = run(&rig, &api_and_link());
    assert_eq!(out.status, RunStatus::DryRun);
    assert_eq!(out.route_result, None);
}

// ----- 3. The request record -----

#[test]
fn the_request_record_counts_from_the_end_of_the_request() {
    let rig = rig(ExecMode::Background);
    let end = now_unix_ms() - 1_000;
    let r = routine(
        vec![ui(vec![type_in_search("Maria")])],
        Some(r#"value(id=search) == "Maria""#),
    );
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &context().with_request_end(end),
        &CancelToken::new(),
    );
    assert_eq!(out.status, RunStatus::Done);
    let req = rig.recorder.requests()[0].clone();
    assert_eq!(out.request.as_ref(), Some(&req));
    assert_eq!(req.request_end_unix_ms, end);
    let first = req.time_to_first_action_ms().unwrap();
    let done = req.time_to_done_ms().unwrap();
    assert!(first >= 1_000, "{first}");
    assert!(done >= first, "{done} < {first}");
    assert_eq!(req.route.as_deref(), Some("ui#0"));
    assert_eq!(
        (req.steps_run, req.steps_skipped, req.confirmations),
        (1, 0, 0)
    );
    assert!(req.ok);
    assert_eq!(out.route_result.unwrap().time_to_done_ms, Some(done));
}

#[test]
fn the_plan_path_ends_with_one_request_record() {
    let rig = rig(ExecMode::Background);
    let ctx = context().with_request_end(now_unix_ms() - 500);
    let plan = |action: StepAction, expect: &str| PlanStep {
        action,
        slots: BTreeMap::new(),
        expect: Some(expect.into()),
        risk: None,
        via: None,
        check: None,
    };
    let steps: Vec<_> = [
        plan(StepAction::Press("cmd+k".into()), "focused(id=search)"),
        plan(
            StepAction::Type("Wei".into()),
            r#"value(id=search) == "Wei""#,
        ),
    ]
    .iter()
    .enumerate()
    .map(|(i, p)| rig.exec.run_plan_step(p, &ctx, i, &CancelToken::new()).0)
    .collect();
    let goal: Predicate = r#"value(id=search) == "Wei""#.parse().unwrap();
    let req = rig
        .exec
        .finish_plan(&ctx, &steps, Some(&goal), &CancelToken::new());
    assert!(req.ok);
    assert_eq!(req.steps_run, 2, "plan steps are never skipped");
    assert!(req.time_to_first_action_ms().unwrap() >= 500);
    assert!(req.time_to_done_ms().unwrap() >= req.time_to_first_action_ms().unwrap());
    assert_eq!(rig.recorder.requests(), vec![req]);
}

// ----- 5. PREPARE -----

#[derive(Default)]
struct FakeApps {
    running: Mutex<Vec<String>>,
    launched: Mutex<Vec<String>>,
    quit: Mutex<Vec<String>>,
}

impl FakeApps {
    fn running(apps: &[&str]) -> Arc<FakeApps> {
        let f = FakeApps::default();
        *f.running.lock().unwrap() = apps.iter().map(|a| a.to_string()).collect();
        Arc::new(f)
    }
}

impl AppControl for FakeApps {
    fn is_running(&self, app: &AppId) -> Result<bool, ActError> {
        Ok(self.running.lock().unwrap().contains(&app.to_string()))
    }
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.launched.lock().unwrap().push(app.to_string());
        self.running.lock().unwrap().push(app.to_string());
        Ok(())
    }
    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        self.quit.lock().unwrap().push(app.to_string());
        Ok(())
    }
}

/// Panics on any input: PREPARE must never deliver an action.
struct NoInput;

impl InputSink for NoInput {
    fn perform(&self, _: Option<&AppId>, a: &StepAction, _: bool) -> Result<(), ActError> {
        panic!("PREPARE delivered {a:?}")
    }
}

struct PrepRig {
    apps: Arc<FakeApps>,
    confirmer: Arc<AutoConfirmer>,
    recorder: Arc<MemoryRecorder>,
    kill: Arc<ManualKillSwitch>,
    exec: Executor,
}

fn prep_rig(mode: ExecMode, apps: Arc<FakeApps>) -> PrepRig {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world;
    let confirmer = Arc::new(AutoConfirmer::yes());
    let recorder = Arc::new(MemoryRecorder::new());
    let kill = Arc::new(ManualKillSwitch::new());
    let exec = Executor::builder(
        Arc::new(NoInput),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        kill.clone(),
    )
    .mode(mode)
    .recorder(recorder.clone())
    .apps(apps.clone())
    .build();
    PrepRig {
        apps,
        confirmer,
        recorder,
        kill,
        exec,
    }
}

fn app(name: &str) -> AppId {
    AppId::from(name)
}

fn just(app: &AppId) -> PrepareFor<'_> {
    PrepareFor {
        app,
        routine: None,
        frame: None,
    }
}

#[test]
fn prepare_launches_hidden_and_release_quits_only_unused_apps_it_launched() {
    let r = prep_rig(ExecMode::Background, FakeApps::running(&["mail"]));
    let mut prep = Preparation::new(context());
    let (fixture, mail, notes) = (app("fixture"), app("mail"), app("notes"));

    assert_eq!(
        r.exec.prepare(&mut prep, just(&fixture)),
        Ok(Prepared::Launched)
    );
    assert_eq!(
        r.exec.prepare(&mut prep, just(&mail)),
        Ok(Prepared::AlreadyRunning)
    );
    assert_eq!(
        r.exec.prepare(&mut prep, just(&notes)),
        Ok(Prepared::Launched)
    );
    assert_eq!(
        r.exec.prepare(&mut prep, just(&notes)),
        Ok(Prepared::AlreadyPrepared)
    );
    assert_eq!(prep.launched(), &[fixture.clone(), notes.clone()]);
    assert_eq!(prep.running_before(), std::slice::from_ref(&mail));

    prep.mark_used(&fixture);
    prep.mark_used(&mail);
    let quit = r.exec.release(prep);
    assert_eq!(quit, vec![notes]);
    assert_eq!(*r.apps.quit.lock().unwrap(), vec!["notes".to_owned()]);
    assert_eq!(*r.apps.launched.lock().unwrap(), vec!["fixture", "notes"]);
    assert_eq!(r.confirmer.calls(), 0, "no gate, no confirmation");

    // Two launches and one quit are logged, as background work.
    let records = r.recorder.records();
    assert_eq!(records.len(), 3);
    assert!(records
        .iter()
        .all(|x| x.mode == ExecMode::Background && x.ok));
    assert_eq!(records[0].action, StepAction::Launch("fixture".into()));
    assert_eq!(records[2].action, StepAction::Quit("notes".into()));
}

#[test]
fn an_app_running_before_the_utterance_is_never_quit_even_if_unused() {
    let r = prep_rig(ExecMode::Background, FakeApps::running(&["mail"]));
    let mut prep = Preparation::new(context());
    r.exec.prepare(&mut prep, just(&app("mail"))).unwrap();
    assert!(r.exec.release(prep).is_empty());
    assert!(r.apps.quit.lock().unwrap().is_empty());
}

#[test]
fn prepare_is_refused_for_an_irreversible_routine_or_frame() {
    let r = prep_rig(ExecMode::Background, FakeApps::running(&[]));
    let mut prep = Preparation::new(context());
    let fixture = app("fixture");
    let mut send = routine(vec![], None);
    send.reversible = false;
    let refused = r.exec.prepare(
        &mut prep,
        PrepareFor {
            app: &fixture,
            routine: Some(&send),
            frame: None,
        },
    );
    assert!(
        matches!(refused, Err(ExecError::PrepareRefused(_))),
        "{refused:?}"
    );

    let frame = VerbFrame {
        verb: "send".into(),
        aliases: vec![],
        objects: vec![ObjectType::Message],
        required_slots: vec![],
        risk: RiskClass::Irreversible,
    };
    let refused = r.exec.prepare(
        &mut prep,
        PrepareFor {
            app: &fixture,
            routine: None,
            frame: Some(&frame),
        },
    );
    assert!(
        matches!(refused, Err(ExecError::PrepareRefused(_))),
        "{refused:?}"
    );
    assert!(r.apps.launched.lock().unwrap().is_empty());
    assert!(prep.launched().is_empty());
}

#[test]
fn prepare_does_nothing_in_dry_run_after_a_stop_or_without_app_control() {
    let r = prep_rig(ExecMode::DryRun, FakeApps::running(&[]));
    let mut prep = Preparation::new(context());
    assert_eq!(
        r.exec.prepare(&mut prep, just(&app("fixture"))),
        Ok(Prepared::DryRun)
    );
    assert!(r.apps.launched.lock().unwrap().is_empty());
    assert!(r.recorder.is_empty());

    let r = prep_rig(ExecMode::Background, FakeApps::running(&[]));
    r.kill.request_stop();
    let stopped = r.exec.prepare(&mut prep, just(&app("fixture")));
    assert_eq!(stopped, Err(ExecError::Act(ActError::Stopped)));
    assert!(r.apps.launched.lock().unwrap().is_empty());

    let world = Arc::new(FixtureWorld::new());
    let bare = exec_with(
        &world,
        world.clone(),
        Arc::new(WordGate::new()),
        ExecMode::Background,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(MemoryRecorder::new()),
    );
    let none = bare.prepare(&mut prep, just(&app("fixture")));
    assert!(matches!(
        none,
        Err(ExecError::Act(ActError::Unsupported(_)))
    ));
}

// ----- 6. The dialog around the target, for the gate -----

#[derive(Default)]
struct RecordingGate {
    inner: WordGate,
    inputs: Mutex<Vec<GateInput>>,
}

impl SafetyGate for RecordingGate {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.inputs.lock().unwrap().push(input.clone());
        self.inner.assess(input)
    }
}

/// The world's snapshot after `edit`; no snapshot at all without one.
struct EditedSource {
    world: Arc<FixtureWorld>,
    edit: Option<fn(&mut AxTree)>,
}

impl AxSource for EditedSource {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let edit = self
            .edit
            .ok_or_else(|| AxError::Platform("snapshot unavailable".into()))?;
        let mut tree = self.world.snapshot(app)?;
        edit(&mut tree);
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

fn mute_titled_ok(tree: &mut AxTree) {
    fn go(n: &mut AxNode) {
        if n.identifier.as_deref() == Some(ids::MUTE) {
            n.title = Some("OK".into());
        }
        n.children.iter_mut().for_each(go);
    }
    go(&mut tree.root);
}

fn in_a_delete_dialog(tree: &mut AxTree) {
    mute_titled_ok(tree);
    let window = &mut tree.root.children[0];
    window.subrole = Some("AXSystemDialog".into());
    let mut text = AxNode::new("StaticText");
    text.value = Some("Delete all messages permanently?".into());
    // Appended last, so the paths of the other nodes do not move.
    window.children.push(text);
}

fn gate_on(edit: Option<fn(&mut AxTree)>, target: Selector) -> (GateInput, GateDecision) {
    let world = Arc::new(FixtureWorld::new());
    let gate = Arc::new(RecordingGate::default());
    let source = Arc::new(EditedSource {
        world: world.clone(),
        edit,
    });
    let exec = exec_with(
        &world,
        source,
        gate.clone(),
        ExecMode::DryRun,
        Arc::new(AutoConfirmer::yes()),
        Arc::new(MemoryRecorder::new()),
    );
    let out = exec.run_step(
        &Step::new(StepAction::AxPress(target)),
        &SlotValues::new(),
        &context(),
        0,
        &CancelToken::new(),
    );
    let input = gate.inputs.lock().unwrap()[0].clone();
    (input, out.record.gate.unwrap())
}

#[test]
fn context_is_empty_when_the_tree_was_read_and_no_dialog_encloses_the_target() {
    fn in_a_standard_window(tree: &mut AxTree) {
        mute_titled_ok(tree);
        tree.root.children[0].subrole = Some("AXStandardWindow".into());
    }
    let (input, decision) = gate_on(Some(in_a_standard_window), Selector::id(ids::MUTE));
    assert_eq!(input.target_label.as_deref(), Some("OK"));
    assert_eq!(input.context.as_deref(), Some(""));
    assert_eq!(decision.verdict, Verdict::Allow, "{:?}", decision.reasons);
}

#[test]
fn context_holds_the_dialog_text_around_the_target() {
    let (input, decision) = gate_on(Some(in_a_delete_dialog), Selector::id(ids::MUTE));
    let context = input.context.unwrap();
    assert!(context.starts_with("Fixture"), "{context}");
    assert!(
        context.contains("Delete all messages permanently?"),
        "{context}"
    );
    assert_eq!(decision.verdict, Verdict::Confirm);
    assert!(
        decision.reasons.iter().any(|r| r.starts_with("context:")),
        "{:?}",
        decision.reasons
    );
}

#[test]
fn context_is_unknown_when_the_window_could_not_be_read() {
    let (input, decision) = gate_on(
        None,
        Selector {
            title: Some("OK".into()),
            ..Selector::default()
        },
    );
    assert_eq!(input.context, None);
    assert_eq!(decision.verdict, Verdict::Confirm, "{:?}", decision.reasons);
}

#[test]
fn context_never_holds_secure_text_and_is_not_cut() {
    fn long_dialog(tree: &mut AxTree) {
        in_a_delete_dialog(tree);
        let window = &mut tree.root.children[0];
        let mut secret = AxNode::new("StaticText");
        secret.secure = true;
        secret.value = Some("zq-secret-xv".into());
        window.children.push(secret);
        let mut long = AxNode::new("StaticText");
        long.value = Some("x".repeat(2_000));
        window.children.push(long);
    }
    let (input, _) = gate_on(Some(long_dialog), Selector::id(ids::MUTE));
    let context = input.context.unwrap();
    assert!(!context.contains("zq-secret-xv"));
    // Not cut: every word of the dialog reaches the gate.
    assert!(context.chars().count() > 2_000);
}
