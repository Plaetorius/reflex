//! The window and context-menu calls any app may use, a plan that moves
//! from one app to another, and the opt-in record of the model's output.
//! On the scripted provider, with hand-built trees.

use reflex_plan::prompt::GLOBAL_CALLS_TEXT;
use reflex_plan::{
    session_config, PlanStats, PlannerConfig, ScriptedProvider, TextPlanner, Turn, Validator,
    GLOBAL_CALLS, SHOW_MENU_CALL, WINDOW_CALLS,
};
use reflex_types::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn call(name: &str, args: &[(&str, &str)]) -> PlanStep {
    PlanStep {
        action: StepAction::Call {
            name: name.into(),
            args: args
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
        },
        slots: Default::default(),
        expect: Some("exists(role=Window)".into()),
        risk: None,
        via: None,
        check: None,
    }
}

#[test]
fn the_names_are_the_executors() {
    for name in WINDOW_CALLS {
        assert!(
            reflex_act::system::WINDOW_CALL_NAMES.contains(name),
            "{name}"
        );
    }
    assert_eq!(SHOW_MENU_CALL, reflex_act::system::ELEMENT_SHOW_MENU);
    let mut all = vec![SHOW_MENU_CALL];
    all.extend(WINDOW_CALLS);
    assert_eq!(GLOBAL_CALLS, &all[..]);
}

#[test]
fn window_and_menu_calls_are_allowed_without_an_app_map() {
    let v = Validator::new(None, &[]).strict(true);
    for name in WINDOW_CALLS {
        v.step(&call(name, &[]))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            v.step(&call(name, &[("x", "1")])).is_err(),
            "{name} takes no args"
        );
    }
    v.step(&call(
        SHOW_MENU_CALL,
        &[("role", "Row"), ("title", "Report.txt")],
    ))
    .unwrap();
    v.step(&call(
        SHOW_MENU_CALL,
        &[("identifier", "file-3"), ("index", "1")],
    ))
    .unwrap();
    // A role alone is enough to open a menu (the first such element).
    v.step(&call(SHOW_MENU_CALL, &[("role", "TextArea")]))
        .unwrap();
    // Nothing at all, a blank role, a position or an unknown key: refused.
    for args in [
        vec![("role", " ")],
        vec![("title", "A"), ("x", "10")],
        vec![("title", "A"), ("index", "first")],
        vec![],
    ] {
        assert!(v.step(&call(SHOW_MENU_CALL, &args)).is_err(), "{args:?}");
    }
    // Calls that are not global still need the app map.
    for name in [
        "window.close",
        "window.new",
        "clipboard.copy",
        "evil.exfiltrate",
    ] {
        assert!(v.step(&call(name, &[])).is_err(), "{name}");
    }
}

#[test]
fn both_system_prompts_list_the_calls_and_the_hints() {
    for cfg in [PlannerConfig::default(), PlannerConfig::step_loop()] {
        let sys = session_config(PlanBackend::Text, &cfg).system;
        assert!(sys.contains(GLOBAL_CALLS_TEXT));
    }
    assert!(GLOBAL_CALLS_TEXT.contains("element.show_menu"));
    assert!(GLOBAL_CALLS_TEXT.contains("cmd+alt+v"));
    assert!(GLOBAL_CALLS_TEXT.contains("two apps"));
    assert!(GLOBAL_CALLS_TEXT.contains("never type a URL"));
    for name in WINDOW_CALLS {
        assert!(GLOBAL_CALLS_TEXT.contains(name), "{name}");
    }
}

// ----- A plan over two apps -----

/// Which app is in front: a launch of "beta" brings it forward.
#[derive(Default)]
struct Desk {
    beta: bool,
    typed: String,
}

fn app_tree(app: &str, title: &str, value: &str) -> AxTree {
    let mut field = AxNode::new("TextArea");
    field.identifier = Some("doc".into());
    field.focused = true;
    field.value = Some(value.into());
    let mut window = AxNode::new("Window");
    window.title = Some(title.into());
    window.children = vec![field];
    let mut root = AxNode::new("Application");
    root.title = Some(title.into());
    root.children = vec![window];
    AxTree {
        app: app.into(),
        captured_unix_ms: 1,
        partial: false,
        cuts: vec![],
        root,
        pid: Some(1),
        frontmost: true,
        window_title: Some(title.into()),
    }
}

struct Observe(Arc<Mutex<Desk>>);

