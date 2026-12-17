//! End to end: the step loop on the scripted provider, against the headless
//! fixture app. Observe the tree, the model proposes one step with an
//! expected result, the deterministic gate (`reflex-gate`) decides, the
//! fixture runs it, the model-free evaluator (`reflex-ax`) checks it, and
//! the planner checks the goal itself before the request ends.
//!
//! No model is consulted by the gate, the check or the goal: the harness
//! below holds none, and the planner's goal check uses `reflex_ax::proven`.

use fixture_app::FixtureWorld;
use reflex_gate::WordGate;
use reflex_plan::{prompt, PlannerConfig, ScriptedProvider, Sent, TextPlanner, Turn};
use reflex_types::{
    AxNode, AxSource, AxTree, CancelToken, Feedback, Frame, GateInput, InputSink, LlmUsage,
    Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, PlanStep, Planner, Predicate,
    SafetyGate, SessionInput, SlotValue, SlotValues, Verdict,
};
use std::sync::{Arc, Mutex};

// ----- Harness: the fixture app, a deterministic executor, the planner -----

struct Screen(Arc<FixtureWorld>);

impl Observer for Screen {
    fn tree(&self) -> Option<AxTree> {
        self.0.snapshot(&fixture_app::app_id()).ok()
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

/// What the harness executor saw and did.
#[derive(Default, Debug)]
struct Log {
    /// Steps that reached the executor, in order.
    steps: Vec<PlanStep>,
    /// Steps the gate stopped for a confirmation.
    confirmations: usize,
    /// Steps delivered to the app.
    performed: usize,
    /// Checks that failed.
    failed_checks: usize,
}

/// A deterministic executor: render, gate, confirm, perform, check. It is
/// what `reflex-act` does for a plan step, cut down to what the test needs.
fn executor(
    world: Arc<FixtureWorld>,
    confirm: bool,
    log: Arc<Mutex<Log>>,
) -> impl FnMut(PlanEvent) -> Feedback {
    let gate = WordGate::new();
    move |ev| {
        let PlanEvent::Step { step, .. } = ev else {
            return Feedback::Ok;
        };
        let mut log = log.lock().unwrap();
        log.steps.push(step.clone());
        let slots: SlotValues = step
            .slots
            .iter()
            .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
            .collect();
        let action = step.action.render(&slots).expect("validated");
        let app = fixture_app::app_id();
        let before = world.snapshot(&app).expect("tree");
        let target = match &action {
            reflex_types::StepAction::AxPress(s)
            | reflex_types::StepAction::AxFocus(s)
            | reflex_types::StepAction::Click(s) => before.root.find(s).cloned(),
            reflex_types::StepAction::AxSet { target, .. } => before.root.find(target).cloned(),
            _ => before
                .root
                .find_all(&Default::default())
                .into_iter()
                .find(|n| n.focused)
                .cloned(),
        };
        let decision = gate.assess(&GateInput {
            action: action.clone(),
            target_label: target.as_ref().and_then(|n| n.title.clone()),
            target_role: target.as_ref().map(|n| n.role.clone()),
            context: Some(String::new()),
            target_secure: Some(target.as_ref().is_some_and(|n| n.secure)),
            declared_risk: step.risk.clone(),
            advisory_score: None,
        });
        if decision.verdict == Verdict::Confirm {
            log.confirmations += 1;
            if !confirm {
                return Feedback::NotConfirmed;
            }
        }
        world.perform(Some(&app), &action, false).expect("perform");
        log.performed += 1;
        let expect: Predicate = step.expect.as_deref().expect("strict").parse().unwrap();
        let expect = expect.render(&slots).unwrap();
        let after = world.snapshot(&app).expect("tree");
        if reflex_ax::eval(&expect, &after) {
            Feedback::Ok
        } else {
            log.failed_checks += 1;
            Feedback::CheckFailed(reflex_ax::explain(&expect, &after))
        }
    }
}

fn request(text: &str) -> PlanRequest {
    PlanRequest {
        request: text.into(),
        now_unix_ms: 1,
        app: Some(fixture_app::app_id()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

struct Run {
    result: Result<LlmUsage, PlanError>,
    planner: TextPlanner,
    log: Log,
}

fn run(
    p: &ScriptedProvider,
    config: PlannerConfig,
    world: Arc<FixtureWorld>,
    confirm: bool,
    text: &str,
) -> Run {
    let planner = TextPlanner::new(Arc::new(p.clone()), config);
    planner.connect(&CancelToken::new()).expect("connect");
    let log = Arc::new(Mutex::new(Log::default()));
    let mut exec = executor(world.clone(), confirm, log.clone());
    let result = planner.plan(
        &request(text),
        &Screen(world),
        &CancelToken::new(),
        &mut exec,
    );
    drop(exec);
    let log = Arc::try_unwrap(log).unwrap().into_inner().unwrap();
    Run {
        result,
        planner,
        log,
    }
}

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    // Streamed in small pieces, as a real provider does.
    Turn::chunked(&t, 7)
}

const GOAL_MARIA: &str = r#"{"goal": "window.title contains \"Maria Garcia\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE_MARIA: &str = r#"{"action": {"type": "{person}"}, "slots": {"person": "Maria"}, "expect": "value(id=search) contains {person}"}"#;
const OPEN_ROW: &str = r#"{"action": {"ax_press": {"role": "Row", "title": "Maria Garcia"}}, "expect": "window.title contains \"Maria Garcia\""}"#;
const DONE: &str = r#"{"done": true}"#;

fn world() -> Arc<FixtureWorld> {
    Arc::new(FixtureWorld::new())
}

// ----- The scenarios -----

#[test]
fn a_three_step_task_succeeds_and_the_planner_checks_the_goal_itself() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let w = world();
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "open the conversation with Maria",
    );
    r.result.expect("plan succeeds");
    assert_eq!(r.log.steps.len(), 3);
    assert_eq!(r.log.performed, 3);
    assert_eq!(r.log.confirmations, 0);
    assert_eq!(w.open_conversation().map(|c| c.name), Some("Maria Garcia"));
    let stats = r.planner.last_stats();
    assert_eq!(stats.goal_reached, Some(true));
    assert_eq!(stats.goal_checks, 1);
    assert_eq!(
        stats.goal.as_deref(),
        Some(r#"window.title contains "Maria Garcia""#)
    );
    // One model turn for the whole task.
    assert_eq!(p.commits(), 1);
    assert_eq!(stats.turns, 1);
}

#[test]
fn a_done_while_the_goal_does_not_hold_is_answered_with_a_fresh_tree_not_believed() {
    let p = ScriptedProvider::new();
    // The model claims success after two steps; the conversation is not open.
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, DONE]));
    p.push_turn(turn(&[OPEN_ROW, DONE]));
    let w = world();
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "open the conversation with Maria",
    );
    r.result.expect("recovers");
    let stats = r.planner.last_stats();
    assert_eq!(stats.goal_checks, 2);
    assert_eq!(stats.goal_reached, Some(true));
    assert_eq!(stats.replans, 1);
    let texts = p.texts().join("");
    assert!(texts.contains("goal_not_reached"));
    assert!(texts.contains("FRESH ACCESSIBILITY TREE"));
}

