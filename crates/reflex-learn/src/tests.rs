//! End-to-end tests of lifting and learning on fakes, with adversarial
//! model answers. No network: the provider is `reflex_plan`'s scripted one.

use crate::testkit::*;
use crate::*;
use reflex_gate::WordGate;
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{CancelToken, LlmError, Source, Status, StepAction, Store, Trace};
use serde_json::{json, Value};
use std::sync::Arc;

fn lifter(provider: &ScriptedProvider) -> Lifter {
    Lifter::new(
        Arc::new(provider.clone()),
        Arc::new(WordGate::new()),
        LiftConfig::default(),
    )
}

fn lift_answer(trace: &Trace, answer: &str) -> (Result<Lifted, LiftError>, ScriptedProvider) {
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::chunked(answer, 17));
    let out = lifter(&provider).lift(trace, &CancelToken::new());
    (out, provider)
}

fn lift(answer: Value) -> Result<Lifted, LiftError> {
    lift_answer(&message_trace(Some("send")), &answer.to_string()).0
}

fn steps(v: &mut Value) -> &mut Vec<Value> {
    v["routine"]["routes"][0]["steps"].as_array_mut().unwrap()
}

fn rejected(r: Result<Lifted, LiftError>, needle: &str) {
    match r {
        Err(LiftError::Rejected(reasons)) => assert!(
            reasons.iter().any(|m| m.contains(needle)),
            "expected {needle:?} in {reasons:?}"
        ),
        other => panic!("expected a rejection with {needle:?}, got {other:?}"),
    }
}

#[test]
fn a_faithful_answer_becomes_a_shadow_routine() {
    let lifted = lift(good_answer()).unwrap();
    let r = &lifted.checked.routine;
    assert_eq!(r.id.as_str(), "learned.fixture.message-person-saying-text");
    assert_eq!(r.status, Status::Shadow);
    assert_eq!(r.source, Source::Learned);
    assert!(!r.reversible);
    assert_eq!(r.valid_for.as_ref().unwrap().app.as_str(), "fixture");
    let steps = r.routes[0].steps();
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[4].risk.as_deref(), Some("send"));
    assert!(steps.iter().all(|s| s.expect.is_some()));
    assert!(r.validate().iter().all(|i| !i.fatal));
    assert_eq!(lifted.usage.calls, 1);
}

#[test]
fn whatever_the_model_says_about_status_and_promotion_is_replaced() {
    let mut a = good_answer();
    a["routine"]["status"] = json!("active");
    a["routine"]["source"] = json!("app_map");
    a["routine"]["promotion"] = json!({"replay_ok": true, "clean_runs": 9});
    a["routine"]["stats"] = json!({"runs": 100, "ok": 100});
    a["routine"]["reversible"] = json!(true);
    let r = lift(a).unwrap().checked.routine;
    assert_eq!(r.status, Status::Shadow);
    assert_eq!(r.source, Source::Learned);
    assert!(!r.promotion.earned());
    assert_eq!(r.stats.runs, 0);
    // A risky step makes the routine irreversible whatever the model says.
    assert!(!r.reversible);
}

#[test]
fn an_extra_step_is_rejected() {
    let mut a = good_answer();
    steps(&mut a).push(json!({"press": "cmd+w", "expect": "exists(role=Window)"}));
    rejected(lift(a), "the trace performed 5");

    // Same count, but one step swapped for one the trace never ran.
    let mut a = good_answer();
    steps(&mut a)[0] = json!({"press": "cmd+n", "expect": "focused(id=search)"});
    rejected(lift(a), "step 0 is not the step the trace performed");

    // A second route is another set of steps the trace never ran.
    let mut a = good_answer();
    let route = a["routine"]["routes"][0].clone();
    a["routine"]["routes"].as_array_mut().unwrap().push(route);
    rejected(lift(a), "exactly one route");
}

#[test]
fn a_missing_step_is_rejected() {
    let mut a = good_answer();
    steps(&mut a).remove(0);
    rejected(lift(a), "the routine has 4 steps");
}

#[test]
fn a_dropped_or_weakened_check_is_rejected() {
    let mut a = good_answer();
    steps(&mut a)[2].as_object_mut().unwrap().remove("expect");
    rejected(lift(a), "step 2 drops its check");

    let mut a = good_answer();
    steps(&mut a)[2]["check"] = json!("model");
    rejected(lift(a), "step 2 drops its check");

    let mut a = good_answer();
    steps(&mut a)[2]["expect"] = json!("exists(role=Window)");
    rejected(lift(a), "step 2 changes the check that passed");
}

#[test]
fn a_risky_step_with_its_risk_removed_or_changed_is_rejected() {
    let mut a = good_answer();
    steps(&mut a)[4].as_object_mut().unwrap().remove("risk");
    rejected(lift(a), "step 4 drops its risk label");

    // `menu` is the one label a confirmation may be remembered for (D40).
    let mut a = good_answer();
    steps(&mut a)[4]["risk"] = json!("menu");
    rejected(lift(a), "step 4 drops its risk label");
}