impl Observer for Observe {
    fn tree(&self) -> Option<AxTree> {
        let d = self.0.lock().unwrap();
        Some(if d.beta {
            app_tree("beta", "Beta notes", &d.typed)
        } else {
            app_tree("alpha", "Alpha mail", "")
        })
    }
    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn two_app_plan(
    plan_apps: Option<Vec<String>>,
) -> (Result<LlmUsage, PlanError>, String, PlanStats) {
    let p = ScriptedProvider::new();
    p.push_turn(Turn::text(
        &[
            r#"{"goal": "value(id=doc) contains \"hello\""}"#,
            r#"{"action": {"launch": "beta"}, "expect": "frontmost(beta)"}"#,
            r#"{"done": true}"#,
            "",
        ]
        .join("\n"),
    ));
    p.push_turn(Turn::text(
        &[
            r#"{"action": {"type": "hello"}, "expect": "value(id=doc) contains \"hello\""}"#,
            r#"{"done": true}"#,
            "",
        ]
        .join("\n"),
    ));
    let planner = TextPlanner::new(
        Arc::new(p.clone()),
        PlannerConfig {
            plan_apps,
            ..PlannerConfig::step_loop()
        },
    );
    planner.connect(&CancelToken::new()).unwrap();
    let desk = Arc::new(Mutex::new(Desk::default()));
    let d = desk.clone();
    let mut on_event = |ev: PlanEvent| {
        if let PlanEvent::Step { step, .. } = ev {
            let mut d = d.lock().unwrap();
            match step.action {
                StepAction::Launch(_) => d.beta = true,
                StepAction::Type(t) => d.typed.push_str(&t),
                _ => {}
            }
        }
        Feedback::Ok
    };
    let request = PlanRequest {
        request: "in beta write hello".into(),
        now_unix_ms: 1,
        app: Some("alpha".into()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let r = planner.plan(&request, &Observe(desk), &CancelToken::new(), &mut on_event);
    (r, p.texts().join("\n"), planner.last_stats())
}

#[test]
fn a_plan_that_moves_to_an_allowed_app_reads_it_and_checks_the_goal_there() {
    let (r, texts, stats) = two_app_plan(Some(vec!["alpha".into(), "beta".into()]));
    r.expect("the goal holds in the app the plan ended in");
    assert_eq!(stats.goal_reached, Some(true));
    // The first turn had alpha's tree; after the launch the fresh tree
    // sent with goal_not_reached is beta's.
    assert!(texts.contains("Alpha mail"));
    assert!(texts.contains("Beta notes"), "{texts}");
}

#[test]
fn an_app_off_the_list_is_never_read() {
    let (r, texts, _) = two_app_plan(Some(vec!["alpha".into()]));
    assert!(r.is_err(), "the goal cannot be checked in beta");
    assert!(!texts.contains("Beta notes"));
    // No list: the request's app only, as before.
    let (_, texts, _) = two_app_plan(None);
    assert!(!texts.contains("Beta notes"));
}

// ----- The model's output, kept on request -----

#[test]
fn the_models_output_is_kept_only_when_asked_and_never_in_debug() {
    let secret_line = r#"{"reply": "Bench secret phrase"}"#;
    for keep in [false, true] {
        let p = ScriptedProvider::new();
        p.push_turn(Turn::chunked(
            &format!("{secret_line}\n{{\"done\": true}}\n"),
            5,
        ));
        let planner = TextPlanner::new(
            Arc::new(p.clone()),
            PlannerConfig {
                keep_model_output: keep,
                ..PlannerConfig::default()
            },
        );
        planner.connect(&CancelToken::new()).unwrap();
        let request = PlanRequest {
            request: "say something".into(),
            now_unix_ms: 1,
            app: Some("alpha".into()),
            backend: PlanBackend::Text,
            audio: None,
            app_map: None,
            show_only: false,
        };
        let desk = Arc::new(Mutex::new(Desk::default()));
        planner
            .plan(&request, &Observe(desk), &CancelToken::new(), &mut |_| {
                Feedback::Ok
            })
            .unwrap();
        let stats = planner.last_stats();
        assert!(!format!("{stats:?}").contains("Bench secret phrase"));
        match (keep, &stats.model_output) {
            (false, None) => {}
            (true, Some(out)) => {
                assert_eq!(out.turns.len(), 1);
                assert_eq!(out.turns[0], format!("{secret_line}\n{{\"done\": true}}\n"));
                assert!(!out.truncated);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn navigation_goes_through_open_and_its_url_checks() {
    let v = Validator::new(None, &[]).strict(true);
    let open = |url: &str| PlanStep {
        action: StepAction::Open(url.into()),
        slots: Default::default(),
        expect: Some("exists(role=Window)".into()),
        risk: None,
        via: None,
        check: None,
    };
    v.step(&open("https://example.org")).unwrap();
    for bad in ["javascript:alert(1)", "file:///etc/hosts", "example.org"] {
        assert!(v.step(&open(bad)).is_err(), "{bad}");
    }
}