#[test]
fn a_step_whose_check_fails_is_re_planned_once_from_a_fresh_tree_and_recovers() {
    let p = ScriptedProvider::new();
    // cmd+l types nothing in the fixture: the check fails.
    let wrong =
        r#"{"action": {"press": "cmd+l"}, "expect": "value(id=search) contains \"Maria\""}"#;
    p.push_turn(turn(&[GOAL_MARIA, wrong, TYPE_MARIA, OPEN_ROW, DONE]));
    p.set_reactor(|history: &[Sent]| {
        let told: String = history
            .iter()
            .filter_map(|s| match s {
                Sent::Input(SessionInput::Text { text, .. }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(told.contains("check_failed"));
        assert!(told.contains("FRESH ACCESSIBILITY TREE"));
        Some(turn(&[FOCUS, TYPE_MARIA, OPEN_ROW, DONE]))
    });
    let w = world();
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "open the conversation with Maria",
    );
    r.result.expect("recovers");
    assert_eq!(r.log.failed_checks, 1);
    // The two steps after the failed one were stale and never ran.
    assert_eq!(r.log.steps.len(), 4);
    let stats = r.planner.last_stats();
    assert_eq!(stats.replans, 1);
    assert_eq!(stats.discarded_steps, 2);
    assert_eq!(stats.goal_reached, Some(true));
    assert_eq!(w.open_conversation().map(|c| c.name), Some("Maria Garcia"));
    assert_eq!(p.commits(), 2);
}

#[test]
fn a_risky_step_stops_for_confirmation_even_when_the_model_calls_it_safe() {
    let p = ScriptedProvider::new();
    let w = world();
    // Open the conversation first, outside the plan, through the same
    // harness executor.
    let mut open = executor(w.clone(), true, Arc::new(Mutex::new(Log::default())));
    for line in [FOCUS, TYPE_MARIA, OPEN_ROW] {
        let reflex_plan::WireLine::Step(step) = reflex_plan::parse_line(line).unwrap() else {
            unreachable!()
        };
        let timing = reflex_types::PlanTiming {
            observation_us: None,
            transport_us: None,
            inference_us: None,
        };
        assert_eq!(open(PlanEvent::Step { step, timing }), Feedback::Ok);
    }
    assert!(w.open_conversation().is_some());
    p.push_turn(turn(&[
        r#"{"goal": "count(id=transcript, role=Row) > 0"}"#,
        r#"{"action": {"ax_set": {"target": {"identifier": "message"}, "value": "hello"}}, "expect": "value(id=message) == \"hello\""}"#,
        // The model says it is not risky. The gate does not ask the model.
        r#"{"action": {"ax_press": {"role": "Button", "title": "Send"}}, "expect": "value(id=message) == \"\"", "risk": null}"#,
        DONE,
    ]));
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "say hello to Maria",
    );
    r.result
        .expect("a refusal ends the request without an error");
    assert_eq!(r.log.confirmations, 1);
    assert_eq!(r.log.performed, 1, "only the reversible step ran");
    assert!(w.sent_messages().is_empty());
    assert!(w.transcript().is_empty());
    let texts = p.texts().join("");
    assert!(texts.contains("not_confirmed"));
    // Nothing after the refusal: the request ended there.
    assert_eq!(p.commits(), 1);
}

#[test]
fn garbage_from_the_model_never_reaches_the_executor() {
    let p = ScriptedProvider::new();
    // The rest of a turn after an invalid line is skipped: one per turn.
    // Prose is skipped, never run; the step before any goal is refused.
    p.push_turn(turn(&["Sure! Here is the plan:", FOCUS]));
    p.push_turn(turn(&[
        r#"{"action": {"teleport": "Maria"}, "expect": "focused(id=search)"}"#,
        FOCUS,
    ]));
    p.push_turn(turn(&[FOCUS]));
    let w = world();
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "open Maria",
    );
    let err = r.result.expect_err("fails");
    assert!(matches!(err, PlanError::Malformed(_)), "{err:?}");
    assert!(r.log.steps.is_empty());
    assert!(w.action_log().is_empty());
    let stats = r.planner.last_stats();
    // Two refusals end it; the format error in between was told its fix.
    assert_eq!(stats.invalid_lines, 3);
    assert_eq!(stats.format_errors, 1);
    assert_eq!(stats.prose_lines, 1);
}

