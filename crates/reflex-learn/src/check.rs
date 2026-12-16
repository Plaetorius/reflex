//! Strict checks of a routine a model lifted from a trace.
//!
//! The model's answer is untrusted. It is accepted only when every rule
//! below holds; otherwise it is rejected whole and nothing is stored.
//!
//! - It passes [`Routine::validate`] with no fatal issue (the same entry
//!   point the store uses for map files: `reflex-store` only partitions its
//!   result).
//! - It has one route, with exactly as many steps as the trace performed,
//!   and step `i`, rendered with the slot values the model claims for this
//!   request, is the action the trace performed at step `i`. No step may be
//!   added, dropped or changed.
//! - Every step keeps the deterministic check that passed in the trace
//!   (same predicate once rendered). No step may be unchecked or checked by
//!   a model.
//! - Every risky step (see [`crate::step_risks`]) keeps its risk label.
//! - Typed text is a slot placeholder and nothing else.
//! - The goal is one of the step checks, so it adds no screen text.
//! - One trigger, filled with the claimed slot values, reproduces the
//!   request; every claimed value is part of the request.
//! - No text of the routine holds a slot value of the request or of the
//!   trace, the name or an identifier of a resolved entity, other than as
//!   a `{slot}` placeholder. Titles and identifiers of controls the trace
//!   itself acted on are structure and may stay.
//!
//! The learner owns `id`, `source` (learned), `status` (shadow), `stats`,
//! `promotion`, `thresholds` and `valid_for`: whatever the model wrote
//! there is replaced. `reversible` is false whenever a step is risky.
//!
//! Rejection messages name steps and fields by position, never by the text
//! they hold, so they are safe to log.

use crate::promote::SlotFingerprint;
use reflex_plan::{slot_values, REDACTED};
use reflex_types::{
    placeholders, render, tokens, CheckKind, Predicate, Promotion, Route, Routine, RoutineId,
    SlotValue, SlotValues, Source, Stats, Status, StepAction, Thresholds, Token, Trace, ValidFor,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Most triggers a learned routine may have.
pub const MAX_TRIGGERS: usize = 8;
/// Most slots a learned routine may have.
pub const MAX_SLOTS: usize = 8;
/// Longest text the model may put in a trigger, example or binding, bytes.
pub const MAX_TEXT: usize = 200;
/// Longest step timeout the model may set, in milliseconds.
pub const MAX_TIMEOUT_MS: u64 = 60_000;

/// What the model returns: a routine and the slot values it read from this
/// request.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiftOutput {
    /// The proposed routine.
    pub routine: Routine,
    /// For each slot, the words of the request that fill it this time.
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
}

/// A lifted routine that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// The routine, in shadow, ready to store.
    pub routine: Routine,
    /// Fingerprint of this request's slot values, for the promotion rule
    /// "a replay with a different slot value". The values themselves are
    /// not kept.
    pub fingerprint: SlotFingerprint,
    /// Non-fatal validation issues.
    pub warnings: Vec<String>,
}

/// Lowercase words of `text`, single-spaced, punctuation dropped.
pub fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// True when the words of `needle` appear in `hay` as whole words. Both
/// normalized.
fn contains_words(hay: &str, needle: &str) -> bool {
    !needle.is_empty() && format!(" {hay} ").contains(&format!(" {needle} "))
}

/// The literal parts of a template, placeholders removed.
fn literal_text(template: &str) -> String {
    match tokens(template) {
        Ok(toks) => toks
            .into_iter()
            .filter_map(|t| match t {
                Token::Lit(l) => Some(l),
                Token::Slot { .. } => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        Err(_) => template.to_owned(),
    }
}

/// The slot names when the template is placeholders and nothing else.
fn placeholder_only(template: &str) -> Option<Vec<String>> {
    let toks = tokens(template).ok()?;
    let all_slots = !toks.is_empty() && toks.iter().all(|t| matches!(t, Token::Slot { .. }));
    all_slots.then(|| placeholders(template).unwrap_or_default())
}

/// Every string leaf of a JSON value, lowercased and trimmed, so two
/// actions compare the way selectors match: without regard to case.
fn folded(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(s.trim().to_lowercase()),
        Value::Array(a) => Value::Array(a.into_iter().map(folded).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, folded(v))).collect()),
        other => other,
    }
}

fn same_action(a: &StepAction, b: &StepAction) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(a), Ok(b)) => folded(a) == folded(b),
        _ => false,
    }
}

