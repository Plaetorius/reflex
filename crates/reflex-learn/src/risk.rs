//! The risk of each step of a trace, decided without a model.
//!
//! A step is risky when any of these holds, and no model can lower it:
//!
//! - tier 3 declared a risk label for it;
//! - the gate confirmed it when it ran (the decision the executor
//!   recorded, [`TraceStep::gate`]);
//! - no decision was recorded (unknown fails closed);
//! - the gate, asked again on the state before the step, with the same
//!   dialog context the executor gives it ([`reflex_ax::dialog_context`]),
//!   confirms it.
//!
//! The learner gives every risky step a risk label in the routine, and the
//! model's output must keep each one: a declared label always makes the
//! gate confirm, so a learned routine with an irreversible step asks every
//! time it runs, whatever its status.

use reflex_types::{
    AxNode, GateDecision, GateInput, SafetyGate, Selector, StepAction, Trace, TraceStep, Verdict,
};

/// Longest risk label the learner writes.
const MAX_LABEL: usize = 40;

/// Label of a step whose live gate decision was not recorded.
pub const UNRECORDED: &str = "gate:unrecorded";

/// The risk label each step of `trace` must carry in a learned routine,
/// `None` for a step that is not risky. Deterministic.
pub fn step_risks(trace: &Trace, gate: &dyn SafetyGate) -> Vec<Option<String>> {
    trace.steps.iter().map(|s| step_risk(s, gate)).collect()
}

/// A label from a confirming decision: its first reason, sanitized.
fn label_of(decision: &GateDecision) -> String {
    decision
        .reasons
        .first()
        .map(|r| sanitize(r))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "confirm".to_owned())
}

fn step_risk(ts: &TraceStep, gate: &dyn SafetyGate) -> Option<String> {
    let declared = ts
        .step
        .risk
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(sanitize);
    if let Some(label) = declared {
        return Some(label);
    }
    // What the gate decided live. Missing is unknown: risky.
    match &ts.gate {
        None => return Some(UNRECORDED.to_owned()),
        Some(d) if d.verdict == Verdict::Confirm => return Some(label_of(d)),
        Some(_) => {}
    }
    // Allowed live; the gate asked again may still confirm (raise only).
    let now = gate.assess(&gate_input(ts));
    (now.verdict == Verdict::Confirm).then(|| label_of(&now))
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
/// what the state before the step says about its target and the dialog
/// around it. Without a complete tree the context is `None`, the gate's
/// fail-closed value.
fn gate_input(ts: &TraceStep) -> GateInput {
    let values = reflex_plan::slot_values(&ts.step);
    let action = ts
        .step
        .action
        .render(&values)
        .unwrap_or_else(|_| ts.step.action.clone());
    let mut input = GateInput::new(action.clone());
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
    let complete = ts.before.as_ref().filter(|t| !t.partial);
    let path = complete.and_then(|t| target_path(&t.root, &action));
    input.context = match (complete, &path) {
        (Some(t), Some(p)) => reflex_ax::dialog_context(&t.root, Some(p)),
        _ => None,
    };
    let node = complete
        .zip(path.as_deref())
        .and_then(|(t, p)| t.root.at_path(p));
    if let Some(n) = node {
        input.target_label = n.title.clone().or(input.target_label);
        input.target_role = Some(n.role.clone());
        input.target_secure = Some(n.secure);
    }
    input
}

/// Where the action lands in `root`, as the executor finds it: the node
/// the selector addresses, or the focused node for keys and typed text.
/// `None` when it cannot be told.
fn target_path(root: &AxNode, action: &StepAction) -> Option<Vec<usize>> {
    match action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. } => {
            // An empty selector would match the root: never a target.
            (!s.is_empty()).then(|| root.find_path(s)).flatten()
        }
        StepAction::Type(_) | StepAction::Press(_) => focused_path(root),
        _ => None,
    }
}

