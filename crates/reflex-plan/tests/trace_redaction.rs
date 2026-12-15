//! Trace redaction on parsed predicates: secrets with quotes and
//! backslashes, secrets repeated in other slots or in `expect`, and key
//! presses that are control or invisible characters.

use reflex_plan::{Execution, TraceBuilder, Validator, REDACTED};
use reflex_types::{
    CheckKind, CheckRecord, PlanBackend, PlanStep, PlanTiming, Predicate, Selector, SlotValue,
    SlotValues, StepAction, TextOp, Trace,
};
use std::collections::BTreeMap;

/// A secret whose printed forms differ: it holds a quote and a backslash.
/// Each `zqN` marker is distinctive, so any surviving piece is caught.
const SECRET: &str = "zq1\"zq2\\zq3";
const PIECES: [&str; 3] = ["zq1", "zq2", "zq3"];

fn step(action: StepAction, slots: &[(&str, &str)], expect: Option<String>) -> PlanStep {
    PlanStep {
        action,
        slots: slots
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        expect,
        risk: None,
        via: None,
        check: None,
    }
}

/// The rendered predicate text the executor would record.
fn rendered(expect: &str, slots: &[(&str, &str)]) -> String {
    let values: SlotValues = slots
        .iter()
        .map(|(k, v)| (k.to_string(), SlotValue::Text(v.to_string())))
        .collect();
    expect
        .parse::<Predicate>()
        .unwrap()
        .render(&values)
        .unwrap()
        .to_string()
}