fn same_predicate(a: &Predicate, b: &Predicate) -> bool {
    normalize_ws(&a.to_string().to_lowercase()) == normalize_ws(&b.to_string().to_lowercase())
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text written by a step: typed text or a value set.
fn written(action: &StepAction) -> Option<&str> {
    match action {
        StepAction::Type(t) => Some(t),
        StepAction::AxSet { value, .. } => Some(value),
        _ => None,
    }
}

/// Literal texts of the controls a trace step acted on: selector fields,
/// app names and call names, as tier 3 wrote them (not from a slot).
fn control_literals(action: &StepAction) -> Vec<String> {
    let sel = |s: &reflex_types::Selector| {
        [&s.title, &s.title_contains, &s.identifier]
            .into_iter()
            .flatten()
            .map(|t| normalize(&literal_text(t)))
            .collect::<Vec<_>>()
    };
    match action {
        StepAction::AxPress(s) | StepAction::AxFocus(s) | StepAction::Click(s) => sel(s),
        StepAction::AxSet { target, .. } => sel(target),
        StepAction::Launch(a) | StepAction::Quit(a) => vec![normalize(&literal_text(a))],
        StepAction::Call { name, .. } => vec![normalize(name)],
        _ => Vec::new(),
    }
}

/// The expected check of a trace step, as text.
fn trace_expect(ts: &reflex_types::TraceStep) -> Option<String> {
    ts.step.expect.clone().or_else(|| {
        ts.check
            .as_ref()
            .map(|c| c.predicate.clone())
            .filter(|p| !p.trim().is_empty())
    })
}

/// Parses and renders predicate text.
fn rendered_predicate(text: &str, values: &SlotValues) -> Option<Predicate> {
    text.parse::<Predicate>().ok()?.render(values).ok()
}

/// Checks a model's answer against the trace it was lifted from. `risks`
/// is [`crate::step_risks`] of the same trace. Returns the routine to store,
/// or every reason it was rejected.
pub fn check_lifted(
    trace: &Trace,
    risks: &[Option<String>],
    out: LiftOutput,
) -> Result<Checked, Vec<String>> {
    if !trace.verified() {
        return Err(vec!["the trace is not verified".into()]);
    }
    if risks.len() != trace.steps.len() {
        return Err(vec!["risks do not match the trace".into()]);
    }
    let LiftOutput {
        mut routine,
        bindings,
    } = out;
    let mut errs: Vec<String> = Vec::new();

    // The learner's fields, whatever the model wrote.
    routine.source = Source::Learned;
    routine.status = Status::Shadow;
    routine.stats = Stats::default();
    routine.promotion = Promotion::default();
    routine.thresholds = Thresholds::default();
    routine.valid_for = trace.app.clone().map(|app| ValidFor {
        app,
        versions: None,
    });

    // One route, one step per step the trace performed.
    if routine.routes.len() != 1 {
        return Err(vec![format!(
            "expected exactly one route, got {}",
            routine.routes.len()
        )]);
    }
    let steps = routine.routes[0].steps();
    if steps.len() != trace.steps.len() {
        return Err(vec![format!(
            "the routine has {} steps, the trace performed {}",
            steps.len(),
            trace.steps.len()
        )]);
    }

    // Slots and the values the model claims for this request.
    let request = normalize(&trace.request);
    if routine.slots.len() > MAX_SLOTS {
        errs.push(format!("more than {MAX_SLOTS} slots"));
    }
    if bindings.keys().any(|k| !routine.slots.contains_key(k)) {
        errs.push("a binding names no declared slot".into());
    }
    if routine.slots.keys().any(|k| !bindings.contains_key(k)) {
        errs.push("a declared slot has no binding".into());
    }
    for (i, v) in bindings.values().enumerate() {
        if v.len() > MAX_TEXT || !contains_words(&request, &normalize(v)) {
            errs.push(format!("binding {i} is not part of the request"));
        }
    }
    let entity_named = |v: &str| {
        trace
            .entities
            .iter()
            .find(|e| normalize(&e.name) == normalize(v))
            .cloned()
    };
    let bound: SlotValues = bindings
        .iter()
        .map(|(k, v)| {
            let value = entity_named(v)
                .map(SlotValue::Entity)
                .unwrap_or_else(|| SlotValue::Text(v.clone()));
            (k.clone(), value)
        })
        .collect();

    // Each step is the step the trace performed, with its check and risk.
    let mut step_checks: Vec<Predicate> = Vec::new();
    for (i, (rs, ts)) in steps.iter().zip(&trace.steps).enumerate() {
        let trace_values = slot_values(&ts.step);
        // Written text: placeholders only. Where the trace holds it
        // redacted, those slots compare as redacted in this step.
        let mut compare = bound.clone();
        if let Some(text) = written(&rs.action) {
            match placeholder_only(text) {
                None => errs.push(format!(
                    "step {i} writes text that is not a slot placeholder"
                )),
                Some(names) => {
                    let trace_text = written(&ts.step.action)
                        .map(|t| render(t, &trace_values).unwrap_or_else(|_| t.into()));
                    if trace_text.is_some_and(|t| t.contains(REDACTED)) {
                        for name in names {
                            compare.insert(name, SlotValue::Text(REDACTED.into()));
                        }
                    }
                }
            }
        }
        match (
            rs.action.render(&compare),
            ts.step.action.render(&trace_values),
        ) {
            (Ok(a), Ok(b)) if same_action(&a, &b) => {}
            (Err(_), _) => errs.push(format!("step {i} does not render with the bindings")),
            _ => errs.push(format!("step {i} is not the step the trace performed")),
        }
        if rs.via != ts.step.via {
            errs.push(format!(
                "step {i} picks its item another way than the trace"
            ));
        }
        if rs.timeout_ms.is_some_and(|t| t > MAX_TIMEOUT_MS) {
            errs.push(format!("step {i} waits longer than {MAX_TIMEOUT_MS} ms"));
        }
        if rs.check_kind() != CheckKind::Predicate {
            errs.push(format!("step {i} drops its check"));
        } else {
            let ours = rs
                .expect
                .as_deref()
                .and_then(|e| rendered_predicate(e, &compare));
            let theirs = trace_expect(ts).and_then(|e| rendered_predicate(&e, &trace_values));
            match (ours, theirs) {
                (Some(a), Some(b)) if same_predicate(&a, &b) => {}
                (_, None) => errs.push(format!("step {i}: the check that passed cannot be read")),
                _ => errs.push(format!("step {i} changes the check that passed")),
            }
            if let Ok(Some(p)) = rs.predicate() {
                step_checks.push(p);
            }
        }
        if let Some(label) = &risks[i] {
            let kept = rs
                .risk
                .as_deref()
                .is_some_and(|r| r.trim().eq_ignore_ascii_case(label));
            if !kept {
                errs.push(format!("step {i} drops its risk label"));
            }
        }
    }

    // The goal adds no text of its own: it is one of the step checks.
    match routine.goal_predicate() {
        None => errs.push("no goal".into()),
        Some(Err(_)) => errs.push("the goal does not parse".into()),
        Some(Ok(goal)) => {
            if !step_checks.contains(&goal) {
                errs.push("the goal is not one of the step checks".into());
            }
        }
    }

    // Triggers: one of them, filled with the bindings, is the request.
    if routine.triggers.is_empty() || routine.triggers.len() > MAX_TRIGGERS {
        errs.push(format!("between 1 and {MAX_TRIGGERS} triggers expected"));
    }
    let texts: SlotValues = bindings
        .iter()
        .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
        .collect();
    let reproducing = routine
        .triggers
        .iter()
        .find(|t| render(t, &texts).is_ok_and(|r| normalize(&r) == request))
        .cloned();
    if reproducing.is_none() {
        errs.push("no trigger reproduces the request".into());
    }
    for (what, list) in [
        ("trigger", &routine.triggers),
        ("negative", &routine.negatives),
        ("opposite", &routine.opposites),
    ] {
        if list.iter().any(|t| t.len() > MAX_TEXT) {
            errs.push(format!("a {what} is longer than {MAX_TEXT} bytes"));
        }
    }

    // No user or screen value outside a placeholder.
    for what in leaks(trace, &bindings, &routine) {
        errs.push(format!("{what} holds a value of the request or the screen"));
    }

    // Risky steps make the routine irreversible.
    let risky = steps.iter().any(|s| s.risk.is_some());
    routine.reversible = routine.reversible && !risky;
    routine.id = learned_id(trace, reproducing.as_deref().unwrap_or("routine"));

    if errs.is_empty() {
        let (fatal, warnings): (Vec<_>, Vec<_>) =
            routine.validate().into_iter().partition(|i| i.fatal);
        errs.extend(fatal.into_iter().map(|i| format!("invalid: {}", i.message)));
        if errs.is_empty() {
            return Ok(Checked {
                routine,
                fingerprint: SlotFingerprint::of_texts(&bindings),
                warnings: warnings.into_iter().map(|i| i.message).collect(),
            });
        }
    }
    Err(errs)
}

/// The fields of `routine` that hold a value that must be a placeholder.
fn leaks(trace: &Trace, bindings: &BTreeMap<String, String>, routine: &Routine) -> Vec<String> {
    let mut exempt: BTreeSet<String> = trace
        .steps
        .iter()
        .flat_map(|s| control_literals(&s.step.action))
        .collect();
    if let Some(app) = &trace.app {
        exempt.insert(normalize(app.as_str()));
    }
    let mut secrets: BTreeSet<String> = BTreeSet::new();
    for s in &trace.steps {
        for v in s.step.slots.values().filter(|v| v.as_str() != REDACTED) {
            let n = normalize(v);
            if !exempt.contains(&n) {
                secrets.insert(n);
            }
        }
    }
    // Never exempt: what the model says came from the request, and the
    // names and identifiers of people and places resolved in the run.
    secrets.extend(bindings.values().map(|v| normalize(v)));
    for e in &trace.entities {
        secrets.insert(normalize(&e.name));
        secrets.extend(e.ids.values().map(|v| normalize(v)));
    }
    secrets.retain(|s| !s.is_empty());

    let mut fields: Vec<(String, String)> = Vec::new();
    let mut add = |what: String, text: &str| fields.push((what, normalize(&literal_text(text))));
    for (i, t) in routine.triggers.iter().enumerate() {
        add(format!("trigger {i}"), t);
    }
    for (i, t) in routine.negatives.iter().enumerate() {
        add(format!("negative {i}"), t);
    }
    for (i, t) in routine.opposites.iter().enumerate() {
        add(format!("opposite {i}"), t);
    }
    if let Some(g) = &routine.goal {
        add("the goal".into(), g);
    }
    if let Some(v) = &routine.verb {
        add("the verb".into(), v);
    }
    for (i, (name, spec)) in routine.slots.iter().enumerate() {
        add(format!("slot {i}"), name);
        if let Some(app) = &spec.app {
            add(format!("slot {i}"), app.as_str());
        }
    }
    for (r, route) in routine.routes.iter().enumerate() {
        if let Route::Api { call, .. } = route {
            add(format!("route {r}"), call);
        }
        for (i, step) in route.steps().iter().enumerate() {
            for t in step.action.templates() {
                add(format!("step {i}"), t);
            }
            if let StepAction::Call { name, .. } = &step.action {
                add(format!("step {i}"), name);
            }
            if let Some(e) = &step.expect {
                add(format!("the check of step {i}"), e);
            }
            if let Some(r) = &step.risk {
                add(format!("the risk of step {i}"), r);
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (what, text) in fields {
        if secrets.iter().any(|s| contains_words(&text, s)) && !out.contains(&what) {
            out.push(what);
        }
    }
    out
}

/// `learned.<app>.<words of the trigger>`, placeholders kept as their slot
/// names. The store may append a number to make it unique.
fn learned_id(trace: &Trace, trigger: &str) -> RoutineId {
    let words = normalize(&trigger.replace(['{', '}'], " "));
    let slug: String = words.replace(' ', "-").chars().take(48).collect();
    let app = trace
        .app
        .as_ref()
        .map(|a| normalize(a.as_str()).replace(' ', "-"))
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| "any".into());
    RoutineId(format!("learned.{app}.{}", slug.trim_matches('-')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizing_and_word_matching() {
        assert_eq!(
            normalize("  Message, Maria  GARCIA! "),
            "message maria garcia"
        );
        assert!(contains_words("message maria garcia", "maria garcia"));
        assert!(!contains_words("message mariana", "maria"));
        assert!(!contains_words("anything", ""));
    }

    #[test]
    fn placeholder_only_templates() {
        assert_eq!(placeholder_only("{text}"), Some(vec!["text".to_owned()]));
        assert_eq!(placeholder_only("hi {text}"), None);
        assert_eq!(placeholder_only(""), None);
        assert_eq!(normalize(&literal_text("open {app} now")), "open now");
    }
}