#[test]
fn steps_without_expect_with_a_model_check_or_before_the_goal_are_refused() {
    let p = ScriptedProvider::new();
    // One line per turn: the rest of a turn after an invalid line is
    // skipped.
    for line in [
        FOCUS, // before the goal
        r#"{"goal": "window.title contains {person}"}"#,
        GOAL_MARIA,
        r#"{"action": {"press": "cmd+k"}}"#,
        r#"{"action": {"press": "cmd+k"}, "expect": null}"#,
        r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)", "check": "model"}"#,
        r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)", "check": "unchecked"}"#,
        r#"{"action": {"choose": "Maria Garcia"}, "expect": "focused(id=search)", "via": "decide"}"#,
        r#"{"goal": "focused(id=search)"}"#, // a different goal: not taken
        r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)", "bogus": 1}"#,
    ] {
        p.push_turn(turn(&[line]));
    }
    let config = PlannerConfig {
        max_invalid_lines: 100,
        max_turns: 20,
        ..PlannerConfig::step_loop()
    };
    let w = world();
    let r = run(&p, config, w.clone(), false, "open Maria");
    assert!(r.log.steps.is_empty(), "{:?}", r.log.steps);
    let stats = r.planner.last_stats();
    assert_eq!(stats.invalid_lines, 8, "{:?}", stats.rejections);
    assert_eq!(stats.goals_kept, 1);
    let all = stats.rejections.join("\n");
    assert!(all.contains("before the first step"));
    assert!(all.contains("every step needs \"expect\""));
    assert!(all.contains("no model decides"));
    assert!(all.contains("via"));
    assert!(all.contains("literal values"));
    // The goal never held: the request fails rather than claiming success.
    assert!(
        matches!(r.result, Err(PlanError::GoalNotReached { steps: 0, .. })),
        "{:?}",
        r.result
    );
    assert_eq!(
        r.result.unwrap_err().outcome(),
        reflex_types::outcome::CHECK_FAILED
    );
}

