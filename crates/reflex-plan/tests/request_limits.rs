//! Planner-side limits that hold for every provider: the per-request cost
//! cap, a hard validation failure ending the turn, no tree of another app,
//! and the partial-tree note.

use reflex_plan::{PlannerConfig, ScriptedProvider, Sent, TextPlanner, Turn};
use reflex_types::{
    AppId, AxNode, AxTree, CancelToken, Feedback, LlmError, LlmUsage, Observer, PlanBackend,
    PlanError, PlanRequest, Planner,
};
use std::sync::Arc;

struct Tree {
    app: &'static str,
    partial: bool,
}

impl Observer for Tree {
    fn tree(&self) -> Option<AxTree> {
        let mut root = AxNode::new("Application");
        root.title = Some("SECRET-OTHER-APP-TITLE".into());
        Some(AxTree {
            app: AppId::from(self.app),
            captured_unix_ms: 1,
            partial: self.partial,
            pid: None,
            frontmost: true,
            window_title: None,
            root,
            cuts: Vec::new(),
        })
    }

    fn changed_frame(&self) -> Option<reflex_types::Frame> {
        None
    }
}

fn request() -> PlanRequest {
    PlanRequest {
        request: "do it".into(),
        now_unix_ms: 1,
        app: Some(AppId::from("fixture")),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

const STEP: &str = "{\"action\":{\"press\":\"cmd+k\"}}\n";

#[test]
fn a_request_stops_when_its_cost_reaches_the_cap() {
    let p = ScriptedProvider::new();
    p.set_usage_per_turn(LlmUsage {
        calls: 1,
        tokens_in: 1000,
        tokens_out: 50,
        cost_usd: Some(0.012),
    });
    // Each turn writes a step but no done line, so the planner would ask
    // for more.
    for _ in 0..4 {
        p.push_turn(Turn::text(STEP));
    }
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let obs = Tree {
        app: "fixture",
        partial: false,
    };
    let err = planner
        .plan(&request(), &obs, &CancelToken::new(), &mut |_| Feedback::Ok)
        .unwrap_err();
    // $0.012 spent; a second turn as dear as the first could reach $0.024,
    // past the $0.02 cap, so it is not sent.
    assert_eq!(
        err,
        PlanError::Llm(LlmError::Provider(
            "request budget reached: $0.0120 spent, the next turn could pass $0.0200".into()
        ))
    );
    assert_eq!(p.commits(), 1, "no second turn was sent");
}

#[test]
fn a_hard_validation_failure_stops_the_turn_when_the_provider_can() {
    let p = ScriptedProvider::new();
    p.set_cancel_supported(true);
    // The rest of a turn after an invalid line is skipped, and the turn is
    // stopped. Format errors get one more than the limit of 3: the request
    // fails over four turns.
    for _ in 0..4 {
        p.push_turn(Turn::text("{not json\n{not json\n{not json\n{not json\n"));
    }
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let obs = Tree {
        app: "fixture",
        partial: false,
    };
    let err = planner
        .plan(&request(), &obs, &CancelToken::new(), &mut |_| Feedback::Ok)
        .unwrap_err();
    assert!(matches!(err, PlanError::Malformed(_)), "{err:?}");
    let cancels = p
        .log()
        .iter()
        .filter(|e| e.sent == Sent::CancelTurn)
        .count();
    assert_eq!(cancels, 4, "each turn stopped at its first invalid line");
    assert_eq!(planner.last_stats().invalid_lines, 4);
    assert_eq!(planner.last_stats().format_errors, 4);
}

#[test]
fn another_apps_tree_is_never_sent_and_a_partial_tree_says_so() {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text("{\"done\":true}\n"));
    p.push_turn(Turn::text("{\"done\":true}\n"));
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();

    let other = Tree {
        app: "com.example.mail",
        partial: false,
    };
    planner
        .plan(&request(), &other, &CancelToken::new(), &mut |_| {
            Feedback::Ok
        })
        .unwrap();
    let sent = p.texts().join("");
    assert!(!sent.contains("SECRET-OTHER-APP-TITLE"));
    assert!(sent.contains("ACCESSIBILITY TREE: not available"));

    let partial = Tree {
        app: "fixture",
        partial: true,
    };
    planner
        .plan(&request(), &partial, &CancelToken::new(), &mut |_| {
            Feedback::Ok
        })
        .unwrap();
    let sent = p.texts().join("");
    assert!(sent.contains("[partial: the tree was not fully read"));
}
