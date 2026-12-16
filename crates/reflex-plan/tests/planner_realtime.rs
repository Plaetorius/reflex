//! Tests realtime planning sessions, audio, frames, and reconnection.
use reflex_plan::{
    ChangeGate, GatedObserver, PlannerConfig, RealtimePlanner, ScriptedProvider, Sent, Turn,
};
use reflex_types::{
    AppId, AudioClip, AxError, AxNode, AxTree, CancelToken, Capabilities, Feedback, Frame,
    FrameSource, LlmError, Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, Planner,
    SessionInput,
};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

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
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}
struct Source {
    frames: Mutex<VecDeque<Frame>>,
    repeat: bool,
    next: AtomicUsize,
}
impl FrameSource for Source {
    fn permitted(&self) -> bool {
        true
    }
    fn capture(&self, _: Option<&AppId>, _: u32) -> Result<Frame, AxError> {
        self.next.fetch_add(1, Ordering::SeqCst);
        let mut q = self.frames.lock().unwrap();
        if self.repeat {
            Ok(q.front().unwrap().clone())
        } else {
            q.pop_front()
                .ok_or_else(|| AxError::Platform("empty".into()))
        }
    }
}
fn frame(data: u8, ts: u64) -> Frame {
    Frame {
        captured_unix_ms: ts,
        width: 1,
        height: 1,
        data: vec![data],
        format: "png".into(),
    }
}
fn plain_tree() -> AxTree {
    Trees(AtomicUsize::new(0)).tree().unwrap()
}
fn observer() -> Trees {
    Trees(AtomicUsize::new(0))
}
fn request(audio: Option<AudioClip>) -> PlanRequest {
    PlanRequest {
        request: "do it".into(),
        now_unix_ms: 7,
        app: Some(AppId::from("fixture")),
        backend: PlanBackend::Realtime,
        audio,
        app_map: None,
        show_only: false,
    }
}
fn planner(p: &ScriptedProvider, config: PlannerConfig) -> RealtimePlanner {
    RealtimePlanner::new(Arc::new(p.clone()), config)
}
fn step(key: &str) -> String {
    format!(r#"{{"action":{{"press":"{key}"}},"slots":{{}},"expect":null,"risk":null}}"#)
}
const DONE: &str = "{\"done\":true}\n";
fn output() -> String {
    format!("{}\n{}\n{}", step("cmd+k"), step("enter"), step("escape")) + "\n" + DONE
}
fn caps(audio: bool, frames: bool) -> Capabilities {
    Capabilities { audio, frames }
}
fn run(
    _p: &ScriptedProvider,
    x: &RealtimePlanner,
    r: &PlanRequest,
    o: &dyn Observer,
) -> Result<reflex_types::LlmUsage, PlanError> {
    x.plan(r, o, &CancelToken::new(), &mut |_| Feedback::Ok)
}

#[test]
fn frames_are_opt_in_and_capabilities_are_checked() {
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    let x = planner(&p, PlannerConfig::default());
    x.connect(&CancelToken::new()).unwrap();
    assert!(
        matches!(run(&p,&x,&request(None),&observer()),Err(PlanError::MissingInput(s)) if s.contains("allow_frames"))
    );
    assert!(p.inputs().is_empty());
    assert_eq!(p.commits(), 0);
    let p = ScriptedProvider::new().with_capabilities(caps(true, false));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    assert!(matches!(
        x.connect(&CancelToken::new()),
        Err(PlanError::Llm(LlmError::Unsupported(_)))
    ));
    assert!(matches!(
        run(&p, &x, &request(None), &observer()),
        Err(PlanError::Llm(LlmError::Unsupported(_)))
    ));
    let p = ScriptedProvider::new().with_capabilities(caps(false, true));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    assert!(matches!(
        run(
            &p,
            &x,
            &request(Some(AudioClip {
                started_unix_ms: 1,
                sample_rate: 16000,
                samples: vec![1, 2]
            })),
            &observer()
        ),
        Err(PlanError::Llm(LlmError::Unsupported(_)))
    ));
}

#[test]
fn audio_and_changed_frames_are_sent_with_capture_timestamps() {
    let clip = AudioClip {
        started_unix_ms: 9,
        sample_rate: 16000,
        samples: vec![1, 2, 3],
    };
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    p.push_turn(Turn::text(&output()));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    let source = Source {
        frames: Mutex::new(
            (0..8)
                .map(|n| frame((n + 1) as u8, 500 + n as u64))
                .collect(),
        ),
        repeat: false,
        next: AtomicUsize::new(0),
    };
    let gated = GatedObserver {
        gate: ChangeGate::new(source, None),
        // A frame goes only with a readable tree of the target app
        // holding no secure field.
        tree: || Some(plain_tree()),
    };
    run(&p, &x, &request(Some(clip.clone())), &gated).unwrap();
    let inputs = p.inputs();
    let audio: Vec<_> = inputs
        .iter()
        .filter_map(|i| {
            if let SessionInput::Audio(a) = i {
                Some(a)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(audio, vec![&clip]);
    let frames: Vec<_> = inputs
        .iter()
        .filter_map(|i| {
            if let SessionInput::Frame(f) = i {
                Some(f)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(frames.len(), 4);
    assert!(frames.windows(2).all(|w| w[0].data != w[1].data));
    assert_eq!(
        x.last_stats()
            .frames
            .iter()
            .map(|f| f.captured_unix_ms)
            .collect::<Vec<_>>(),
        frames
            .iter()
            .map(|f| f.captured_unix_ms)
            .collect::<Vec<_>>()
    );
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    p.push_turn(Turn::text(&output()));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    let same = Source {
        frames: Mutex::new(vec![frame(1, 10)].into()),
        repeat: true,
        next: AtomicUsize::new(0),
    };
    run(
        &p,
        &x,
        &request(None),
        &GatedObserver {
            gate: ChangeGate::new(same, None),
            // A frame goes only with a readable tree of the target app
            // holding no secure field.
            tree: || Some(plain_tree()),
        },
    )
    .unwrap();
    assert_eq!(
        p.inputs()
            .iter()
            .filter(|i| matches!(i, SessionInput::Frame(_)))
            .count(),
        1
    );
    assert!(!p
        .inputs()
        .iter()
        .any(|i| matches!(i, SessionInput::Audio(_))));
}

#[test]
fn warm_session_reconnects_once_and_reports_closed_on_second_drop() {
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    p.push_turn(Turn::text(DONE));
    p.push_turn(Turn::text(DONE));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    run(&p, &x, &request(None), &observer()).unwrap();
    run(&p, &x, &request(None), &observer()).unwrap();
    assert_eq!(p.sessions(), 1);
    assert_eq!(p.connect_attempts(), 1);
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    p.push_turn(
        Turn::new()
            .delta(&format!("{}\n", step("cmd+k")))
            .drop_connection(),
    );
    p.push_turn(Turn::text(&format!("{}\n{DONE}", step("enter"))));
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    let mut keys = Vec::new();
    x.plan(&request(None), &observer(), &CancelToken::new(), &mut |e| {
        if let PlanEvent::Step { step, .. } = e {
            keys.push(step.action);
        }
        Feedback::Ok
    })
    .unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(p.sessions(), 2);
    assert_eq!(x.last_stats().reconnects, 1);
    assert!(x.last_stats().reconnect_time.is_some());
    assert!(p
        .log()
        .iter()
        .any(|e| e.session == 1 && matches!(&e.sent, Sent::Input(SessionInput::Text { .. }))));
    assert!(p
        .log()
        .iter()
        .any(|e| e.session == 1 && e.sent == Sent::Commit));
    let p = ScriptedProvider::new().with_capabilities(caps(true, true));
    p.push_turn(
        Turn::new()
            .delta(&format!("{}\n", step("cmd+k")))
            .drop_connection(),
    );
    p.push_turn(Turn::new().drop_connection());
    let x = planner(
        &p,
        PlannerConfig {
            allow_frames: true,
            frame_apps: vec!["fixture".into()],
            ..Default::default()
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    assert_eq!(
        run(&p, &x, &request(None), &observer()),
        Err(PlanError::Llm(LlmError::Closed))
    );
}
