//! The step-planning failures of the first exploratory comparison run, as
//! offline regressions on the scripted provider and the headless fixture
//! app. Each model output below has the shape the run's model wrote (the
//! request and screen are the fixture's, not the run's):
//!
//! - the goal restated on a later turn ("a second goal line", 6 runs);
//! - steps before the goal, or a bad `expect`, repeated over one turn so
//!   that one mistake reached the invalid-line limit in one turn (2 runs);
//! - a reply that declines or asks instead of acting (counted as "proposed
//!   no action" or, with a goal, as "the goal did not hold");
//! - a turn with nothing to do in it ("proposed no action" with no reply,
//!   no goal and no invalid line);
//! - a goal that held before any step (counted as reached with 0 steps).

use fixture_app::FixtureWorld;
use reflex_plan::{PlanStats, PlannerConfig, ScriptedProvider, TextPlanner, Turn};
use reflex_types::*;
use std::cell::Cell;
use std::sync::{Arc, Mutex};

thread_local! {
    /// The observer's reads are partial (see [`Screen`]).
    static PARTIAL: Cell<bool> = const { Cell::new(false) };
}

const GOAL_MARIA: &str = r#"{"goal": "window.title contains \"Maria Garcia\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE_MARIA: &str = r#"{"action": {"type": "{person}"}, "slots": {"person": "Maria"}, "expect": "value(id=search) contains {person}"}"#;
const OPEN_ROW: &str = r#"{"action": {"ax_press": {"role": "Row", "title": "Maria Garcia"}}, "expect": "window.title contains \"Maria Garcia\""}"#;
const DONE: &str = r#"{"done": true}"#;

struct Screen(Arc<FixtureWorld>);