/// One step, recorded with a passing check, target security unknown.
fn trace_of(step: PlanStep, check: &str) -> Trace {
    let mut b = TraceBuilder::new("t", None, PlanBackend::Text);
    let i = b.push_step(step, PlanTiming::default());
    b.record(
        i,
        Execution {
            check: Some(CheckRecord {
                predicate: check.into(),
                kind: CheckKind::Predicate,
                passed: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    b.finish(Default::default())
}

fn assert_clean(trace: &Trace, pieces: &[&str]) {
    let json = serde_json::to_string(trace).unwrap();
    let debug = format!("{trace:?}");
    for piece in pieces {
        assert!(!json.contains(piece), "{piece} survives in {json}");
        assert!(!debug.contains(piece), "{piece} survives in {debug}");
    }
}

#[test]
fn a_secret_with_a_quote_and_a_backslash_does_not_survive_escaping() {
    // Placeholder-only text.
    let slots = [("pw", SECRET)];
    let expect = "focused.value == {pw}";
    let check = rendered(expect, &slots);
    assert!(check.contains("zq2"), "the fixture must hold the secret");
    let trace = trace_of(
        step(StepAction::Type("{pw}".into()), &slots, Some(expect.into())),
        &check,
    );
    assert_clean(&trace, &PIECES);
    let s = &trace.steps[0];
    assert_eq!(s.step.action, StepAction::Type("{pw}".into()));
    assert_eq!(s.step.slots["pw"], REDACTED);
    // `expect` and the check both store the predicate with its value
    // operand masked: the template survives in the action.
    let masked = expect.parse::<Predicate>().unwrap().redacted().to_string();
    assert_eq!(s.step.expect.as_deref(), Some(masked.as_str()));
    assert_eq!(s.check.as_ref().unwrap().predicate, masked);

    // Literal text, with the secret printed in the predicate.
    let value = Predicate::Value {
        target: Selector::id("pw"),
        op: TextOp::Equals,
        text: SECRET.into(),
    }
    .to_string();
    let trace = trace_of(
        step(StepAction::Type(SECRET.into()), &[], Some(value.clone())),
        &value,
    );
    assert_clean(&trace, &PIECES);
    assert_eq!(
        trace.steps[0].step.action,
        StepAction::Type(REDACTED.into())
    );
}

#[test]
fn a_secret_repeated_in_another_slot_is_redacted_there_too() {
    let slots = [
        ("pw", "zq5pass"),
        ("note", "remember zq5pass please"),
        ("who", "Maria"),
    ];
    let trace = trace_of(step(StepAction::Type("{pw}".into()), &slots, None), "");
    let s = &trace.steps[0].step.slots;
    assert_eq!(s["pw"], REDACTED);
    assert_eq!(s["note"], REDACTED);
    assert_eq!(s["who"], "Maria");
    assert_clean(&trace, &["zq5"]);

    // Text that is not placeholder-only: every slot value goes.
    let trace = trace_of(step(StepAction::Type("pin {pw}".into()), &slots, None), "");
    assert!(trace.steps[0].step.slots.values().all(|v| v == REDACTED));
    assert_clean(&trace, &["zq5", "Maria"]);
}

#[test]
fn a_secret_inside_expect_is_removed() {
    // Literal typed text named again in a title check.
    let expect = "window.title contains zq7secret && exists(title=\"zq7secret\")";
    let trace = trace_of(
        step(
            StepAction::Type("zq7secret".into()),
            &[],
            Some(expect.into()),
        ),
        expect,
    );
    assert_clean(&trace, &["zq7"]);
    assert!(trace.steps[0]
        .step
        .expect
        .as_deref()
        .unwrap()
        .parse::<Predicate>()
        .is_ok());

    // Placeholder-only text whose expect repeats the value literally.
    let slots = [("pw", "zq8s")];
    let expect = "exists(title=\"zq8s\") || focused.value == {pw}";
    let trace = trace_of(
        step(StepAction::Type("{pw}".into()), &slots, Some(expect.into())),
        &rendered(expect, &slots),
    );
    assert_clean(&trace, &["zq8"]);
}

#[test]
fn an_unparsable_predicate_becomes_the_marker() {
    let trace = trace_of(
        step(
            StepAction::Type("zq6".into()),
            &[],
            Some("(( zq6 ==".into()),
        ),
        "(( zq6 ==",
    );
    assert_eq!(trace.steps[0].step.expect.as_deref(), Some(REDACTED));
    assert_eq!(trace.steps[0].check.as_ref().unwrap().predicate, REDACTED);
    assert_clean(&trace, &["zq6"]);
}

#[test]
fn a_target_known_not_secure_keeps_everything() {
    let slots = [("who", "Maria")];
    let mut b = TraceBuilder::new("t", None, PlanBackend::Text);
    let i = b.push_step(
        step(
            StepAction::Type("{who}".into()),
            &slots,
            Some("focused.value == {who}".into()),
        ),
        PlanTiming::default(),
    );
    b.record(
        i,
        Execution {
            check: Some(CheckRecord {
                predicate: rendered("focused.value == {who}", &slots),
                kind: CheckKind::Predicate,
                passed: true,
            }),
            target_secure: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    let trace = b.finish(Default::default());
    assert_eq!(trace.steps[0].step.slots["who"], "Maria");
    assert!(trace.steps[0]
        .check
        .as_ref()
        .unwrap()
        .predicate
        .contains("Maria"));
}

#[test]
fn key_presses_of_control_or_invisible_characters_are_rejected() {
    let v = Validator::new(None, &[]);
    for chord in [
        "\n",
        "\r",
        "\t",
        "cmd+\u{200B}",
        "\u{FEFF}",
        "shift+\u{202E}",
    ] {
        let s = step(StepAction::Press(chord.into()), &[], None);
        let err = v
            .step(&s)
            .expect_err(&format!("{chord:?} should be refused"));
        assert!(err.0.starts_with("press:"), "{}", err.0);
    }
    for chord in ["return", "cmd+k", "a", "alt+e"] {
        assert!(v
            .step(&step(StepAction::Press(chord.into()), &[], None))
            .is_ok());
    }
}

/// One literal secret typed, then checked through `expect` alone.
fn expect_trace(expect: &str) -> Trace {
    trace_of(
        step(StepAction::Type(SECRET.into()), &[], Some(expect.into())),
        expect,
    )
}

/// Prints a predicate built on the typed text, so quoting is the parser's.
fn printed(p: Predicate) -> String {
    let s = p.to_string();
    assert!(s.contains("zq2"), "the fixture must hold the secret: {s}");
    s
}

#[test]
fn a_secret_in_an_exists_title_is_masked() {
    let p = printed(Predicate::Exists(
        Selector::role("AXButton").with_title(&format!("hello {SECRET}")),
    ));
    let trace = expect_trace(&p);
    assert_clean(&trace, &PIECES);
    assert!(trace.steps[0]
        .step
        .expect
        .as_deref()
        .unwrap()
        .contains(REDACTED));
}

#[test]
fn a_secret_in_a_window_title_is_masked() {
    let p = printed(Predicate::WindowTitle {
        op: TextOp::Contains,
        text: SECRET.into(),
    });
    let trace = expect_trace(&p);
    assert_clean(&trace, &PIECES);
    assert_eq!(
        trace.steps[0].check.as_ref().unwrap().predicate,
        trace.steps[0].step.expect.clone().unwrap()
    );
}

#[test]
fn a_secret_in_a_value_selector_title_is_masked() {
    let p = printed(Predicate::Value {
        target: Selector::role("AXTextField").with_title(SECRET),
        op: TextOp::Equals,
        text: "x".into(),
    });
    let trace = expect_trace(&p);
    assert_clean(&trace, &PIECES);
    let stored = trace.steps[0].step.expect.as_deref().unwrap();
    assert!(stored.parse::<Predicate>().is_ok(), "{stored}");
}
