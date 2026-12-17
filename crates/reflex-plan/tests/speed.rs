//! Speed: thinking off by default, a turn cut at the output limit reported
//! and asked for the rest, a tree read after a step used again, and the
//! per-phase timings. On the scripted provider, with a hand-built tree.

use reflex_plan::anthropic::{AnthropicConfig, Conversation};
use reflex_plan::{
    ModelThinking, PlanStats, PlannerConfig, ScriptedProvider, TextPlanner, Turn,
    OUTPUT_LIMIT_MARK, TRUNCATED_TURN,
};
use reflex_types::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn planner_turns_send_thinking_disabled_unless_asked() {
    assert_eq!(PlannerConfig::default().thinking, ModelThinking::Off);
    assert_eq!(PlannerConfig::step_loop().thinking, ModelThinking::Off);
    let session = SessionConfig {
        system: "s".into(),
        max_tokens: 1024,
        json_schema: None,
    };
    let mut c = Conversation::new();
    c.push_text("REQUEST: x".into());
    assert!(c.commit_user());
    let off = AnthropicConfig::for_planner("claude-haiku-5-5", &PlannerConfig::step_loop());
    let body = c.request_body(&off, &session);
    assert_eq!(body["thinking"], json!({"type": "disabled"}));
    assert_eq!(body["max_tokens"], 1024, "the cap stays");
    let on = AnthropicConfig::for_planner(
        "claude-haiku-5-5",
        &PlannerConfig {
            thinking: ModelThinking::ModelDefault,
            ..PlannerConfig::step_loop()
        },
    );
    assert!(c.request_body(&on, &session).get("thinking").is_none());
}

/// A text area whose value is what was typed; counts tree reads.
#[derive(Default)]
struct Pad {
    typed: Mutex<String>,
    reads: AtomicUsize,
}