/// The path of the node [`AxNode::focused_node`] returns: the last focused
/// node in document order.
fn focused_path(root: &AxNode) -> Option<Vec<usize>> {
    fn go(n: &AxNode, path: &mut Vec<usize>, found: &mut Option<Vec<usize>>) {
        if n.focused {
            *found = Some(path.clone());
        }
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            go(c, path, found);
            path.pop();
        }
    }
    let mut found = None;
    go(root, &mut Vec::new(), &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use reflex_gate::WordGate;

    use reflex_types::{AxNode, AxTree};

    fn ok_button() -> AxNode {
        let mut ok = AxNode::new("Button");
        ok.title = Some("OK".into());
        ok
    }

    fn ok_step() -> reflex_types::PlanStep {
        plan_step(
            StepAction::AxPress(Selector::role("Button").with_title("OK")),
            "exists(role=Window)",
        )
    }

    fn risk_on(before: AxTree) -> Option<String> {
        let (trace, _) = traced("x", vec![(ok_step(), Some(before))]);
        step_risks(&trace, &WordGate::new()).remove(0)
    }

    #[test]
    fn the_dialog_around_the_target_reaches_the_gate() {
        // "OK" in a plain standard window: known context, harmless.
        assert_eq!(risk_on(tree(vec![ok_button()])), None);
        // "OK" in a sheet that says "Delete permanently?": a delete.
        let mut sheet = AxNode::new("Sheet");
        let mut text = AxNode::new("StaticText");
        text.value = Some("Delete permanently?".into());
        sheet.children = vec![text, ok_button()];
        let risk = risk_on(tree(vec![sheet]));
        assert!(risk.is_some(), "{risk:?}");
        // A partial tree: the context is unknown, the gate fails closed.
        let mut partial = tree(vec![ok_button()]);
        partial.partial = true;
        assert!(risk_on(partial).is_some());
    }

    #[test]
    fn the_live_gate_decision_is_never_lowered_and_missing_is_risky() {
        let rec = crate::TraceRecorder::new("r", "x", None, reflex_types::PlanBackend::Text, None);
        let check = || {
            Some(reflex_types::CheckRecord {
                predicate: "exists(role=Window)".into(),
                kind: reflex_types::CheckKind::Predicate,
                passed: true,
            })
        };
        let confirmed = GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["context:delete".into()],
            countdown_ms: 3000,
        };
        for gate in [Some(confirmed), None] {
            let i = rec
                .begin_step_with_tree(ok_step(), Default::default(), Some(tree(vec![ok_button()])))
                .unwrap();
            rec.end_step(i, check(), false, Default::default(), gate);
        }
        let (trace, _) = rec.finish(Default::default()).unwrap();
        // A gate that allows everything now cannot undo either.
        let risks = step_risks(&trace, &AllowAll);
        assert_eq!(risks[0].as_deref(), Some("context:delete"));
        assert_eq!(risks[1].as_deref(), Some(UNRECORDED));
    }

    #[test]
    fn a_bare_ok_is_judged_without_known_context_so_it_confirms() {
        // With no dialog context the gate must treat "OK" as unknown and
        // confirm: the learner never passes `Some("")` (no dialog) unproven.
        let ok = plan_step(
            StepAction::AxPress(Selector::role("Button").with_title("OK")),
            "exists(role=Window)",
        );
        let (trace, _) = verified_trace("x", vec![ok]);
        assert!(step_risks(&trace, &WordGate::new())[0].is_some());
    }

    #[test]
    fn declared_risk_is_kept_and_the_gate_adds_risk_it_finds() {
        let gate = WordGate::new();
        let mut send = plan_step(
            StepAction::AxPress(Selector::id("send").with_title("Send")),
            "exists(id=transcript)",
        );
        let search = plan_step(press("cmd+k"), "focused(id=search)");
        let (trace, _) = verified_trace("x", vec![search.clone(), send.clone()]);
        let risks = step_risks(&trace, &gate);
        assert_eq!(risks[0], None);
        assert!(risks[1].as_deref().unwrap().contains("send"), "{risks:?}");

        send.risk = Some("Send".into());
        let (trace, _) = verified_trace("x", vec![search, send]);
        assert_eq!(step_risks(&trace, &gate)[1].as_deref(), Some("send"));
    }

    #[test]
    fn a_gate_that_allows_everything_cannot_remove_a_declared_risk() {
        let mut step = plan_step(press("return"), "exists(id=transcript)");
        step.risk = Some("post".into());
        let (trace, _) = verified_trace("x", vec![step]);
        assert_eq!(step_risks(&trace, &AllowAll)[0].as_deref(), Some("post"));
    }

    #[test]
    fn labels_are_sanitized() {
        assert_eq!(sanitize("Word:Send Now!"), "word:send-now-");
        assert_eq!(sanitize(&"x".repeat(100)).len(), MAX_LABEL);
    }
}
