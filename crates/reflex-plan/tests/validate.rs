//! Tests plan step, annotation, slot, and URL validation.
use reflex_plan::{slot_values, url_scheme, Validator};
use reflex_types::{Annotation, AnnotationKind, AppMap, PlanStep, Selector, StepAction};
use std::collections::BTreeMap;

fn step(action: StepAction) -> PlanStep {
    PlanStep {
        action,
        slots: BTreeMap::new(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    }
}
fn map(schemes: Vec<String>) -> AppMap {
    serde_json::from_value(serde_json::json!({"app":"fixture","bundle_id":"dev.reflex.fixture","url_schemes":schemes,"routines":[{"id":"fixture.send","triggers":["send {text}"],"slots":{"text":{"type":"String"}},"reversible":false,"routes":[{"via":"api","call":"fixture.send_message","args":{"text":"{text}"}}]}]})).unwrap()
}
fn validator() -> Validator {
    Validator::new(Some(&map(vec!["reflexfixture".into()])), &[])
}

#[test]
fn validates_supported_actions_slots_expectations_and_urls() {
    let v = validator();
    let mut s = step(StepAction::Press("cmd+k".into()));
    assert!(v.step(&s).is_ok());
    s = step(StepAction::Type("{person}".into()));
    s.slots.insert("person".into(), "Maria".into());
    assert!(v.step(&s).is_ok());
    for url in [
        "reflexfixture://user?id={id}",
        "https://example.com/search?q={q}",
    ] {
        let mut s = step(StepAction::Open(url.into()));
        s.slots.insert(
            if url.contains("{id}") { "id" } else { "q" }.into(),
            "U3".into(),
        );
        assert!(v.step(&s).is_ok());
    }
    assert!(v
        .step(&step(StepAction::Call {
            name: "fixture.send_message".into(),
            args: BTreeMap::new()
        }))
        .is_ok());
    let mut s = step(StepAction::Press("cmd+k".into()));
    s.expect = Some("value(id=search) contains {person}".into());
    s.slots.insert("person".into(), "Maria".into());
    assert!(v.step(&s).is_ok());
    let mut s = step(StepAction::Press("cmd+k".into()));
    s.risk = Some("send".into());
    assert!(v.step(&s).is_ok());
    assert_eq!(s.risk.as_deref(), Some("send"));
}

#[test]
fn rejects_malformed_or_unauthorized_steps_and_annotations() {
    let v = validator();
    for action in [
        StepAction::Press("hyper+k".into()),
        StepAction::Press("cmd+bogus".into()),
        StepAction::Open("file:///etc/passwd".into()),
        StepAction::Open("javascript:alert(1)".into()),
        StepAction::Open("data:text/html,x".into()),
        StepAction::Open("otherapp://x".into()),
        StepAction::Call {
            name: "other.call".into(),
            args: BTreeMap::new(),
        },
        StepAction::AxPress(Selector::default()),
    ] {
        assert!(v.step(&step(action)).is_err());
    }
    let mut s = step(StepAction::Press("cmd+k".into()));
    s.expect = Some("focused(".into());
    assert!(v.step(&s).is_err());
    s.expect = Some("focused(id={missing})".into());
    assert!(v.step(&s).is_err());
    assert!(v.step(&step(StepAction::Type("{person}".into()))).is_err());
    assert!(Validator::new(None, &[])
        .step(&step(StepAction::Call {
            name: "fixture.send_message".into(),
            args: BTreeMap::new()
        }))
        .is_err());
    assert!(v
        .annotation(&Annotation {
            kind: AnnotationKind::Circle,
            app: None,
            target: Selector::default(),
            text: None
        })
        .is_err());
}

#[test]
fn denied_url_schemes_cannot_be_added_and_extra_schemes_work() {
    for scheme in ["file", "javascript"] {
        let v = Validator::new(Some(&map(vec![scheme.into()])), &[scheme.into()]);
        assert!(v
            .step(&step(StepAction::Open(format!("{scheme}:///x"))))
            .is_err());
    }
    let v = Validator::new(None, &["myapp".into()]);
    assert!(v.step(&step(StepAction::Open("myapp://x".into()))).is_ok());
    assert_eq!(url_scheme("HTTPS://x").as_deref(), Some("https"));
    assert_eq!(url_scheme("no scheme"), None);
}

#[test]
fn slot_values_cannot_rewrite_url_authority_or_predicate_structure() {
    let v = validator();
    for hostile in ["x@evil.com/../", "//evil.com", "?a=b#c"] {
        let mut s = step(StepAction::Open("https://example.com/u/{v}".into()));
        s.slots.insert("v".into(), hostile.into());
        if v.step(&s).is_ok() {
            assert!(
                matches!(s.action.render(&slot_values(&s)).unwrap(),StepAction::Open(u) if u.starts_with("https://example.com/u/"))
            );
        }
    }
    for value in ["javascript:alert(1)", "reflexfixture://x"] {
        let mut s = step(StepAction::Open("{url}".into()));
        s.slots.insert("url".into(), value.into());
        assert!(v.step(&s).is_err());
    }
    let mut s = step(StepAction::Open("{url}".into()));
    s.slots.insert("url".into(), "https://example.com".into());
    assert!(v.step(&s).is_ok());
    let hostile = "x\" || exists(role=Button";
    let mut s = step(StepAction::Press("cmd+k".into()));
    s.expect = Some("window.title contains {t}".into());
    s.slots.insert("t".into(), hostile.into());
    assert!(v.step(&s).is_ok());
    let rendered = s
        .expect
        .as_ref()
        .unwrap()
        .parse::<reflex_types::Predicate>()
        .unwrap()
        .render(&slot_values(&s))
        .unwrap();
    assert!(
        matches!(rendered,reflex_types::Predicate::WindowTitle{ ref text, .. } if text==hostile)
    );
}
