//! The MVP configuration (D30): pixel clicks off, menu commands through
//! accessibility, URL opens aimed at the named app, routines without a
//! goal, the caller's route order, and the committed-decision entry point.
//! On the in-memory fixture world.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, ExecError, Executor, ManualKillSwitch, MemoryRecorder, RunContext,
    RunStatus, StepStatus, MENU_SEPARATOR,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_store::SqliteStore;
use reflex_types::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// The world's snapshot with a menu bar appended to the application.
struct WithMenu {
    world: Arc<FixtureWorld>,
}

fn menu_item(title: &str) -> AxNode {
    let mut n = AxNode::new("MenuItem");
    n.title = Some(title.into());
    n
}

fn menu_bar() -> AxNode {
    let mut bar = AxNode::new("MenuBar");
    for (title, items) in [
        ("Apple", vec![]),
        ("File", vec!["New Note", "Delete Note"]),
        ("Edit", vec!["Search"]),
    ] {
        let mut item = AxNode::new("MenuBarItem");
        item.title = Some(title.into());
        let mut menu = AxNode::new("Menu");
        menu.children = items.into_iter().map(menu_item).collect();
        item.children.push(menu);
        bar.children.push(item);
    }
    bar
}

impl AxSource for WithMenu {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.world.snapshot(app)?;
        tree.root.children.push(menu_bar());
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<std::sync::mpsc::Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    gate: Arc<RecordingGate>,
    recorder: Arc<MemoryRecorder>,
    exec: Executor,
}

fn rig_with(mode: ExecMode, menu: bool, config: ExecConfig) -> Rig {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = if menu {
        Arc::new(WithMenu {
            world: world.clone(),
        })
    } else {
        world.clone()
    };
    let gate = Arc::new(RecordingGate::default());
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        gate.clone(),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(mode)
    .speed(SpeedMode::Fast)
    .recorder(recorder.clone())
    .config(config)
    .build();
    Rig {
        world,
        gate,
        recorder,
        exec,
    }
}

fn quick() -> ExecConfig {
    ExecConfig {
        check_timeout: Duration::from_millis(200),
        ..ExecConfig::default()
    }
}

fn rig(mode: ExecMode) -> Rig {
    rig_with(mode, false, quick())
}

fn routine(routes: Vec<Route>, goal: Option<&str>) -> Routine {
    Routine {
        id: "fixture.mvp".into(),
        triggers: vec!["do the mvp test".into()],
        negatives: vec![],
        opposites: vec![],
        slots: Default::default(),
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

fn ctx() -> RunContext {
    RunContext::new("m1", "mvp", Tier::Reflex).with_app("fixture")
}

fn step(action: StepAction, expect: &str) -> Step {
    Step::new(action).expecting(expect)
}

// ----- 1. Pixel clicking off -----

#[test]
fn a_click_is_refused_before_the_gate_by_default() {
    assert!(!ExecConfig::default().allow_click);
    for mode in [ExecMode::DryRun, ExecMode::Background] {
        let rig = rig(mode);
        let out = rig.exec.run_step(
            &Step::new(StepAction::Click(Selector::id(ids::SEND))),
            &SlotValues::new(),
            &ctx(),
            0,
            &CancelToken::new(),
        );
        assert_eq!(out.status, StepStatus::Failed(ExecError::ClickDisabled));
        assert!(rig.gate.inputs.lock().unwrap().is_empty(), "never gated");
        assert!(rig.world.action_log().is_empty(), "nothing delivered");
    }
}

#[test]
fn a_route_that_starts_with_a_click_falls_through_to_the_next() {
    let rig = rig(ExecMode::Background);
    let r = routine(
        vec![
            ui(vec![Step::new(StepAction::Click(Selector::id(
                ids::SEARCH,
            )))]),
            ui(vec![step(
                StepAction::Press("tab".into()),
                "!(focused(id=search))",
            )]),
        ],
        None,
    );
    // The click route first (the ladder would put it last).
    let order = ctx().with_route_order(vec![0, 1]);
    let out = rig
        .exec
        .run_routine(&r, &SlotValues::new(), &order, &CancelToken::new());
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.route.map(|r| r.index), Some(1));
    assert_eq!(out.skipped.len(), 1);
    assert_eq!(rig.world.action_log().len(), 1);
}

// ----- 2. Menu commands -----

#[test]
fn a_menu_command_resolves_to_its_menu_item_and_is_judged_by_its_title() {
    assert_eq!(MENU_SEPARATOR, " > ");
    let rig = rig_with(ExecMode::DryRun, true, quick());
    let run = |label: &str| {
        rig.exec.run_step(
            &Step::new(StepAction::Choose(label.into())),
            &SlotValues::new(),
            &ctx(),
            0,
            &CancelToken::new(),
        )
    };
    let out = run("Edit > Search");
    assert_eq!(out.status, StepStatus::DryRun);
    assert!(!out.unresolved, "{:?}", out.notes);
    let input = rig.gate.inputs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(input.target_label.as_deref(), Some("Search"));
    assert_eq!(input.target_role.as_deref(), Some("MenuItem"));
    assert_eq!(out.record.gate.unwrap().verdict, Verdict::Allow);

    let out = run("File > Delete Note");
    let input = rig.gate.inputs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(input.target_label.as_deref(), Some("Delete Note"));
    assert_eq!(out.record.gate.unwrap().verdict, Verdict::Confirm);

    // A level that is not there resolves to nothing: never another item.
    let out = run("File > Search");
    assert!(out.unresolved, "{:?}", out.notes);
}

// ----- 3. URL open aimed at the app -----

#[test]
fn a_url_goes_to_the_named_app_and_never_to_a_guessed_one() {
    let link = |r: &Rig, c: RunContext| {
        r.exec.run_step(
            &Step::new(StepAction::Open("reflexfixture://user?id=U3".into())),
            &SlotValues::new(),
            &c,
            0,
            &CancelToken::new(),
        )
    };
    let named = rig(ExecMode::Background);
    let _ = link(&named, ctx());
    let log = named.world.action_log();
    assert_eq!(log[0].app.as_ref().map(AppId::as_str), Some("fixture"));

    // No app named: the frontmost app is the target for everything else,
    // but a URL is left to its scheme's handler.
    let guessed = rig(ExecMode::Background);
    let _ = link(&guessed, RunContext::new("m2", "mvp", Tier::Reflex));
    let log = guessed.world.action_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].app, None);
}

