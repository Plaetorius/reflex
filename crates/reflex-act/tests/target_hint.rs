//! The target observer (`ExecutorBuilder::on_target`): which live steps
//! fire it, what the hint holds, that a slow frame read or a slow or
//! panicking callback never holds delivery up, and that no coordinate
//! reaches a record or a trace.
//!
//! Everything runs on the in-memory fixture world and `FakeFrames`.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, ExecutorBuilder, Frame, ManualKillSwitch, MemoryRecorder,
    RunContext, StepStatus, TargetAction, TargetHint, TARGET_FRAME_BOUND,
};
use reflex_ax::{EventChecker, FakeFrames};
use reflex_gate::WordGate;
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Coordinates no fixture text or clock would hold by chance.
const FRAME: Frame = Frame {
    x: 7123.5,
    y: 8231.25,
    w: 9347.75,
    h: 6451.125,
};

fn context() -> RunContext {
    RunContext::new("r1", "target hint", Tier::Reflex).with_app(APP_ID)
}

/// Every action needs a confirmation.
struct ConfirmAll;

impl SafetyGate for ConfirmAll {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["test".into()],
            countdown_ms: 0,
        }
    }
}

struct Rig {
    world: Arc<FixtureWorld>,
    frames: Arc<FakeFrames>,
    recorder: Arc<MemoryRecorder>,
    confirmer: Arc<AutoConfirmer>,
}

fn rig() -> Rig {
    Rig {
        world: Arc::new(FixtureWorld::new()),
        frames: Arc::new(FakeFrames::new()),
        recorder: Arc::new(MemoryRecorder::new()),
        confirmer: Arc::new(AutoConfirmer::yes()),
    }
}

impl Rig {
    fn builder(&self, mode: ExecMode, gate: Arc<dyn SafetyGate>) -> ExecutorBuilder {
        let source: Arc<dyn AxSource> = self.world.clone();
        Executor::builder(
            self.world.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            gate,
            self.confirmer.clone(),
            Arc::new(ManualKillSwitch::new()),
        )
        .mode(mode)
        .speed(SpeedMode::Fast)
        .recorder(self.recorder.clone())
        .frames(self.frames.clone())
        .config(ExecConfig {
            check_timeout: Duration::from_millis(200),
            ..ExecConfig::default()
        })
    }

    /// An executor whose hints arrive on the returned receiver.
    fn observed(
        &self,
        mode: ExecMode,
        gate: Arc<dyn SafetyGate>,
    ) -> (Executor, Receiver<TargetHint>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let exec = self
            .builder(mode, gate)
            .on_target(Arc::new(move |h: &TargetHint| {
                let _ = tx.lock().unwrap().send(h.clone());
            }))
            .build();
        (exec, rx)
    }

    fn path_of(&self, id: &str) -> Vec<usize> {
        self.world
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find_path(&Selector::id(id))
            .unwrap()
    }

    fn node_of(&self, id: &str) -> AxNode {
        self.world
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find(&Selector::id(id))
            .cloned()
            .unwrap()
    }
}

fn step(exec: &Executor, s: &Step) -> reflex_act::StepOutcome {
    exec.run_step(s, &SlotValues::new(), &context(), 0, &CancelToken::new())
}

fn next(rx: &Receiver<TargetHint>) -> TargetHint {
    rx.recv_timeout(Duration::from_secs(2)).expect("a hint")
}

fn none_within(rx: &Receiver<TargetHint>) {
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn a_live_press_hands_over_the_element_and_its_frame() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::MUTE), FRAME);
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    let node = rig.node_of(ids::MUTE);
    assert_eq!(
        next(&rx),
        TargetHint {
            frame: Some(FRAME),
            role: Some(node.role.clone()),
            title: node.title.clone(),
            action: TargetAction::Press,
            secure: false,
        }
    );
    assert!(node.title.is_some());
    none_within(&rx);
}

#[test]
fn typing_hands_over_the_focused_element_and_never_the_text() {
    let rig = rig();
    rig.frames.set_focused(Some(FRAME));
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    // The fixture starts with the search field focused.
    let out = step(
        &exec,
        &Step::new(StepAction::Type("zebra".into())).expecting(r#"value(id=search) == "zebra""#),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    let hint = next(&rx);
    assert_eq!(hint.action, TargetAction::Type);
    assert_eq!(hint.frame, Some(FRAME));
    assert_eq!(hint.role, Some(rig.node_of(ids::SEARCH).role));
    assert!(!format!("{hint:?}").contains("zebra"));
}

#[test]
fn a_secure_field_is_marked_and_its_title_withheld() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::PASSWORD), FRAME);
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let out = step(
        &exec,
        &Step::new(StepAction::AxFocus(Selector::id(ids::PASSWORD))),
    );
    assert!(
        matches!(out.status, StepStatus::Done),
        "{:?} {:?}",
        out.status,
        out.notes
    );
    let hint = next(&rx);
    assert_eq!(hint.action, TargetAction::Focus);
    assert!(hint.secure);
    assert_eq!(hint.title, None);
    assert_eq!(hint.frame, Some(FRAME));
}

