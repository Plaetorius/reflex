//! Tests execution trace metadata, verification, and secure value scrubbing.
use reflex_plan::{Execution, TraceBuilder, TraceError};
use reflex_types::{
    AppId, AxNode, AxTree, CheckKind, CheckRecord, Clocks, LlmUsage, PlanBackend, PlanStep,
    PlanTiming, StepAction,
};

fn step() -> PlanStep {
    PlanStep {
        action: StepAction::Press("cmd+k".into()),
        slots: Default::default(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    }
}
fn check(kind: CheckKind, passed: bool) -> CheckRecord {
    CheckRecord {
        predicate: "focused(id=search)".into(),
        kind,
        passed,
    }
}
fn tree() -> AxTree {
    let mut secure = AxNode::new("TextField");
    secure.secure = true;
    secure.value = Some("hunter2".into());
    let mut root = AxNode::new("Application");
    root.children.push(secure);
    AxTree {
        app: "fixture".into(),
        captured_unix_ms: 1,
        partial: false,
        pid: None,
        frontmost: true,
        window_title: None,
        root,
        cuts: Vec::new(),
    }
}

#[test]
fn verified_requires_nonempty_all_passing_predicate_checks() {
    let mut b = TraceBuilder::new("request", Some(AppId::from("fixture")), PlanBackend::Text);
    let a = b.push_step(step(), PlanTiming::default());
    let c = b.push_step(step(), PlanTiming::default());
    b.record(
        a,
        Execution {
            check: Some(check(CheckKind::Predicate, true)),
            ..Default::default()
        },
    )
    .unwrap();
    b.record(
        c,
        Execution {
            check: Some(check(CheckKind::Predicate, true)),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(b.finish(LlmUsage::default()).verified());
    for mode in 0..3 {
        let mut b = TraceBuilder::new("x", None, PlanBackend::Text);
        let i = b.push_step(step(), PlanTiming::default());
        if mode == 0 {
            b.record(
                i,
                Execution {
                    check: Some(check(CheckKind::Predicate, false)),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        if mode == 1 {
            b.record(
                i,
                Execution {
                    check: Some(check(CheckKind::Model, true)),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        assert!(!b.finish(LlmUsage::default()).verified());
    }
    assert!(!TraceBuilder::new("x", None, PlanBackend::Text)
        .finish(LlmUsage::default())
        .verified());
}

#[test]
fn trace_preserves_metadata_fills_clocks_scrubs_secure_values_and_rejects_unknown_index() {
    let mut b = TraceBuilder::new(
        "find it",
        Some(AppId::from("fixture")),
        PlanBackend::Realtime,
    );
    assert_eq!(
        b.record(0, Execution::default()),
        Err(TraceError::NoStep(0))
    );
    let i = b.push_step(
        step(),
        PlanTiming {
            observation_us: Some(11),
            transport_us: Some(12),
            inference_us: Some(13),
        },
    );
    b.record(
        i,
        Execution {
            before: Some(tree()),
            after: Some(tree()),
            check: Some(check(CheckKind::Predicate, true)),
            clocks: Clocks {
                dispatch_us: Some(14),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let usage = LlmUsage {
        calls: 2,
        tokens_in: 3,
        tokens_out: 4,
        cost_usd: None,
    };
    let t = b.finish(usage);
    assert_eq!(t.request, "find it");
    assert_eq!(t.app.as_ref().map(|app| app.as_str()), Some("fixture"));
    assert_eq!(t.backend, PlanBackend::Realtime);
    assert_eq!(t.usage, usage);
    assert_eq!(t.steps[0].clocks.observation_us, Some(11));
    assert_eq!(t.steps[0].clocks.transport_us, Some(12));
    assert_eq!(t.steps[0].clocks.inference_us, Some(13));
    assert_eq!(t.steps[0].clocks.dispatch_us, Some(14));
    for tree in [
        t.steps[0].before.as_ref().unwrap(),
        t.steps[0].after.as_ref().unwrap(),
    ] {
        assert_eq!(tree.root.children[0].value, None);
    }
}
