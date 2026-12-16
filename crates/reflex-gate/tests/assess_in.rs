#![doc = "`SafetyGate::assess_in`: the context picks the surface; anything unknown judges as `assess`."]

use reflex_gate::{Surface, WordGate};
use reflex_types::{GateContext, GateInput, SafetyGate, Selector, StepAction, Verdict};

fn read(title: &str) -> GateInput {
    let mut i = GateInput::new(StepAction::AxPress(
        Selector::role("Button").with_title(title),
    ));
    i.target_role = Some("Button".into());
    i.target_secure = Some(false);
    i.context = Some(String::new());
    i
}

fn ctx(bundle: Option<&str>, web: Option<bool>) -> GateContext {
    GateContext {
        bundle_id: bundle.map(str::to_owned),
        in_web_area: web,
    }
}

#[test]
fn a_known_native_context_is_assess_on_native() {
    let gate = WordGate::new();
    let input = read("Remove filter");
    let c = ctx(Some("com.example.native"), Some(false));
    assert_eq!(
        gate.assess_in(&input, &c),
        gate.assess_on(&input, Surface::Native)
    );
    assert_eq!(gate.assess_in(&input, &c).verdict, Verdict::Allow);
}

#[test]
fn any_unknown_or_web_fact_is_judged_as_assess() {
    let gate = WordGate::new();
    for title in ["Remove filter", "Delete", "Payments", "Cancel"] {
        let input = read(title);
        for c in [
            GateContext::default(),
            ctx(Some("com.example.native"), None),
            ctx(None, Some(false)),
            ctx(Some("com.example.native"), Some(true)),
            ctx(Some("com.google.Chrome"), Some(false)),
        ] {
            let d = gate.assess_in(&input, &c);
            assert_eq!(d.verdict, gate.assess(&input).verdict, "{title} {c:?}");
        }
    }
}