#[test]
fn the_step_cap_ends_a_runaway_plan() {
    let p = ScriptedProvider::new();
    // Two different steps in turn: the loop guard only stops the same step
    // twice in a row on an unchanged screen.
    let mut lines = vec![GOAL_MARIA];
    lines.extend([FOCUS, TYPE_MARIA].iter().copied().cycle().take(13));
    p.push_turn(turn(&lines));
    let w = world();
    let config = PlannerConfig::step_loop();
    assert_eq!(config.max_steps, 12);
    let r = run(&p, config, w.clone(), false, "press cmd+k a lot");
    let err = r.result.expect_err("capped");
    assert!(err.to_string().contains("more than 12 steps"), "{err}");
    assert_eq!(r.log.steps.len(), 12);
}

#[test]
fn the_spend_cap_stops_before_the_turn_that_would_cross_it() {
    let p = ScriptedProvider::new();
    p.set_usage_per_turn(LlmUsage {
        calls: 1,
        tokens_in: 2_000,
        tokens_out: 100,
        cost_usd: Some(0.008),
    });
    // A model that keeps going without reaching the goal or saying done.
    // Typing again changes the field each time, so the loop guard lets the
    // same step through.
    p.push_turn(turn(&[GOAL_MARIA, FOCUS]));
    p.set_reactor(|_| Some(turn(&[TYPE_MARIA])));
    let w = world();
    let r = run(
        &p,
        PlannerConfig::step_loop(),
        w.clone(),
        false,
        "open Maria",
    );
    let err = r.result.expect_err("over budget");
    assert!(err.to_string().contains("request budget reached"), "{err}");
    // $0.008 + $0.008 = $0.016; a third turn could reach $0.024 > $0.02.
    assert_eq!(p.commits(), 2);
    assert_eq!(r.planner.last_stats().budget_stops, 1);
}

#[test]
fn nothing_is_sent_without_an_open_session_and_dry_runs_do_not_claim_the_goal() {
    let p = ScriptedProvider::new();
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    let w = world();
    let r = planner.plan(
        &request("open Maria"),
        &Screen(w.clone()),
        &CancelToken::new(),
        &mut |_| Feedback::Ok,
    );
    assert!(matches!(r, Err(PlanError::NotConnected)));
    assert!(p.log().is_empty());

    // A dry run: every step comes back not_run, the goal cannot be checked.
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    planner.connect(&CancelToken::new()).unwrap();
    planner
        .plan(
            &request("open Maria"),
            &Screen(w.clone()),
            &CancelToken::new(),
            &mut |_| Feedback::NotRun,
        )
        .expect("dry run ends at done");
    assert_eq!(planner.last_stats().goal_reached, None);
    assert_eq!(planner.last_stats().steps, 3);
}

#[test]
fn the_step_loop_prompt_is_strict_and_its_examples_pass_strict_validation() {
    let p = ScriptedProvider::new();
    let planner = TextPlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    planner.connect(&CancelToken::new()).unwrap();
    let Some(Sent::Connect(cfg)) = p.log().first().map(|e| e.sent.clone()) else {
        panic!("no connect")
    };
    assert!(cfg.system.contains("\"expect\" is required"));
    assert!(cfg.system.contains("{\"goal\": PREDICATE}"));
    assert!(cfg
        .system
        .contains("never address an element by role=Group"));
    assert!(!cfg.system.contains("\"check\": \"model\""));
    let v = reflex_plan::Validator::new(None, &[]).strict(true);
    for line in prompt::STRICT_EXAMPLE_LINES {
        match reflex_plan::parse_line(line).unwrap() {
            reflex_plan::WireLine::Step(s) => v.step(&s).unwrap(),
            reflex_plan::WireLine::Goal(g) => {
                g.parse::<Predicate>().unwrap();
            }
            _ => {}
        }
    }
}

// ----- Size of what is sent, for speed -----

