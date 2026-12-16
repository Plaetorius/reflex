//! Ending a turn early with `LlmSession::cancel_turn` (and the read-and-drop
//! fallback when a provider cannot), a fresh frame after a reconnect, and
//! redaction of Option+key presses in traces.

use reflex_plan::{
    ChangeGate, GatedObserver, PlannerConfig, RealtimePlanner, ScriptedProvider, Sent, TextPlanner,
    TraceBuilder, Turn, REDACTED,
};
use reflex_types::{
    AppId, AxError, AxNode, AxTree, CancelToken, Capabilities, Feedback, Frame, FrameSource,
    LlmError, LlmProvider, Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, PlanStep,
    PlanTiming, Planner, SessionInput, StepAction,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DONE: &str = "{\"done\": true}\n";

fn line(key: &str) -> String {
    format!("{}\n", serde_json::json!({"action": {"press": key}}))
}

struct Screen;

impl Observer for Screen {
    fn tree(&self) -> Option<AxTree> {
        Some(AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: 1,
            partial: false,
            pid: None,
            frontmost: true,
            window_title: None,
            root: AxNode::new("Application"),
            cuts: Vec::new(),
        })
    }

    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn request(backend: PlanBackend) -> PlanRequest {
    PlanRequest {
        request: "do it".into(),
        now_unix_ms: 1,
        app: Some(AppId::from("fixture")),
        backend,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

fn text_planner(p: &ScriptedProvider) -> TextPlanner {
    let planner = TextPlanner::new(
        Arc::new(p.clone()) as Arc<dyn LlmProvider>,
        PlannerConfig::default(),
    );
    planner.connect(&CancelToken::new()).unwrap();
    planner
}

/// Plans once; returns the keys delivered and how long it took.
fn plan_keys(
    planner: &TextPlanner,
    feedback: impl Fn(&str) -> Feedback,
) -> (Result<(), PlanError>, Vec<String>, Duration) {
    let start = Instant::now();
    let mut keys = Vec::new();
    let result = planner
        .plan(
            &request(PlanBackend::Text),
            &Screen,
            &CancelToken::new(),
            &mut |e| {
                if let PlanEvent::Step {
                    step:
                        PlanStep {
                            action: StepAction::Press(k),
                            ..
                        },
                    ..
                } = e
                {
                    let fb = feedback(&k);
                    keys.push(k);
                    return fb;
                }
                Feedback::Ok
            },
        )
        .map(|_| ());
    (result, keys, start.elapsed())
}

/// The pause in [`stale_turn`] when the provider can cancel: long, so a
/// wait that sat through it (at least this long) is told apart from one
/// that skipped it (well under half) whatever the machine's speed.
const LONG_PAUSE: Duration = Duration::from_secs(60);

fn stale_turn() -> Turn {
    stale_turn_pausing(Duration::from_millis(600))
}

fn stale_turn_pausing(pause: Duration) -> Turn {
    Turn::new()
        .delta(&line("a"))
        .delay(pause)
        .delta(&(line("b") + DONE))
}

#[test]
fn check_failed_cancels_the_stale_turn_when_the_provider_can() {
    let p = ScriptedProvider::new();
    p.set_cancel_supported(true);
    p.push_turn(stale_turn_pausing(LONG_PAUSE));
    p.push_turn(Turn::text(&(line("c") + DONE)));
    let planner = text_planner(&p);
    let (result, keys, took) = plan_keys(&planner, |k| {
        if k == "a" {
            Feedback::CheckFailed("expected X, saw Y".into())
        } else {
            Feedback::Ok
        }
    });
    result.unwrap();
    assert_eq!(keys, vec!["a", "c"]);
    assert_eq!(p.cancels(), 1);
    assert_eq!(planner.last_stats().turns_cancelled, 1);
    assert_eq!(planner.last_stats().replans, 1);
    assert_eq!(
        planner.last_stats().discarded_steps,
        0,
        "the rest was never read"
    );
    assert!(took < LONG_PAUSE / 2, "{took:?}");
}

#[test]
fn check_failed_reads_and_drops_the_stale_turn_when_the_provider_cannot() {
    let p = ScriptedProvider::new();
    p.push_turn(stale_turn());
    p.push_turn(Turn::text(&(line("c") + DONE)));
    let planner = text_planner(&p);
    let (result, keys, took) = plan_keys(&planner, |k| {
        if k == "a" {
            Feedback::CheckFailed("expected X, saw Y".into())
        } else {
            Feedback::Ok
        }
    });
    result.unwrap();
    assert_eq!(keys, vec!["a", "c"]);
    assert_eq!(p.cancels(), 0);
    assert_eq!(planner.last_stats().turns_cancelled, 0);
    assert!(planner.last_stats().discarded_steps >= 1);
    assert!(took >= Duration::from_millis(550), "{took:?}");
}

#[test]
fn stop_cancels_the_turn_so_the_next_request_starts_at_once() {
    for supported in [true, false] {
        let p = ScriptedProvider::new();
        p.set_cancel_supported(supported);
        p.push_turn(if supported {
            stale_turn_pausing(LONG_PAUSE)
        } else {
            stale_turn()
        });
        p.push_turn(Turn::text(&(line("c") + DONE)));
        let planner = text_planner(&p);
        let (result, keys, _) = plan_keys(&planner, |_| Feedback::Stop);
        result.unwrap();
        assert_eq!(keys, vec!["a"]);
        assert_eq!(p.cancels(), usize::from(supported));
        // The next request: with cancel nothing is left to drop; without
        // it the rest of the stale turn is read first.
        let (result, keys, took) = plan_keys(&planner, |_| Feedback::Ok);
        result.unwrap();
        assert_eq!(keys, vec!["c"]);
        if supported {
            assert!(took < LONG_PAUSE / 2, "{took:?}");
        } else {
            assert!(took >= Duration::from_millis(500), "{took:?}");
        }
    }
}

#[test]
fn a_cancelled_request_cancels_its_turn() {
    let p = ScriptedProvider::new();
    p.set_cancel_supported(true);
    p.push_turn(
        Turn::new()
            .delta(&line("a"))
            .delay(LONG_PAUSE)
            .delta(&(line("b") + DONE)),
    );
    p.push_turn(Turn::text(&(line("c") + DONE)));
    let planner = text_planner(&p);
    let cancel = CancelToken::new();
    let start = Instant::now();
    let result = planner.plan(&request(PlanBackend::Text), &Screen, &cancel, &mut |_| {
        cancel.cancel();
        Feedback::Ok
    });
    assert_eq!(result, Err(PlanError::Llm(LlmError::Cancelled)));
    assert!(start.elapsed() < LONG_PAUSE / 2, "{:?}", start.elapsed());
    assert_eq!(p.cancels(), 1);
    let (result, keys, took) = plan_keys(&planner, |_| Feedback::Ok);
    result.unwrap();
    assert_eq!(keys, vec!["c"]);
    assert!(took < LONG_PAUSE / 2, "{took:?}");
}

struct StaticScreen;

impl FrameSource for StaticScreen {
    fn permitted(&self) -> bool {
        true
    }

    fn capture(&self, _: Option<&AppId>, _: u32) -> Result<Frame, AxError> {
        Ok(Frame {
            captured_unix_ms: 77,
            width: 2,
            height: 2,
            data: vec![9, 9, 9, 9],
            format: "png".into(),
        })
    }
}

fn frames_by_session(p: &ScriptedProvider) -> Vec<usize> {
    p.log()
        .into_iter()
        .filter(|e| matches!(e.sent, Sent::Input(SessionInput::Frame(_))))
        .map(|e| e.session)
        .collect()
}

#[test]
fn a_reconnected_session_gets_the_current_frame_once() {
    let caps = Capabilities {
        audio: true,
        frames: true,
    };
    let config = PlannerConfig {
        allow_frames: true,
        frame_apps: vec!["fixture".into()],
        ..PlannerConfig::default()
    };
    // A frame goes only with a readable tree of a listed app holding no
    // secure field.
    let observer = || GatedObserver {
        gate: ChangeGate::new(StaticScreen, None),
        tree: || Screen.tree(),
    };

    // Unchanged screen, no drop: one frame for three steps.
    let p = ScriptedProvider::new().with_capabilities(caps);
    p.push_turn(Turn::text(&(line("a") + &line("b") + &line("c") + DONE)));
    let planner = RealtimePlanner::new(Arc::new(p.clone()) as Arc<dyn LlmProvider>, config.clone());
    planner.connect(&CancelToken::new()).unwrap();
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &observer(),
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert_eq!(frames_by_session(&p), vec![0]);

    // Unchanged screen, a drop: the new session gets the frame once too.
    let p = ScriptedProvider::new().with_capabilities(caps);
    p.push_turn(Turn::new().delta(&line("a")).drop_connection());
    p.push_turn(Turn::text(&(line("b") + &line("c") + DONE)));
    let planner = RealtimePlanner::new(Arc::new(p.clone()) as Arc<dyn LlmProvider>, config);
    planner.connect(&CancelToken::new()).unwrap();
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &observer(),
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert_eq!(frames_by_session(&p), vec![0, 1]);
    assert_eq!(planner.last_stats().reconnects, 1);
    assert!(planner
        .last_stats()
        .frames
        .iter()
        .all(|f| f.captured_unix_ms == 77));
}

#[test]
fn option_key_presses_are_redacted_in_traces() {
    let mut b = TraceBuilder::new("x", None, PlanBackend::Text);
    for chord in ["alt+e", "e", "cmd+k"] {
        b.push_step(
            PlanStep {
                action: StepAction::Press(chord.into()),
                slots: BTreeMap::new(),
                expect: None,
                risk: None,
                via: None,
                check: None,
            },
            PlanTiming::default(),
        );
    }
    let trace = b.finish(Default::default());
    let actions: Vec<_> = trace.steps.iter().map(|s| s.step.action.clone()).collect();
    assert_eq!(
        actions,
        vec![
            StepAction::Press(REDACTED.into()),
            StepAction::Press(REDACTED.into()),
            StepAction::Press("cmd+k".into()),
        ]
    );
}