#[test]
fn the_gate_marks_an_undeclared_irreversible_step_and_the_model_must_keep_it() {
    // Tier 3 forgot the risk label on Send; the gate still sees it.
    let trace = message_trace(None);
    let risks = step_risks(&trace, &WordGate::new());
    let label = risks[4].clone().expect("the gate flags Send");
    assert!(risks[..4].iter().all(Option::is_none), "{risks:?}");

    let mut a = good_answer();
    steps(&mut a)[4].as_object_mut().unwrap().remove("risk");
    rejected(
        lift_answer(&trace, &a.to_string()).0,
        "step 4 drops its risk label",
    );

    let mut a = good_answer();
    steps(&mut a)[4]["risk"] = json!(label);
    let r = lift_answer(&trace, &a.to_string())
        .0
        .unwrap()
        .checked
        .routine;
    assert_eq!(r.routes[0].steps()[4].risk.as_deref(), Some(label.as_str()));
    assert!(!r.reversible);
}

#[test]
fn user_text_in_a_step_is_rejected() {
    let mut a = good_answer();
    steps(&mut a)[3]["type"] = json!("hello there");
    rejected(lift(a), "step 3 writes text that is not a slot placeholder");

    let mut a = good_answer();
    steps(&mut a)[3]["type"] = json!("hi {text}");
    rejected(lift(a), "step 3 writes text that is not a slot placeholder");

    // A name copied into a selector instead of its placeholder.
    let mut a = good_answer();
    steps(&mut a)[2]["ax_press"]["title"] = json!("Maria Garcia");
    steps(&mut a)[2]["expect"] = json!("window.title contains \"Maria Garcia\"");
    rejected(lift(a), "step 2 holds a value of the request or the screen");
}

#[test]
fn user_text_in_a_trigger_is_rejected() {
    let mut a = good_answer();
    a["routine"]["triggers"] = json!(["message {person} saying hello there"]);
    a["routine"]["slots"]["text"] = json!({"type": "String"});
    rejected(lift(a), "trigger 0 holds a value");

    let mut a = good_answer();
    a["routine"]["triggers"] = json!([
        "message maria garcia saying {text}",
        "message {person} saying {text}"
    ]);
    rejected(lift(a), "trigger 0 holds a value");

    let mut a = good_answer();
    a["routine"]["negatives"] = json!(["read messages from maria garcia"]);
    rejected(lift(a), "negative 0 holds a value");
}

#[test]
fn triggers_must_come_from_the_request() {
    let mut a = good_answer();
    a["routine"]["triggers"] = json!(["text {person} {text}"]);
    rejected(lift(a), "no trigger reproduces the request");

    let mut a = good_answer();
    a["bindings"]["text"] = json!("see you tomorrow");
    rejected(lift(a), "binding 1 is not part of the request");

    let mut a = good_answer();
    a["bindings"].as_object_mut().unwrap().remove("text");
    rejected(lift(a), "a declared slot has no binding");
}

#[test]
fn a_goal_that_is_not_a_passed_check_is_rejected() {
    let mut a = good_answer();
    a["routine"]["goal"] = json!("value(id=transcript) contains \"private transcript line\"");
    rejected(lift(a), "the goal is not one of the step checks");

    let mut a = good_answer();
    a["routine"].as_object_mut().unwrap().remove("goal");
    rejected(lift(a), "no goal");
}

#[test]
fn malformed_answers_are_refused() {
    let (r, _) = lift_answer(&message_trace(Some("send")), "Sure! Here is the routine.");
    assert!(matches!(r, Err(LiftError::Malformed(_))), "{r:?}");
    let mut a = good_answer();
    a["extra"] = json!(1);
    let (r, _) = lift_answer(&message_trace(Some("send")), &a.to_string());
    assert!(matches!(r, Err(LiftError::Malformed(_))), "{r:?}");
    // A code fence is tolerated.
    let fenced = format!("```json\n{}\n```", good_answer());
    assert!(lift_answer(&message_trace(Some("send")), &fenced).0.is_ok());
}

#[test]
fn an_unverified_trace_is_never_sent() {
    let mut trace = message_trace(Some("send"));
    trace.steps[2].check_passed = false;
    let (r, provider) = lift_answer(&trace, &good_answer().to_string());
    assert_eq!(r, Err(LiftError::NotVerified));
    assert_eq!(provider.connect_attempts(), 0);
}

#[test]
fn the_model_is_never_sent_screen_content_or_secure_values() {
    let (r, provider) = lift_answer(&message_trace(Some("send")), &good_answer().to_string());
    r.unwrap();
    let sent = provider.texts().join("\n");
    assert!(sent.contains("cmd+k"));
    for private in ["private transcript line", "hunter2", "Fixture\""] {
        assert!(!sent.contains(private), "{private} was sent: {sent}");
    }
}