impl Observer for Pad {
    fn tree(&self) -> Option<AxTree> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let mut field = AxNode::new("TextArea");
        field.identifier = Some("doc".into());
        field.focused = true;
        field.value = Some(self.typed.lock().unwrap().clone());
        let mut window = AxNode::new("Window");
        window.title = Some("Pad".into());
        window.children = vec![field];
        let mut root = AxNode::new("Application");
        root.title = Some("Pad".into());
        root.children = vec![window];
        Some(AxTree {
            app: "pad".into(),
            captured_unix_ms: 1,
            partial: false,
            cuts: vec![],
            root,
            pid: Some(1),
            frontmost: true,
            window_title: Some("Pad".into()),
        })
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

struct Outcome {
    result: Result<LlmUsage, PlanError>,
    stats: PlanStats,
    texts: String,
    typed: String,
    reads: usize,
}

fn run(turns: Vec<Turn>, config: PlannerConfig) -> Outcome {
    let p = ScriptedProvider::new();
    for t in turns {
        p.push_turn(t);
    }
    let planner = TextPlanner::new(Arc::new(p.clone()), config);
    planner.connect(&CancelToken::new()).unwrap();
    let pad = Arc::new(Pad::default());
    let pad2 = pad.clone();
    let mut on_event = |ev: PlanEvent| {
        if let PlanEvent::Step { step, .. } = ev {
            if let StepAction::Type(t) = step.action {
                pad2.typed.lock().unwrap().push_str(&t);
            }
        }
        Feedback::Ok
    };
    let request = PlanRequest {
        request: "write in the pad".into(),
        now_unix_ms: 1,
        app: Some("pad".into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let result = planner.plan(&request, pad.as_ref(), &CancelToken::new(), &mut on_event);
    let typed = pad.typed.lock().unwrap().clone();
    Outcome {
        result,
        stats: planner.last_stats(),
        texts: p.texts().join("\n"),
        typed,
        reads: pad.reads.load(Ordering::SeqCst),
    }
}

const GOAL: &str = r#"{"goal": "value(id=doc) contains \"one two\""}"#;
const ONE: &str = r#"{"action": {"type": "one"}, "expect": "value(id=doc) contains \"one\""}"#;
const TWO: &str = r#"{"action": {"type": " two"}, "expect": "value(id=doc) contains \"two\""}"#;
const DONE: &str = r#"{"done": true}"#;

#[test]
fn a_turn_cut_at_the_output_limit_is_reported_and_asked_for_the_rest() {
    // The first turn stops inside its third line.
    let cut = format!("{GOAL}\n{ONE}\n{{\"action\": {{\"type\": \" tw");
    let o = run(
        vec![
            Turn::text(&cut).delta(OUTPUT_LIMIT_MARK),
            Turn::text(&format!("{TWO}\n{DONE}\n")),
        ],
        PlannerConfig::step_loop(),
    );
    o.result.expect("the second turn finishes the plan");
    assert_eq!(o.typed, "one two");
    assert_eq!(o.stats.truncated_turns, 1);
    assert_eq!(o.stats.invalid_lines, 0, "the cut line is not refused");
    assert_eq!(o.stats.empty_turns, 0);
    assert_eq!(o.stats.turns, 2);
    assert!(o.texts.contains(TRUNCATED_TURN.trim_end()), "{}", o.texts);
    assert!(o.stats.timings.turns[0].output_limit);
    assert!(!o.stats.timings.turns[1].output_limit);
}

#[test]
fn a_turn_cut_before_any_line_is_truncated_not_empty() {
    let o = run(
        vec![
            Turn::new().delta(OUTPUT_LIMIT_MARK),
            Turn::text(&format!("{GOAL}\n{ONE}\n{TWO}\n{DONE}\n")),
        ],
        PlannerConfig::step_loop(),
    );
    o.result.unwrap();
    assert_eq!(o.stats.truncated_turns, 1);
    assert_eq!(o.stats.empty_turns, 0);
}

#[test]
fn the_tree_read_after_the_last_step_serves_the_goal_check() {
    let turns = || vec![Turn::text(&format!("{GOAL}\n{ONE}\n{TWO}\n{DONE}\n"))];
    let reused = run(turns(), PlannerConfig::step_loop());
    reused.result.unwrap();
    assert!(reused.stats.trees_reused >= 1, "{:?}", reused.stats);
    assert_eq!(reused.stats.goal_reached, Some(true));
    let fresh = run(
        turns(),
        PlannerConfig {
            tree_reuse_max_age: Duration::ZERO,
            ..PlannerConfig::step_loop()
        },
    );
    fresh.result.unwrap();
    assert_eq!(fresh.stats.trees_reused, 0);
    assert_eq!(
        fresh.reads,
        reused.reads + reused.stats.trees_reused,
        "each reuse is one read saved"
    );
    assert_eq!(fresh.stats.timings.tree_reads_ms.len(), fresh.reads);
}

#[test]
fn a_tree_read_before_a_step_is_never_used_after_it() {
    // The goal check must see the typing: the start-of-turn tree (empty
    // field) cannot stand in for it.
    let o = run(
        vec![Turn::text(&format!("{GOAL}\n{ONE}\n{TWO}\n{DONE}\n"))],
        PlannerConfig {
            tree_reuse_max_age: Duration::from_secs(3600),
            ..PlannerConfig::step_loop()
        },
    );
    o.result.unwrap();
    assert_eq!(o.stats.goal_reached, Some(true));
}

#[test]
fn each_turn_has_its_times_and_no_text() {
    let o = run(
        vec![Turn::text(&format!("{GOAL}\n{ONE}\n{TWO}\n{DONE}\n"))],
        PlannerConfig::step_loop(),
    );
    o.result.unwrap();
    let t = &o.stats.timings;
    assert_eq!(t.turns.len(), o.stats.turns);
    assert!(t.turns[0].first_output_ms.is_some());
    assert!(t.turns[0].first_line_ms.is_some());
    assert!(t.turns[0].first_line_ms >= t.turns[0].first_output_ms);
    assert!(!t.tree_reads_ms.is_empty());
    // Connected before the request: the connection clock is reported.
    assert!(t.connect_ms.is_some());
    // The scripted provider measures a round trip.
    assert_eq!(
        t.round_trip_ms.is_some(),
        o.stats.transport.is_some(),
        "{t:?}"
    );
    assert!(!format!("{t:?}").contains("one"));
}
