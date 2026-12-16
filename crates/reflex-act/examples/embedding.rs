//! How the menu-bar app embeds the executor: one typed request, end to end,
//! against the headless fixture world (no real app, no permission).
//!
//! `cargo run -p reflex-act --example embedding`
//!
//! 1. A routine is loaded into a store (in-memory SQLite here; the app
//!    loads the user's YAML folder).
//! 2. The matcher commits to a routine id with slots and a route order;
//!    this example stands in for it. `Executor::run_committed` runs it and
//!    returns the outcome with its `RequestRecord`.
//! 3. A miss goes to tier 3: each `PlanStep` runs with
//!    `Executor::run_plan_step`, and `Executor::finish_plan` returns the
//!    `RequestRecord`.
//!
//! The confirmer is the app's own trait object: here it prints the prompt
//! with its countdown and answers yes.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{Executor, ManualKillSwitch, MemoryRecorder, RunContext};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_store::SqliteStore;
use reflex_types::{
    AxSource, CancelToken, Confirmer, ExecMode, GateDecision, InputSink, PlanStep, Route, Routine,
    RoutineId, SlotSpec, SlotType, SlotValue, SlotValues, Source, SpeedMode, Step, StepAction,
    Store, Tier, ValidFor,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The app's confirmation prompt. A real one shows the sentence and a
/// countdown and blocks until the user answers; a countdown that runs out
/// is a no.
struct PromptConfirmer;

impl Confirmer for PromptConfirmer {
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool {
        println!(
            "CONFIRM ({} ms): {description} [{}]",
            decision.countdown_ms,
            decision.reasons.join(", ")
        );
        true
    }
}

fn search_routine() -> Routine {
    Routine {
        id: "fixture.search".into(),
        triggers: vec!["search for {name}".into()],
        negatives: vec![],
        opposites: vec![],
        slots: BTreeMap::from([("name".into(), SlotSpec::new(SlotType::String))]),
        goal: Some(r#"value(id=search) == "{name}""#.into()),
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![
                Step::new(StepAction::Press("cmd+k".into())).expecting("focused(id=search)"),
                Step::new(StepAction::Type("{name}".into()))
                    .expecting(r#"value(id=search) == "{name}""#),
            ],
        }],
        stats: Default::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: reflex_types::Status::Active,
        thresholds: Default::default(),
        promotion: Default::default(),
    }
}

fn main() {
    // The app builds one executor at start. Background mode acts inside the
    // target app; `ExecMode::DryRun` is the default.
    let world = Arc::new(FixtureWorld::new());
    let sink: Arc<dyn InputSink> = world.clone();
    let source: Arc<dyn AxSource> = world.clone();
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = Executor::builder(
        sink,
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(PromptConfirmer),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::Background)
    .speed(SpeedMode::Fast)
    .recorder(recorder.clone())
    .build();

    let store = SqliteStore::open_in_memory().expect("store");
    store.put_routine(&search_routine()).expect("routine");

    // A typed request; the request ends when the user presses return.
    let typed = "search for Maria";
    let request_end = reflex_types::now_unix_ms();

    // Tier 1 hit: the matcher's committed decision.
    let slots: SlotValues = BTreeMap::from([("name".into(), SlotValue::Text("Maria".into()))]);
    let ctx = RunContext::new("req-1", typed, Tier::Reflex)
        .with_request_end(request_end)
        .with_route_order(vec![0]);
    let out = exec
        .run_committed(
            &store,
            &RoutineId::from("fixture.search"),
            &slots,
            &ctx,
            &CancelToken::new(),
        )
        .expect("the routine is in the store");
    println!("tier 1: {:?}", out.status);
    println!("tier 1 request: {:?}", out.request);

    // Tier 3: a plan streamed by the planner, step by step.
    let ctx = RunContext::new("req-2", "mute the conversation", Tier::Plan)
        .with_app(APP_ID)
        .with_request_end(reflex_types::now_unix_ms());
    let plan = [PlanStep {
        action: StepAction::AxPress(reflex_types::Selector::id(ids::MUTE)),
        slots: BTreeMap::new(),
        expect: Some("exists(id=mute)".into()),
        risk: None,
        via: None,
        check: None,
    }];
    let cancel = CancelToken::new();
    let mut outcomes = Vec::new();
    for (i, step) in plan.iter().enumerate() {
        let (outcome, feedback) = exec.run_plan_step(step, &ctx, i, &cancel);
        println!(
            "tier 3 step {i}: {:?} -> feedback {feedback:?}",
            outcome.status
        );
        outcomes.push(outcome);
    }
    let request = exec.finish_plan(&ctx, &outcomes, None, &cancel);
    println!("tier 3 request: {request:?}");
    println!("records sent: {}", recorder.len());
}