#[test]
fn provider_failures_are_reported() {
    let provider = ScriptedProvider::new();
    provider.fail_next_connect(LlmError::NoKey("x".into()));
    let r = lifter(&provider).lift(&message_trace(Some("send")), &CancelToken::new());
    assert!(
        matches!(r, Err(LiftError::Llm(LlmError::NoKey(_)))),
        "{r:?}"
    );

    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text("{"));
    let cancel = CancelToken::new();
    cancel.cancel();
    let r = lifter(&provider).lift(&message_trace(Some("send")), &cancel);
    assert!(matches!(r, Err(LiftError::Llm(_))), "{r:?}");
}

#[test]
fn the_learner_stores_in_shadow_writes_entities_and_keeps_ids_unique() {
    let store = Arc::new(MemStore::default());
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(&good_answer().to_string()));
    provider.push_turn(Turn::text(&good_answer().to_string()));
    let learner = Learner::new(lifter(&provider), store.clone());
    let trace = message_trace(Some("send"));

    let first = learner.learn(&trace, &CancelToken::new()).unwrap();
    assert_eq!(first.entities_written, 1);
    assert_eq!(store.entities().unwrap()[0].ids["user_id"], "U3");
    let stored = store.routine(&first.routine).unwrap().unwrap();
    assert_eq!(stored.status, Status::Shadow);

    let second = learner.learn(&trace, &CancelToken::new()).unwrap();
    assert_eq!(
        second.routine.as_str(),
        "learned.fixture.message-person-saying-text-2"
    );
    // Nothing the user typed is stored.
    let all = serde_json::to_string(&store.routines(None).unwrap()).unwrap();
    assert!(!all.contains("hello there") && !all.to_lowercase().contains("maria"));
}

#[test]
fn a_rejected_answer_stores_no_routine_and_an_unverified_trace_writes_nothing() {
    let store = Arc::new(MemStore::default());
    let provider = ScriptedProvider::new();
    let mut a = good_answer();
    steps(&mut a)[3]["type"] = json!("hello there");
    provider.push_turn(Turn::text(&a.to_string()));
    let learner = Learner::new(lifter(&provider), store.clone());
    let r = learner.learn(&message_trace(Some("send")), &CancelToken::new());
    assert!(
        matches!(r, Err(LearnError::Lift(LiftError::Rejected(_)))),
        "{r:?}"
    );
    assert!(store.routines(None).unwrap().is_empty());
    // The entity was resolved in a verified run: the cache keeps it.
    assert_eq!(store.entities().unwrap().len(), 1);

    let store = Arc::new(MemStore::default());
    let learner = Learner::new(lifter(&ScriptedProvider::new()), store.clone());
    let mut trace = message_trace(Some("send"));
    trace.steps[0].check_passed = false;
    assert!(learner.learn(&trace, &CancelToken::new()).is_err());
    assert!(store.entities().unwrap().is_empty());
}

#[test]
fn a_learned_routine_is_promoted_by_runs_and_demoted_by_a_failed_check() {
    let store = Arc::new(MemStore::default());
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(&good_answer().to_string()));
    let learned = Learner::new(lifter(&provider), store.clone())
        .learn(&message_trace(Some("send")), &CancelToken::new())
        .unwrap();
    let id = &learned.routine;
    let other = SlotFingerprint(learned.learned_from.0 ^ 1);
    let clean = |slots| Run {
        result: RunResult::Clean,
        slots,
    };

    let t = record_run(
        store.as_ref(),
        id,
        learned.learned_from,
        clean(learned.learned_from),
    )
    .unwrap();
    assert_eq!(t.reason, Reason::SameSlotsBeforeReplay);
    record_run(store.as_ref(), id, learned.learned_from, clean(other)).unwrap();
    record_run(store.as_ref(), id, learned.learned_from, clean(other)).unwrap();
    let t = record_run(store.as_ref(), id, learned.learned_from, clean(other)).unwrap();
    assert_eq!(t.status, Status::Active);
    let active = store.routine(id).unwrap().unwrap();
    assert_eq!(active.status, Status::Active);
    // Active, and the irreversible step still carries its label, so the
    // gate still confirms it on every run.
    assert_eq!(active.routes[0].steps()[4].risk.as_deref(), Some("send"));
    assert!(!active.reversible);
    assert!(active.validate().iter().all(|i| !i.fatal));

    let failed = Run {
        result: RunResult::CheckFailed,
        slots: other,
    };
    let t = record_run(store.as_ref(), id, learned.learned_from, failed).unwrap();
    assert_eq!(t.status, Status::Demoted);
    let demoted = store.routine(id).unwrap().unwrap();
    assert_eq!(demoted.status, Status::Demoted);
    assert!(!demoted.promotion.replay_ok);
}

#[test]
fn a_typed_literal_in_the_trace_still_lifts_to_a_placeholder() {
    // Tier 3 typed the name as literal text, with no slot: the trace holds
    // it redacted, and the routine must use a placeholder there.
    let mut trace = message_trace(Some("send"));
    trace.steps[1].step.action = StepAction::Type(reflex_plan::REDACTED.into());
    trace.steps[1].step.slots.clear();
    trace.steps[1].step.expect = Some("value(id=search) == \"<redacted>\"".into());
    let (r, _) = lift_answer(&trace, &good_answer().to_string());
    r.unwrap();
}