/// A window like a notes app's: toolbar, sidebar of folders, a list of 22
/// notes, an editor, and the unlabeled groups real apps nest them in. About
/// 200 elements, one secure field.
fn notes_like_tree() -> AxTree {
    fn n(role: &str) -> AxNode {
        AxNode::new(role)
    }
    fn titled(role: &str, title: &str) -> AxNode {
        let mut x = n(role);
        x.title = Some(title.into());
        x
    }
    fn wrap(children: Vec<AxNode>) -> AxNode {
        let mut g = n("Group");
        g.children = children;
        g
    }
    let mut toolbar = n("Toolbar");
    for t in [
        "New Note",
        "Delete",
        "Share",
        "Format",
        "Checklist",
        "Table",
        "Media",
        "Lock",
        "Search",
    ] {
        toolbar.children.push(wrap(vec![titled("Button", t)]));
    }
    let mut sidebar = n("Outline");
    sidebar.identifier = Some("sidebar".into());
    for (i, f) in [
        "All iCloud",
        "Notes",
        "Work",
        "Recipes",
        "Travel",
        "Ideas",
        "Journal",
        "Recently Deleted",
    ]
    .iter()
    .enumerate()
    {
        let mut row = n("Row");
        let mut cell = n("Cell");
        let mut text = n("StaticText");
        text.value = Some((*f).into());
        cell.children = vec![n("Image"), text, {
            let mut c = n("StaticText");
            c.value = Some(format!("{}", 3 + i * 7));
            c
        }];
        row.children = vec![cell];
        sidebar.children.push(row);
    }
    let mut list = n("Table");
    list.identifier = Some("notes-list".into());
    for i in 0..22 {
        let mut row = n("Row");
        row.selected = i == 0;
        let mut cell = n("Cell");
        let mut title = n("StaticText");
        title.value = Some(format!(
            "Note {i}: meeting notes and a longer first line that goes on"
        ));
        let mut date = n("StaticText");
        date.value = Some("Yesterday".into());
        cell.children = vec![wrap(vec![title, date]), n("Image")];
        row.children = vec![cell];
        list.children.push(row);
    }
    let mut editor = n("TextArea");
    editor.identifier = Some("editor".into());
    editor.value = Some("Meeting notes\nAgenda: budget, hiring, roadmap.".into());
    editor.focused = true;
    let mut lock = n("TextField");
    lock.title = Some("Password".into());
    lock.secure = true;
    lock.value = Some("hunter2-secret".into());
    let split = {
        let mut s = n("SplitGroup");
        s.children = vec![
            n("ScrollArea"),
            {
                let mut a = n("ScrollArea");
                a.children = vec![sidebar, n("ScrollBar")];
                a
            },
            n("Splitter"),
            {
                let mut a = n("ScrollArea");
                a.children = vec![list, n("ScrollBar")];
                a
            },
            n("Splitter"),
            {
                let mut a = n("ScrollArea");
                a.children = vec![wrap(vec![editor, lock])];
                a
            },
        ];
        s
    };
    let mut window = titled("Window", "Notes");
    window.children = vec![
        wrap(vec![toolbar]),
        split,
        titled("Button", "close"),
        titled("Button", "minimize"),
        titled("Button", "zoom"),
    ];
    let mut root = titled("Application", "Notes");
    root.children = vec![window, titled("MenuBar", "")];
    AxTree {
        app: fixture_app::app_id(),
        captured_unix_ms: 1,
        partial: false,
        pid: None,
        frontmost: true,
        window_title: Some("Notes".into()),
        root,
        cuts: Vec::new(),
    }
}

/// Bytes per token, from the one measured call in the README: the fixture
/// request "search for Maria" took 2,366 input tokens with the original
/// prompt. Recomputed here from the bytes of that same prompt, so the
/// token numbers below are estimates calibrated on one measurement.
fn bytes_per_token() -> f64 {
    let w = FixtureWorld::new();
    let tree = w.snapshot(&fixture_app::app_id()).unwrap();
    let sys = prompt::system_prompt(PlanBackend::Text);
    let turn = prompt::user_turn(
        &request("search for Maria"),
        Some(&tree),
        Default::default(),
    );
    (sys.len() + turn.len()) as f64 / 2_366.0
}

