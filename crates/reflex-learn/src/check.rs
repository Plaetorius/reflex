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
use crate::recorder::TraceSecrets;
use reflex_plan::slot_values;
use reflex_types::{
    placeholders, render, tokens, CheckKind, Predicate, Promotion, Route, Routine, RoutineId,
    Selector, SlotValue, SlotValues, Source, Stats, Status, StepAction, Thresholds, Token, Trace,
    ValidFor,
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

/// A role as selectors compare it: case ignored, a leading `AX` dropped.
fn bare_role(r: &str) -> String {
    r.strip_prefix("AX").unwrap_or(r).to_lowercase()
}

/// Text as the runtime compares titles and check operands: case and
/// surrounding whitespace ignored ([`Selector::matches`], `TextOp::test`).
fn loose(t: &str) -> String {
    t.trim().to_lowercase()
}

/// Two selectors that match the same elements: role and titles without
/// regard to case (as [`Selector::matches`] does), identifier and index
/// exactly.
fn sel_eq(a: &Selector, b: &Selector) -> bool {
    a.role.as_deref().map(bare_role) == b.role.as_deref().map(bare_role)
        && a.title.as_deref().map(loose) == b.title.as_deref().map(loose)
        && a.title_contains.as_deref().map(loose) == b.title_contains.as_deref().map(loose)
        && a.identifier == b.identifier
        && a.index == b.index
}

/// Two rendered actions that do the same thing. Only selector fields that
/// match without regard to case at run time are folded; URLs, call names
/// and arguments, app names, key chords and written text compare exactly.
fn action_eq(a: &StepAction, b: &StepAction) -> bool {
    use StepAction as A;
    match (a, b) {
        (A::Call { name: n1, args: a1 }, A::Call { name: n2, args: a2 }) => n1 == n2 && a1 == a2,
        (A::Open(x), A::Open(y))
        | (A::Launch(x), A::Launch(y))
        | (A::Quit(x), A::Quit(y))
        | (A::Press(x), A::Press(y))
        | (A::Type(x), A::Type(y))
        | (A::Choose(x), A::Choose(y)) => x == y,
        (A::AxPress(x), A::AxPress(y))
        | (A::AxFocus(x), A::AxFocus(y))
        | (A::Click(x), A::Click(y)) => sel_eq(x, y),
        (
            A::AxSet {
                target: t1,
                value: v1,
            },
            A::AxSet {
                target: t2,
                value: v2,
            },
        ) => sel_eq(t1, t2) && v1 == v2,
        (
            A::Scroll {
                direction: d1,
                amount: m1,
            },
            A::Scroll {
                direction: d2,
                amount: m2,
            },
        ) => d1 == d2 && m1 == m2,
        _ => false,
    }
}

/// Two rendered predicates that decide the same way: text operands and
/// selector titles without regard to case (as the checker compares them),
/// everything else exactly.
fn pred_eq(a: &Predicate, b: &Predicate) -> bool {
    use Predicate as P;
    match (a, b) {
        (P::Focused(x), P::Focused(y)) | (P::Exists(x), P::Exists(y)) => sel_eq(x, y),
        (P::Frontmost(x), P::Frontmost(y)) | (P::Running(x), P::Running(y)) => x == y,
        (P::WindowTitle { op: o1, text: t1 }, P::WindowTitle { op: o2, text: t2 })
        | (P::FocusedValue { op: o1, text: t1 }, P::FocusedValue { op: o2, text: t2 }) => {
            o1 == o2 && loose(t1) == loose(t2)
        }
        (
            P::Value {
                target: s1,
                op: o1,
                text: t1,
            },
            P::Value {
                target: s2,
                op: o2,
                text: t2,
            },
        ) => sel_eq(s1, s2) && o1 == o2 && loose(t1) == loose(t2),
        (
            P::Count {
                target: s1,
                op: o1,
                n: n1,
            },
            P::Count {
                target: s2,
                op: o2,
                n: n2,
            },
        )
        | (
            P::ChildCount {
                target: s1,
                op: o1,
                n: n1,
            },
            P::ChildCount {
                target: s2,
                op: o2,
                n: n2,
            },
        ) => sel_eq(s1, s2) && o1 == o2 && n1 == n2,
        (P::All(x), P::All(y)) | (P::Any(x), P::Any(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| pred_eq(a, b))
        }
        (P::Not(x), P::Not(y)) => pred_eq(x, y),
        _ => false,
    }
}

/// Records that routine slot `r` stands for trace slot `t`. False when it
/// contradicts an earlier pairing in either direction.
fn pair(
    r: &str,
    t: &str,
    r2t: &mut BTreeMap<String, String>,
    t2r: &mut BTreeMap<String, String>,
) -> bool {
    let ok_r = r2t.get(r).is_none_or(|x| x == t);
    let ok_t = t2r.get(t).is_none_or(|x| x == r);
    r2t.insert(r.to_owned(), t.to_owned());
    t2r.insert(t.to_owned(), r.to_owned());
    ok_r && ok_t
}

/// Pairs the placeholders of two templates that are placeholders only, in
/// order. True when nothing contradicts the pairings so far.
fn pair_templates(
    routine_tpl: &str,
    trace_tpl: &str,
    r2t: &mut BTreeMap<String, String>,
    t2r: &mut BTreeMap<String, String>,
) -> bool {
    let (Ok(rs), Ok(ts)) = (placeholders(routine_tpl), placeholders(trace_tpl)) else {
        return true;
    };
    if rs.len() != ts.len() || ts.is_empty() {
        return true;
    }
    rs.iter().zip(&ts).all(|(r, t)| pair(r, t, r2t, t2r))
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

/// Parses and renders predicate text.
fn rendered_predicate(text: &str, values: &SlotValues) -> Option<Predicate> {
    text.parse::<Predicate>().ok()?.render(values).ok()
}

/// Checks a model's answer against the trace it was lifted from. `risks`
/// is [`crate::step_risks`] of the same trace. Returns the routine to store,
/// or every reason it was rejected.
pub fn check_lifted(
    trace: &Trace,
    secrets: &TraceSecrets,
    risks: &[Option<String>],
    out: LiftOutput,
) -> Result<Checked, Vec<String>> {
    if !trace.verified() {
        return Err(vec!["the trace is not verified".into()]);
    }
    if risks.len() != trace.steps.len() {
        return Err(vec!["risks do not match the trace".into()]);
    }
    // The run's real values prove what was typed and which slot is which.
    // Without them nothing can be proven: refuse.
    let same_kind = |i: usize| {
        secrets.step(i).is_some_and(|real| {
            std::mem::discriminant(&real.action)
                == std::mem::discriminant(&trace.steps[i].step.action)
        })
    };
    if secrets.len() != trace.steps.len() || !(0..trace.steps.len()).all(same_kind) {
        return Err(vec!["the run's values cannot be verified".into()]);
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

    // Each step is the step the run performed, proven on the run's real
    // values, with its check and risk.
    let mut step_checks: Vec<Predicate> = Vec::new();
    let (mut r2t, mut t2r) = (BTreeMap::new(), BTreeMap::new());
    let mut one_to_one = true;
    for (i, (rs, ts)) in steps.iter().zip(&trace.steps).enumerate() {
        let Some(real) = secrets.step(i) else {
            return Err(vec!["the run's values cannot be verified".into()]);
        };
        let real_values = slot_values(real);
        // Written text: one placeholder, and it must type exactly what was
        // typed.
        if let Some(text) = written(&rs.action) {
            if placeholder_only(text).is_none() {
                errs.push(format!(
                    "step {i} writes text that is not a slot placeholder"
                ));
            } else {
                let ours = render(text, &bound).ok();
                let typed = written(&real.action).map(|t| render(t, &real_values));
                match typed {
                    Some(Ok(typed)) if ours.as_deref() == Some(typed.as_str()) => {}
                    Some(Ok(_)) => errs.push(format!(
                        "step {i} would type something other than what was typed"
                    )),
                    _ => {
                        return Err(vec![format!(
                            "step {i}: the typed value cannot be verified"
                        )])
                    }
                }
            }
        }
        // Which routine slot stands for which slot of the run.
        let (rt, tt) = (rs.action.templates(), real.action.templates());
        if rt.len() == tt.len() {
            for (r, t) in rt.iter().zip(&tt) {
                one_to_one &= pair_templates(r, t, &mut r2t, &mut t2r);
            }
        }
        if let (Some(r), Some(t)) = (&rs.expect, &real.expect) {
            one_to_one &= pair_templates(r, t, &mut r2t, &mut t2r);
        }
        match (rs.action.render(&bound), real.action.render(&real_values)) {
            (Ok(a), Ok(b)) if action_eq(&a, &b) => {}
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
                .and_then(|e| rendered_predicate(e, &bound));
            let theirs = real
                .expect
                .as_deref()
                .and_then(|e| rendered_predicate(e, &real_values));
            match (ours, theirs) {
                (Some(a), Some(b)) if pred_eq(&a, &b) => {}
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
    if !one_to_one {
        errs.push("the slot mapping between the routine and the run is not one-to-one".into());
    }
    // Each paired slot's claimed value is the run's value for that slot.
    for (r, t) in &r2t {
        let real = secrets
            .steps_values()
            .filter_map(|vals| vals.get(t))
            .map(|v| normalize(v))
            .collect::<BTreeSet<_>>();
        let claimed = bindings.get(r).map(|v| normalize(v));
        if real.len() != 1 || claimed.as_ref() != real.iter().next() {
            errs.push("a slot's binding is not the run's value for that slot".into());
            break;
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
    for what in leaks(trace, secrets, &bindings, &routine) {
        errs.push(format!("{what} holds a value of the request or the screen"));
    }

    // Never reversible on the model's word: nothing here proves that a
    // learned routine can be undone at no cost.
    routine.reversible = false;
    routine.id = learned_id(trace, reproducing.as_deref().unwrap_or("routine"));

    if errs.is_empty() {
        let (fatal, warnings): (Vec<_>, Vec<_>) =
            routine.validate().into_iter().partition(|i| i.fatal);
        errs.extend(fatal.into_iter().map(|i| format!("invalid: {}", i.message)));
        if errs.is_empty() {
            return Ok(Checked {
                routine,
                fingerprint: SlotFingerprint::of_bindings(&bindings, &trace.entities),
                warnings: warnings.into_iter().map(|i| i.message).collect(),
            });
        }
    }
    Err(errs)
}

/// The fields of `routine` that hold a value that must be a placeholder.
fn leaks(
    trace: &Trace,
    secrets: &TraceSecrets,
    bindings: &BTreeMap<String, String>,
    routine: &Routine,
) -> Vec<String> {
    let mut exempt: BTreeSet<String> = trace
        .steps
        .iter()
        .flat_map(|s| control_literals(&s.step.action))
        .collect();
    if let Some(app) = &trace.app {
        exempt.insert(normalize(app.as_str()));
    }
    let mut values: BTreeSet<String> = BTreeSet::new();
    // The run's real slot values (not the model's claims).
    for vals in secrets.steps_values() {
        for v in vals.values() {
            let n = normalize(v);
            if !exempt.contains(&n) {
                values.insert(n);
            }
        }
    }
    let mut secrets_set = values;
    // Never exempt: what was really typed, what the model says came from
    // the request, and the names and identifiers of people and places
    // resolved in the run.
    secrets_set.extend(secrets.written_texts().map(|t| normalize(&t)));
    secrets_set.extend(bindings.values().map(|v| normalize(v)));
    for e in &trace.entities {
        secrets_set.insert(normalize(&e.name));
        secrets_set.extend(e.ids.values().map(|v| normalize(v)));
    }
    secrets_set.retain(|s| !s.is_empty());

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
        if secrets_set.iter().any(|s| contains_words(&text, s)) && !out.contains(&what) {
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
