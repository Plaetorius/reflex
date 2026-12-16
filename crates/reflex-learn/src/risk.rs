//! The risk of each step of a trace, decided without a model.
//!
//! A step is risky when tier 3 declared a risk label for it, or when the
//! safety gate, asked again about the step as it ran, would confirm it.
//! The learner gives every risky step a risk label in the routine, and the
//! model's output must keep each one: a declared label always makes the
//! gate confirm, so a learned routine with an irreversible step asks every
//! time it runs, whatever its status.

use reflex_types::{
    AxNode, AxTree, GateInput, SafetyGate, Selector, StepAction, Trace, TraceStep, Verdict,
};

/// Longest risk label the learner writes.
const MAX_LABEL: usize = 40;

/// The risk label each step of `trace` must carry in a learned routine,
/// `None` for a step that is not risky. Deterministic: tier 3's label when
/// it gave one, otherwise a label made from the gate's first reason when
/// the gate confirms the step.
pub fn step_risks(trace: &Trace, gate: &dyn SafetyGate) -> Vec<Option<String>> {
    trace.steps.iter().map(|s| step_risk(s, gate)).collect()
}

fn step_risk(ts: &TraceStep, gate: &dyn SafetyGate) -> Option<String> {
    let declared = ts
        .step
        .risk
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(sanitize);
    let decision = gate.assess(&gate_input(ts, declared.clone()));
    match (declared, decision.verdict) {
        (Some(label), _) => Some(label),
        (None, Verdict::Confirm) => Some(
            decision
                .reasons
                .first()
                .map(|r| sanitize(r))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| "confirm".to_owned()),
        ),
        (None, Verdict::Allow) => None,
    }
}

/// Lowercase, only letters, digits, `:`, `_` and `-`, bounded.
fn sanitize(label: &str) -> String {
    label
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(MAX_LABEL)
        .collect()
}

/// What the gate is shown: the step's action with its slot values, and
/// what the state before the step says about its target.
fn gate_input(ts: &TraceStep, declared: Option<String>) -> GateInput {
    let values = reflex_plan::slot_values(&ts.step);
    let action = ts
        .step
        .action
        .render(&values)
        .unwrap_or_else(|_| ts.step.action.clone());
    let mut input = GateInput::new(action.clone());
    input.declared_risk = declared;
    let selector: Option<&Selector> = match &action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. } => Some(s),
        _ => None,
    };
    if let Some(s) = selector {
        input.target_label = s.title.clone().or_else(|| s.title_contains.clone());
        input.target_role = s.role.clone();
    }
    let node = ts.before.as_ref().and_then(|t| target_node(t, &action));
    if let Some(n) = node {
        input.target_label = n.title.clone().or(input.target_label);
        input.target_role = Some(n.role.clone());
        input.target_secure = Some(n.secure);
    }
    input
}

fn target_node<'a>(tree: &'a AxTree, action: &StepAction) -> Option<&'a AxNode> {
    match action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. } => tree.root.find(s),
        StepAction::Type(_) | StepAction::Press(_) => tree.root.focused_node(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use reflex_gate::WordGate;

    #[test]
    fn declared_risk_is_kept_and_the_gate_adds_risk_it_finds() {
        let gate = WordGate::new();
        let mut send = plan_step(
            StepAction::AxPress(Selector::id("send").with_title("Send")),
            "exists(id=transcript)",
        );
        let search = plan_step(press("cmd+k"), "focused(id=search)");
        let trace = verified_trace("x", vec![search.clone(), send.clone()]);
        let risks = step_risks(&trace, &gate);
        assert_eq!(risks[0], None);
        assert!(risks[1].as_deref().unwrap().contains("send"), "{risks:?}");

        send.risk = Some("Send".into());
        let trace = verified_trace("x", vec![search, send]);
        assert_eq!(step_risks(&trace, &gate)[1].as_deref(), Some("send"));
    }

    #[test]
    fn a_gate_that_allows_everything_cannot_remove_a_declared_risk() {
        let mut step = plan_step(press("return"), "exists(id=transcript)");
        step.risk = Some("post".into());
        let trace = verified_trace("x", vec![step]);
        assert_eq!(step_risks(&trace, &AllowAll)[0].as_deref(), Some("post"));
    }

    #[test]
    fn labels_are_sanitized() {
        assert_eq!(sanitize("Word:Send Now!"), "word:send-now-");
        assert_eq!(sanitize(&"x".repeat(100)).len(), MAX_LABEL);
    }
}
