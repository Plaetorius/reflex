//! Runs a small hard-coded routine against the headless fixture in dry run
//! and prints one record per step.
//!
//! `cargo run -p reflex-act --example fixture_demo`
//!
//! Pass `background` as the first argument to act on the headless fixture
//! instead (still in memory: no real app, no permission needed).

use fixture_app::FixtureWorld;
use reflex_act::{AutoConfirmer, Executor, ManualKillSwitch, MemoryRecorder, RunContext};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::{
    AxSource, CancelToken, ExecMode, InputSink, Route, Routine, SlotType, SlotValue, SlotValues,
    Source, SpeedMode, Step, StepAction, Tier, ValidFor,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn routine() -> Routine {
    let step = |action: StepAction, expect: &str| Step::new(action).expecting(expect);
    let slot = |ty| reflex_types::SlotSpec {
        ty,
        app: None,
        resolve: Default::default(),
        missing: Default::default(),
    };
    Routine {
        id: "fixture.message".into(),
        triggers: vec!["message {person} {text}".into()],
        negatives: vec!["read messages from {person}".into()],
        opposites: vec!["delete messages to {person}".into()],
        slots: BTreeMap::from([
            ("person".to_owned(), slot(SlotType::Contact)),
            ("text".to_owned(), slot(SlotType::String)),
        ]),
        reversible: false,
        goal: None,
        verb: None,
        routes: vec![Route::Ui {
            steps: vec![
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
                step(
                    StepAction::Press("return".into()),
                    r#"exists(role=Row, title="{text}")"#,
                )
                .with_risk("send"),
            ],
        }],
        stats: Default::default(),
        valid_for: Some(ValidFor {
            app: "fixture".into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Default::default(),
        thresholds: Default::default(),
        promotion: Default::default(),
    }
}

fn main() {
    let live = std::env::args().nth(1).as_deref() == Some("background");
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let sink: Arc<dyn InputSink> = world.clone();
    let recorder = Arc::new(MemoryRecorder::new());
    let exec = Executor::builder(
        sink,
        source.clone(),
        Arc::new(EventChecker::new(source)),
        Arc::new(WordGate::new()),
        Arc::new(AutoConfirmer::yes()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(if live {
        ExecMode::Background
    } else {
        ExecMode::DryRun
    })
    .speed(SpeedMode::Fast)
    .recorder(recorder.clone())
    .build();

    let slots: SlotValues = BTreeMap::from([
        ("person".to_owned(), SlotValue::Text("Maria Garcia".into())),
        ("text".to_owned(), SlotValue::Text("hello".into())),
    ]);
    let ctx = RunContext::new("demo-1", "message Maria Garcia hello", Tier::Reflex);
    let outcome = exec.run_routine(&routine(), &slots, &ctx, &CancelToken::new());

    println!("mode: {:?}", exec.mode());
    println!(
        "status: {:?}, route: {:?}, elapsed: {:?}",
        outcome.status, outcome.route, outcome.elapsed
    );
    for r in recorder.records() {
        let gate = r.gate.as_ref().map(|g| (g.verdict, g.reasons.clone()));
        println!(
            "#{} {:?} gate={:?} ok={} dispatch_us={:?} app_response_us={:?} check={:?}",
            r.step_index,
            r.action,
            gate,
            r.ok,
            r.clocks.dispatch_us,
            r.clocks.app_response_us,
            r.check.as_ref().map(|c| (c.kind, c.passed))
        );
    }
    println!("transcript of Maria: {:?}", world.transcript_of("U3"));
}