#[test]
fn turn_sizes_for_a_200_element_tree() {
    let tree = notes_like_tree();
    let size = tree.root.size();
    assert!((190..=230).contains(&size), "{size}");
    let bpt = bytes_per_token();
    let tok = |b: usize| (b as f64 / bpt).round() as usize;
    let req = request("make a new note called groceries");
    let old_sys = prompt::system_prompt(PlanBackend::Text);
    let new_sys =
        reflex_plan::session_config(PlanBackend::Text, &PlannerConfig::step_loop()).system;
    let old_turn = prompt::user_turn(&req, Some(&tree), Default::default());
    let new_turn = prompt::user_turn(&req, Some(&tree), PlannerConfig::step_loop().limits);
    let ok = prompt::feedback_text(1, &Feedback::Ok, None, 1, Default::default());
    let failed_old = prompt::feedback_text(
        1,
        &Feedback::CheckFailed("focused: no".into()),
        Some(&tree),
        1,
        Default::default(),
    );
    let failed_new = prompt::feedback_text(
        1,
        &Feedback::CheckFailed("focused: no".into()),
        Some(&tree),
        1,
        PlannerConfig::step_loop().limits,
    );
    println!("bytes per token (calibrated): {bpt:.2}");
    println!("tree elements: {size}");
    for (name, old, new) in [
        ("system prompt", old_sys.len(), new_sys.len()),
        (
            "first turn (request + tree)",
            old_turn.len(),
            new_turn.len(),
        ),
        (
            "check-failed turn (fresh tree)",
            failed_old.len(),
            failed_new.len(),
        ),
        ("ok feedback", ok.len(), ok.len()),
    ] {
        println!(
            "{name}: {old} B ~{} tok -> {new} B ~{} tok",
            tok(old),
            tok(new)
        );
    }
    if std::env::var_os("SHOW_TURN").is_some() {
        println!("{new_turn}");
    }
    // Compact trees keep every labeled element and cost far less.
    assert!(
        new_turn.len() * 2 < old_turn.len(),
        "{} vs {}",
        new_turn.len(),
        old_turn.len()
    );
    assert!(new_sys.len() < old_sys.len());
    for needle in [
        "\"New Note\"",
        "#notes-list",
        "Note 21",
        "#editor",
        "focused",
        "secure",
        "selected",
    ] {
        assert!(new_turn.contains(needle), "{needle} missing:\n{new_turn}");
    }
    // Secure values never, in either rendering.
    for text in [&old_turn, &new_turn, &failed_old, &failed_new] {
        assert!(!text.contains("hunter2"));
    }
}

#[test]
fn a_goal_only_the_source_can_answer_is_refused() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[r#"{"goal": "window.minimized"}"#]));
    p.push_turn(turn(&[
        r#"{"goal": "!hidden(fixture) && exists(id=search)"}"#,
    ]));
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, TYPE_MARIA, OPEN_ROW, DONE]));
    let config = PlannerConfig {
        max_invalid_lines: 100,
        ..PlannerConfig::step_loop()
    };
    let r = run(&p, config, world(), false, "open Maria");
    r.result.expect("the tree-checkable goal is reached");
    let stats = r.planner.last_stats();
    assert_eq!(stats.invalid_lines, 2, "{:?}", stats.rejections);
    assert!(stats.rejections[0].contains("checkable on the app's tree"));
    assert_eq!(stats.goal_reached, Some(true));
}

#[test]
fn an_app_off_the_plan_list_is_refused_before_anything_is_sent() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[GOAL_MARIA, FOCUS, DONE]));
    let config = PlannerConfig {
        plan_apps: Some(vec!["some.other.app".into()]),
        ..PlannerConfig::step_loop()
    };
    let w = world();
    let planner = TextPlanner::new(Arc::new(p.clone()), config);
    planner.connect(&CancelToken::new()).expect("connect");
    let sent_before = p.log().len();
    let r = planner.plan(
        &request("open Maria"),
        &Screen(w.clone()),
        &CancelToken::new(),
        &mut |_| Feedback::Ok,
    );
    let err = r.expect_err("refused");
    assert_eq!(
        err,
        PlanError::NotAllowed {
            app: Some(fixture_app::app_id())
        }
    );
    assert_eq!(err.outcome(), reflex_types::outcome::PLAN_NOT_ALLOWED);
    assert_eq!(p.log().len(), sent_before, "nothing was sent");
    assert_eq!(p.commits(), 0);
    assert!(w.action_log().is_empty());

    // On the list (case ignored), the same request runs.
    let config = PlannerConfig {
        plan_apps: Some(vec![fixture_app::app_id().as_str().to_uppercase()]),
        ..PlannerConfig::step_loop()
    };
    let r = run(&p, config, w, false, "open Maria");
    assert!(!matches!(r.result, Err(PlanError::NotAllowed { .. })));
}
