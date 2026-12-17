//! Pointer gestures (offered only when the pixel route is on) and the zoom
//! line (honoured only where frames may be sent), on the scripted provider.
use reflex_plan::{
    prompt, session_config, PlanContext, PlannerConfig, RealtimePlanner, ScriptedProvider,
    TextPlanner, Turn, ZoomSource, MAX_ZOOMS, POINTER_OFF,
};
use reflex_types::{
    AppId, AxNode, AxTree, CancelToken, Capabilities, Feedback, Frame, MouseButton, Observer,
    PlanBackend, PlanEvent, PlanRequest, PlanStep, Planner, SessionInput, StepAction,
};
use std::sync::Arc;

struct Canvas;
impl Observer for Canvas {
    fn tree(&self) -> Option<AxTree> {
        let mut canvas = AxNode::new("Canvas");
        canvas.identifier = Some("canvas".into());
        let mut root = AxNode::new("Window");
        root.children = vec![canvas];
        Some(AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: 1,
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

fn request(backend: PlanBackend) -> PlanRequest {
    PlanRequest {
        request: "draw a wave on the canvas".into(),
        now_unix_ms: 1,
        app: Some(AppId::from("fixture")),
        backend,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

const DONE: &str = "{\"done\":true}\n";

/// Runs one text request with these model lines; returns the steps handed
/// over, everything sent, and the stats' rejections.
fn run_text(lines: &[&str], pointer: bool) -> (Vec<PlanStep>, String, Vec<String>) {
    let p = ScriptedProvider::new();
    if pointer {
        let mut text = lines.join("\n");
        text.push('\n');
        text.push_str(DONE);
        p.push_turn(Turn::text(&text));
    } else {
        // Refused lines: the rest of a turn after one is skipped, so each
        // goes in a turn of its own.
        for line in lines {
            p.push_turn(Turn::text(&format!("{line}\n")));
        }
    }
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let mut steps = Vec::new();
    let ctx = PlanContext {
        pointer,
        ..PlanContext::default()
    };
    let _ = planner.plan_with_context(
        &request(PlanBackend::Text),
        ctx,
        &Canvas,
        &CancelToken::new(),
        &mut |ev| {
            if let PlanEvent::Step { step, .. } = ev {
                steps.push(step);
            }
            Feedback::Ok
        },
    );
    (steps, p.texts().join(""), planner.last_stats().rejections)
}

const RIGHT_CLICK: &str =
    r#"{"action": {"pointer_click": {"target": {"identifier": "canvas"}, "button": "right"}}}"#;
const DOUBLE_CLICK: &str =
    r#"{"action": {"pointer_click": {"target": {"identifier": "canvas"}, "count": 2}}}"#;
const DRAG: &str = r#"{"action": {"drag": {"from": {"identifier": "canvas"}, "to": {"role": "Window"}, "from_at": [0.1, 0.2]}}}"#;
const STROKE: &str = r#"{"action": {"stroke": {"target": {"identifier": "canvas"}, "points": [[0.0, 0.5], [0.25, 0.2], [0.5, 0.5], [0.75, 0.8], [1.0, 0.5]]}}}"#;

#[test]
fn each_pointer_verb_is_offered_and_accepted_when_the_pixel_route_is_on() {
    let (steps, sent, rejections) = run_text(&[RIGHT_CLICK, DOUBLE_CLICK, DRAG, STROKE], true);
    assert!(rejections.is_empty(), "{rejections:?}");
    assert_eq!(steps.len(), 4);
    assert!(matches!(
        &steps[0].action,
        StepAction::PointerClick {
            button: MouseButton::Right,
            count: 1,
            ..
        }
    ));
    assert!(matches!(
        &steps[1].action,
        StepAction::PointerClick { count: 2, .. }
    ));
    assert!(matches!(
        &steps[2].action,
        StepAction::Drag {
            from_at: Some(_),
            ..
        }
    ));
    let StepAction::Stroke { points, .. } = &steps[3].action else {
        panic!("stroke")
    };
    assert_eq!(points.len(), 5);
    assert_eq!((points[1].x(), points[1].y()), (0.25, 0.2));
    assert!(sent.contains(prompt::POINTER_TEXT));
}

#[test]
fn with_the_pixel_route_off_the_verbs_are_not_offered_and_are_refused() {
    let (steps, sent, rejections) = run_text(&[RIGHT_CLICK, STROKE], false);
    assert!(steps.is_empty());
    assert!(!sent.contains("POINTER GESTURES"));
    assert!(sent.contains("pixel route is not on"));
    assert_eq!(rejections, vec![POINTER_OFF.to_owned(); 2]);
    // Nor in either system prompt.
    for cfg in [PlannerConfig::default(), PlannerConfig::step_loop()] {
        let sys = session_config(PlanBackend::Text, &cfg).system;
        for verb in ["pointer_click", "\"drag\"", "\"stroke\""] {
            assert!(!sys.contains(verb), "{verb}");
        }
    }
}

#[test]
fn a_stroke_point_outside_the_element_or_too_few_points_is_rejected() {
    let outside = r#"{"action": {"stroke": {"target": {"identifier": "canvas"}, "points": [[0.1, 0.5], [1.2, 0.5]]}}}"#;
    let negative = r#"{"action": {"stroke": {"target": {"identifier": "canvas"}, "points": [[-0.1, 0.5], [0.5, 0.5]]}}}"#;
    let pixels = r#"{"action": {"stroke": {"target": {"identifier": "canvas"}, "points": [[200, 300], [400, 300]]}}}"#;
    let one =
        r#"{"action": {"stroke": {"target": {"identifier": "canvas"}, "points": [[0.5, 0.5]]}}}"#;
    let held_double = r#"{"action": {"pointer_click": {"target": {"identifier": "canvas"}, "count": 2, "hold_ms": 500}}}"#;
    // One request each: every line is refused, and nothing runs.
    for bad in [outside, negative, pixels, one, held_double] {
        let (steps, _, rejections) = run_text(&[bad], true);
        assert!(steps.is_empty(), "{bad}");
        assert_eq!(rejections.len(), 1, "{bad}");
    }
}

// ----- Zoom -----

/// A 100x100 gray window whose pixel (x, y) is x.
struct Window;
impl ZoomSource for Window {
    fn full_frame(&self, _: Option<&AppId>) -> Option<Frame> {
        let mut data = Vec::new();
        for _ in 0..100 {
            data.extend(0..100u8);
        }
        Some(Frame {
            captured_unix_ms: 5,
            width: 100,
            height: 100,
            data,
            format: "gray".into(),
        })
    }
}

const ZOOM: &str = r#"{"zoom": {"x": 0.5, "y": 0.0, "width": 0.5, "height": 0.25}}"#;

fn realtime(frame_apps: Vec<String>, source: bool) -> (ScriptedProvider, RealtimePlanner) {
    let p = ScriptedProvider::new().with_capabilities(Capabilities {
        audio: false,
        frames: true,
    });
    let cfg = PlannerConfig {
        allow_frames: true,
        frame_apps,
        ..PlannerConfig::default()
    };
    let mut planner = RealtimePlanner::new(Arc::new(p.clone()), cfg);
    if source {
        planner = planner.with_zoom_source(Arc::new(Window));
    }
    planner.connect(&CancelToken::new()).unwrap();
    (p, planner)
}

fn frames_sent(p: &ScriptedProvider) -> Vec<Frame> {
    p.inputs()
        .into_iter()
        .filter_map(|i| match i {
            SessionInput::Frame(f) => Some(f),
            _ => None,
        })
        .collect()
}

#[test]
fn a_zoom_sends_the_cropped_region_in_a_new_turn() {
    let (p, planner) = realtime(vec!["fixture".into()], true);
    p.push_turn(Turn::text(&format!("{ZOOM}\n")));
    p.push_turn(Turn::text(DONE));
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &Canvas,
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    let frames = frames_sent(&p);
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].width, frames[0].height), (50, 25));
    assert_eq!(frames[0].data[0], 50, "the crop starts at x = 0.5");
    assert_eq!(p.commits(), 2);
    let stats = planner.last_stats();
    assert_eq!((stats.zooms, stats.zooms_refused), (1, 0));
    assert!(p.texts().join("").contains("[zoom] closer look"));
    let sys = session_config(PlanBackend::Realtime, planner.config()).system;
    assert!(sys.contains(prompt::ZOOM_TEXT));
}

#[test]
fn with_frames_off_a_zoom_is_refused_with_the_fixed_message() {
    // The text backend never sends frames.
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(&format!("{ZOOM}\n{DONE}")));
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    planner
        .plan(
            &request(PlanBackend::Text),
            &Canvas,
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert!(p.texts().iter().any(|t| t == prompt::ZOOM_FRAMES_OFF));
    assert!(frames_sent(&p).is_empty());
    assert_eq!(planner.last_stats().zooms_refused, 1);
    assert_eq!(p.commits(), 1);
    let sys = session_config(PlanBackend::Text, planner.config()).system;
    assert!(!sys.contains("zoom"));
}

#[test]
fn a_zoom_follows_the_frame_rules_and_the_limit() {
    // Frames allowed, but this app is not on the frame list.
    let (p, planner) = realtime(vec!["other".into()], true);
    p.push_turn(Turn::text(&format!("{ZOOM}\n")));
    p.push_turn(Turn::text(DONE));
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &Canvas,
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert!(frames_sent(&p).is_empty());
    assert!(p
        .texts()
        .join("")
        .contains("no closer look: frames are not allowed"));

    // No source: a fixed reason, nothing sent.
    let (p, planner) = realtime(vec!["fixture".into()], false);
    p.push_turn(Turn::text(&format!("{ZOOM}\n")));
    p.push_turn(Turn::text(DONE));
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &Canvas,
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert!(frames_sent(&p).is_empty());
    assert!(p.texts().join("").contains("no capture is available"));

    // Past the limit.
    let (p, planner) = realtime(vec!["fixture".into()], true);
    for _ in 0..MAX_ZOOMS + 1 {
        p.push_turn(Turn::text(&format!("{ZOOM}\n")));
    }
    p.push_turn(Turn::text(DONE));
    planner
        .plan(
            &request(PlanBackend::Realtime),
            &Canvas,
            &CancelToken::new(),
            &mut |_| Feedback::Ok,
        )
        .unwrap();
    assert_eq!(frames_sent(&p).len(), MAX_ZOOMS);
    assert!(p.texts().iter().any(|t| t == prompt::ZOOM_LIMIT));
}