// ----- 4. No goal -----

#[test]
fn a_routine_without_a_goal_is_done_when_its_last_check_passes() {
    let rig = rig(ExecMode::Background);
    let r = routine(
        vec![ui(vec![step(
            StepAction::Press("tab".into()),
            "!(focused(id=search))",
        )])],
        None,
    );
    let out = rig.exec.run_routine(
        &r,
        &SlotValues::new(),
        &ctx().with_request_end(1),
        &CancelToken::new(),
    );
    assert_eq!(out.status, RunStatus::Done);
    let req = out.request.expect("request record");
    assert!(req.ok);
    assert!(
        req.done_unix_ms.is_some(),
        "time-to-done ends at the last check"
    );
}

// ----- 5. Route order and the committed-decision entry point -----

fn two_routes() -> Routine {
    routine(
        vec![
            ui(vec![step(
                StepAction::Press("tab".into()),
                "!(focused(id=search))",
            )]),
            ui(vec![step(
                StepAction::AxFocus(Selector::id(ids::PASSWORD)),
                "focused(id=password)",
            )]),
        ],
        None,
    )
}

#[test]
fn the_callers_route_order_is_followed() {
    let rig = rig(ExecMode::Background);
    let out = rig.exec.run_routine(
        &two_routes(),
        &SlotValues::new(),
        &ctx().with_route_order(vec![9, 1, 1, 0]),
        &CancelToken::new(),
    );
    assert_eq!(out.status, RunStatus::Done, "{:?}", out.status);
    assert_eq!(out.route.map(|r| r.index), Some(1));
}

#[test]
fn run_committed_looks_the_routine_up_and_returns_the_request_record() {
    let store = SqliteStore::open_in_memory().expect("store");
    store.put_routine(&two_routes()).expect("put");
    let rig = rig(ExecMode::Background);
    let out = rig
        .exec
        .run_committed(
            &store,
            &RoutineId::from("fixture.mvp"),
            &SlotValues::new(),
            &ctx().with_request_end(reflex_types::now_unix_ms()),
            &CancelToken::new(),
        )
        .expect("known routine");
    assert_eq!(out.status, RunStatus::Done);
    assert_eq!(rig.recorder.requests().len(), 1);
    assert_eq!(out.request.as_ref(), rig.recorder.requests().first());

    let missing = rig.exec.run_committed(
        &store,
        &RoutineId::from("fixture.nothing"),
        &SlotValues::new(),
        &ctx(),
        &CancelToken::new(),
    );
    assert!(matches!(missing, Err(ExecError::UnknownRoutine(_))));
}