#[test]
fn a_dry_run_a_refusal_and_a_no_fire_nothing_and_read_no_frame() {
    let rig = rig();
    // Dry run.
    let (exec, rx) = rig.observed(ExecMode::DryRun, Arc::new(WordGate::new()));
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::DryRun);
    none_within(&rx);
    // Refused before the gate: the element is not there.
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id("no-such"))),
    );
    assert!(matches!(out.status, StepStatus::Failed(_)));
    none_within(&rx);
    // The confirmation said no.
    let no = Rig {
        confirmer: Arc::new(AutoConfirmer::no()),
        ..rig
    };
    let (exec, rx) = no.observed(ExecMode::Background, Arc::new(ConfirmAll));
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::NotConfirmed);
    none_within(&rx);
    assert_eq!(no.frames.reads(), 0);
}

#[test]
fn a_skipped_step_fires_nothing() {
    let rig = rig();
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let routine = Routine {
        id: "fixture.focus".into(),
        triggers: vec!["focus search".into()],
        negatives: vec![],
        opposites: vec![],
        slots: BTreeMap::new(),
        goal: None,
        verb: None,
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![Step::new(StepAction::AxFocus(Selector::id(ids::SEARCH)))
                .expecting("focused(id=search)")],
        }],
        stats: Stats::default(),
        valid_for: Some(ValidFor {
            app: APP_ID.into(),
            versions: None,
        }),
        source: Source::AppMap,
        status: Status::Shadow,
        thresholds: Thresholds::default(),
        promotion: Promotion::default(),
    };
    let out = exec.run_routine(
        &routine,
        &SlotValues::new(),
        &context(),
        &CancelToken::new(),
    );
    assert_eq!(out.steps[0].status, StepStatus::Skipped, "{out:?}");
    none_within(&rx);
    assert_eq!(rig.frames.reads(), 0);
}

#[test]
fn the_hint_comes_after_the_confirmation() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::MUTE), FRAME);
    let confirmer = rig.confirmer.clone();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let exec = rig
        .builder(ExecMode::Background, Arc::new(ConfirmAll))
        .on_target(Arc::new(move |_h: &TargetHint| {
            let _ = tx.lock().unwrap().send(confirmer.calls());
        }))
        .build();
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(1));
}

#[test]
fn with_no_observer_no_frame_is_read() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::MUTE), FRAME);
    let exec = rig
        .builder(ExecMode::Background, Arc::new(WordGate::new()))
        .build();
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::Done);
    assert_eq!(rig.frames.reads(), 0);
}

#[test]
fn a_slow_frame_read_fires_without_a_frame_and_does_not_hold_delivery() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::MUTE), FRAME);
    rig.frames.set_delay(Duration::from_millis(800));
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let start = Instant::now();
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    let took = start.elapsed();
    assert_eq!(out.status, StepStatus::Done);
    assert!(
        took < TARGET_FRAME_BOUND + Duration::from_millis(300),
        "took {took:?}"
    );
    assert_eq!(next(&rx).frame, None);
}

#[test]
fn a_failed_frame_read_fires_without_a_frame() {
    let rig = rig();
    rig.frames
        .set_failure(Some(reflex_ax::FrameError::Unreachable("gone".into())));
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let out = step(
        &exec,
        &Step::new(StepAction::AxPress(Selector::id(ids::MUTE))),
    );
    assert_eq!(out.status, StepStatus::Done);
    let hint = next(&rx);
    assert_eq!(hint.frame, None);
    assert_eq!(hint.action, TargetAction::Press);
}

#[test]
fn a_slow_or_panicking_callback_does_not_affect_the_steps() {
    let rig = rig();
    let calls = Arc::new(Mutex::new(0usize));
    let seen = calls.clone();
    let exec = rig
        .builder(ExecMode::Background, Arc::new(WordGate::new()))
        .on_target(Arc::new(move |_h: &TargetHint| {
            let n = {
                let mut c = seen.lock().unwrap();
                *c += 1;
                *c
            };
            if n == 1 {
                panic!("the observer broke");
            }
            std::thread::sleep(Duration::from_secs(2));
        }))
        .build();
    let press = Step::new(StepAction::AxPress(Selector::id(ids::MUTE)));
    let start = Instant::now();
    for _ in 0..3 {
        assert_eq!(step(&exec, &press).status, StepStatus::Done);
    }
    let took = start.elapsed();
    assert!(took < Duration::from_millis(1000), "took {took:?}");
    // The dispatcher survived the panic and called again.
    let deadline = Instant::now() + Duration::from_secs(2);
    while *calls.lock().unwrap() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(*calls.lock().unwrap() >= 2);
}

#[test]
fn no_coordinate_reaches_the_record_or_the_trace() {
    let rig = rig();
    rig.frames.set_path(&rig.path_of(ids::MUTE), FRAME);
    let (exec, rx) = rig.observed(ExecMode::Background, Arc::new(WordGate::new()));
    let plan = PlanStep {
        action: StepAction::AxPress(Selector::id(ids::MUTE)),
        slots: BTreeMap::new(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    };
    let (out, _) = exec.run_plan_step(&plan, &context(), 0, &CancelToken::new());
    assert_eq!(out.status, StepStatus::Done);
    assert_eq!(next(&rx).frame, Some(FRAME));
    let trace = out.to_trace_step(&plan);
    let texts = [
        serde_json::to_string(&out.record).unwrap(),
        serde_json::to_string(&trace).unwrap(),
        serde_json::to_string(&rig.recorder.records()).unwrap(),
        format!("{out:?}"),
    ];
    for text in texts {
        for n in ["7123", "8231", "9347", "6451"] {
            assert!(!text.contains(n), "{n} in {text}");
        }
        for word in ["AXPosition", "AXSize", "\"frame\""] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }
}