impl Observer for Screen {
    fn tree(&self) -> Option<AxTree> {
        let mut t = self.0.snapshot(&fixture_app::app_id()).ok()?;
        if PARTIAL.with(|p| p.get()) {
            // Read in part, the cut outside the front window.
            t.partial = true;
            t.cuts = vec![vec![7]];
        }
        Some(t)
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    Turn::chunked(&t, 9)
}

struct Outcome {
    result: Result<LlmUsage, PlanError>,
    stats: PlanStats,
    steps: usize,
    replies: Vec<String>,
    texts: String,
    world: Arc<FixtureWorld>,
}

/// Runs the step loop: each step is performed on the fixture and checked
/// with the model-free evaluator; `fail_first` makes the first step's check
/// fail whatever happened.
fn run(p: &ScriptedProvider, fail_first: bool) -> Outcome {
    let world = Arc::new(FixtureWorld::new());
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    planner.connect(&CancelToken::new()).expect("connect");
    let steps = Mutex::new(0usize);
    let replies = Mutex::new(Vec::new());
    let w = world.clone();
    let mut exec = |ev: PlanEvent| match ev {
        PlanEvent::Step { step, .. } => {
            let mut n = steps.lock().unwrap();
            *n += 1;
            let slots: SlotValues = step
                .slots
                .iter()
                .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
                .collect();
            let app = fixture_app::app_id();
            let action = step.action.render(&slots).expect("validated");
            w.perform(Some(&app), &action, false).expect("perform");
            let expect: Predicate = step.expect.as_deref().unwrap().parse().unwrap();
            let expect = expect.render(&slots).unwrap();
            let after = w.snapshot(&app).unwrap();
            if (fail_first && *n == 1) || !reflex_ax::eval(&expect, &after) {
                Feedback::CheckFailed(reflex_ax::explain(&expect, &after))
            } else {
                Feedback::Ok
            }
        }
        PlanEvent::Reply(text) => {
            replies.lock().unwrap().push(text);
            Feedback::Ok
        }
        PlanEvent::Annotate(_) => Feedback::Ok,
    };
    let request = PlanRequest {
        request: "open the conversation with Maria".into(),
        now_unix_ms: 1,
        app: Some(fixture_app::app_id()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let result = planner.plan(
        &request,
        &Screen(world.clone()),
        &CancelToken::new(),
        &mut exec,
    );
    Outcome {
        result,
        stats: planner.last_stats(),
        steps: steps.into_inner().unwrap(),
        replies: replies.into_inner().unwrap(),
        texts: p.texts().join("\n"),
        world,
    }
}

fn reached_maria(o: &Outcome) {
    assert!(o.result.is_ok(), "{:?} {:?}", o.result, o.stats.rejections);
    assert_eq!(
        o.world.open_conversation().map(|c| c.name),
        Some("Maria Garcia")
    );
    assert_eq!(o.stats.goal_reached, Some(true));
}

#[test]
fn a_goal_restated_after_feedback_is_accepted() {
    // The run: after a failed check, the model wrote its goal line again
    // before the remaining steps, twice: two invalid lines, plan failed.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, true);
    reached_maria(&o);
    assert_eq!(o.stats.goals_restated, 1);
    assert_eq!(o.stats.invalid_lines, 0);
}

#[test]
fn a_later_goal_may_only_add_to_the_goal() {
    // Stricter (every part kept, more with &&): taken.
    let stricter =
        r#"{"goal": "window.title contains \"Maria Garcia\" && exists(role=TextField)"}"#;
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    p.push_turn(turn(&[stricter, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, true);
    reached_maria(&o);
    assert_eq!(o.stats.goals_refined, 1);
    assert!(o.stats.goal.as_deref().unwrap().contains("&&"));

    // Different (would swap the success test): not taken, the model is
    // told, the plan goes on and is judged on the first goal.
    let other = r#"{"goal": "focused(id=search)"}"#;
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    p.push_turn(turn(&[other, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, true);
    reached_maria(&o);
    assert_eq!(o.stats.goals_kept, 1);
    assert_eq!(o.stats.invalid_lines, 0);
    assert!(
        o.texts.contains("the goal stays as first written"),
        "{}",
        o.texts
    );
    assert_eq!(
        o.stats.goal.as_deref(),
        Some(r#"window.title contains "Maria Garcia""#)
    );
}

#[test]
fn steps_before_the_goal_cost_one_invalid_line_not_the_plan() {
    // The run: two steps with no goal line first, in one turn: both
    // refused, the limit of 2 reached before the model saw either refusal.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[FOCUS, TYPE_MARIA]));
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, false);
    reached_maria(&o);
    assert_eq!(o.stats.invalid_lines, 1);
    assert_eq!(o.stats.skipped_after_invalid, 1);
}

#[test]
fn a_bad_expect_gets_a_hint_and_one_more_turn() {
    // The run: "expect does not parse: expected \"=\"" twice in one turn.
    let bad = r#"{"action": {"press": "cmd+k"}, "expect": "focused(TextField \"Search\")"}"#;
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, bad, TYPE_MARIA]));
    p.push_turn(turn(&[FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, false);
    reached_maria(&o);
    assert_eq!(o.stats.invalid_lines, 1);
    assert!(
        o.texts.contains("key=value pairs joined by commas"),
        "{}",
        o.texts
    );
}

#[test]
fn a_reply_that_declines_ends_the_request_on_that_reply() {
    // The run: the model could not tell which element was meant and said
    // so; with a goal line too, the planner then looped on
    // goal_not_reached for two more turns before failing.
    let reply = r#"{"reply": "I can't tell which folder is on the far right: the tree gives no positions. Which one should I open?"}"#;
    for lines in [
        vec![reply, DONE],
        vec![GOAL_MARIA, reply, DONE],
        vec![reply],
    ] {
        let p = ScriptedProvider::new();
        p.push_turn(turn(&lines));
        let o = run(&p, false);
        assert!(o.result.is_ok(), "{:?}", o.result);
        assert!(o.stats.answered_without_steps);
        assert_eq!(o.stats.turns, 1, "no goal loop");
        assert_eq!(o.stats.goal_reached, None, "not a goal failure");
        assert_eq!(o.steps, 0);
        assert_eq!(o.replies.len(), 1);
    }
}

#[test]
fn a_turn_with_nothing_to_do_is_asked_for_again() {
    // The run: "proposed no action" with no reply, no goal and no invalid
    // line: the turn held nothing, or only done.
    for first in [vec![DONE], vec![""]] {
        let p = ScriptedProvider::new();
        p.push_turn(turn(&first));
        p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
        let o = run(&p, false);
        reached_maria(&o);
        assert_eq!(o.stats.empty_turns, 1);
        assert!(o.texts.contains("nothing to do was written"), "{}", o.texts);
    }
    // Asked a bounded number of times: then the request ends as before.
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[DONE]));
    p.push_turn(turn(&[DONE]));
    p.push_turn(turn(&[DONE]));
    let o = run(&p, false);
    assert!(o.result.is_ok());
    assert_eq!(o.stats.empty_turns, reflex_plan::MAX_EMPTY_TURNS);
    assert_eq!(o.stats.turns, reflex_plan::MAX_EMPTY_TURNS + 1);
}

#[test]
fn a_goal_that_already_holds_is_refused() {
    // The run: the goal held before anything ran, so a turn with only an
    // invalid line counted as the goal reached with 0 steps.
    let trivial = r#"{"goal": "exists(id=search)"}"#;
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[trivial, FOCUS]));
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let o = run(&p, false);
    reached_maria(&o);
    assert_eq!(o.stats.goals_already_true, 1);
    assert_eq!(o.stats.invalid_lines, 0);
    assert!(
        o.texts.contains("already holds on the screen now"),
        "{}",
        o.texts
    );
}

#[test]
fn a_goal_about_the_front_window_holds_on_a_read_cut_elsewhere() {
    // The run: an absence goal ("the folder list is gone") stayed unknown
    // on a tree read in part, so the plan ended "the goal did not hold"
    // although the front window showed it done.
    let absent = r#"{"goal": "!(exists(id=nothing-here)) && focused(id=search)"}"#;
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[absent, FOCUS, DONE]));
    PARTIAL.with(|c| c.set(true));
    let o = run(&p, false);
    PARTIAL.with(|c| c.set(false));
    assert!(o.result.is_ok(), "{:?}", o.result);
    assert_eq!(o.stats.goal_reached, Some(true));
}
