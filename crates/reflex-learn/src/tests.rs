//! End-to-end tests of lifting and learning on fakes, with adversarial
//! model answers. No network: the provider is `reflex_plan`'s scripted one.

use crate::testkit::*;
use crate::*;
use reflex_gate::WordGate;
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{
    CancelToken, Entity, LlmError, SlotValue, SlotValues, Source, Status, StepAction, Store, Trace,
};
use serde_json::{json, Value};
use std::sync::Arc;

fn lifter(provider: &ScriptedProvider) -> Lifter {
    Lifter::new(
        Arc::new(provider.clone()),
        Arc::new(WordGate::new()),
        LiftConfig::default(),
    )
}

fn lift_answer(
    run: &(Trace, TraceSecrets),
    answer: &str,
) -> (Result<Lifted, LiftError>, ScriptedProvider) {
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::chunked(answer, 17));
    let out = lifter(&provider).lift(&run.0, &run.1, &CancelToken::new());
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
    // Never reversible on the model's word.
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
    let risks = step_risks(&trace.0, &WordGate::new());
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
    trace.0.steps[2].check_passed = false;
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
    let (t, sec) = message_trace(Some("send"));
    let r = lifter(&provider).lift(&t, &sec, &CancelToken::new());
    assert!(
        matches!(r, Err(LiftError::Llm(LlmError::NoKey(_)))),
        "{r:?}"
    );

    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text("{"));
    let cancel = CancelToken::new();
    cancel.cancel();
    let r = lifter(&provider).lift(&t, &sec, &cancel);
    assert!(matches!(r, Err(LiftError::Llm(_))), "{r:?}");
}

#[test]
fn the_learner_stores_in_shadow_writes_entities_and_keeps_ids_unique() {
    let store = Arc::new(MemStore::default());
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(&good_answer().to_string()));
    provider.push_turn(Turn::text(&good_answer().to_string()));
    let learner = Learner::new(lifter(&provider), store.clone());
    let (trace, secrets) = message_trace(Some("send"));

    let first = learner
        .learn(&trace, &secrets, &CancelToken::new())
        .unwrap();
    assert_eq!(first.entities_written, 1);
    assert_eq!(store.entities().unwrap()[0].ids["user_id"], "U3");
    let stored = store.routine(&first.routine).unwrap().unwrap();
    assert_eq!(stored.status, Status::Shadow);

    let second = learner
        .learn(&trace, &secrets, &CancelToken::new())
        .unwrap();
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
    let (t, sec) = message_trace(Some("send"));
    let r = learner.learn(&t, &sec, &CancelToken::new());
    assert!(
        matches!(r, Err(LearnError::Lift(LiftError::Rejected(_)))),
        "{r:?}"
    );
    assert!(store.routines(None).unwrap().is_empty());
    // The entity was resolved in a verified run: the cache keeps it.
    assert_eq!(store.entities().unwrap().len(), 1);

    let store = Arc::new(MemStore::default());
    let learner = Learner::new(lifter(&ScriptedProvider::new()), store.clone());
    let (mut trace, sec) = message_trace(Some("send"));
    trace.steps[0].check_passed = false;
    assert!(learner.learn(&trace, &sec, &CancelToken::new()).is_err());
    assert!(store.entities().unwrap().is_empty());
}

fn words(v: &str) -> SlotFingerprint {
    SlotFingerprint::of_values(&SlotValues::from([(
        "person".to_owned(),
        SlotValue::Text(v.into()),
    )]))
}

fn contact(name: &str, id: &str) -> SlotFingerprint {
    let mut e: Entity = maria();
    e.name = name.into();
    e.ids.insert("user_id".into(), id.into());
    SlotFingerprint::of_values(&SlotValues::from([(
        "person".to_owned(),
        SlotValue::Entity(e),
    )]))
}

#[test]
fn a_learned_routine_is_promoted_by_runs_and_demoted_by_a_failed_check() {
    let store = Arc::new(MemStore::default());
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(&good_answer().to_string()));
    let (t, sec) = message_trace(Some("send"));
    let learned = Learner::new(lifter(&provider), store.clone())
        .learn(&t, &sec, &CancelToken::new())
        .unwrap();
    let id = &learned.routine;
    // What it was learned from is stored with the routine, not kept by
    // the caller.
    let stored = store.routine(id).unwrap().unwrap();
    assert_eq!(
        stored.promotion.learned_from.as_ref(),
        Some(&learned.learned_from)
    );
    let clean = |slots| Run {
        result: RunResult::Clean,
        slots,
    };

    // The same person, at run time an entity under another display name,
    // or as plain words: not a different value, no credit.
    for same in [contact("Maria G.", "U3"), words("Maria Garcia")] {
        let t = record_run(store.as_ref(), id, &clean(same)).unwrap();
        assert_eq!(t.reason, Reason::SameSlotsBeforeReplay);
    }
    let other = contact("Wei Chen", "U4");
    record_run(store.as_ref(), id, &clean(other.clone())).unwrap();
    record_run(store.as_ref(), id, &clean(other.clone())).unwrap();
    let t = record_run(store.as_ref(), id, &clean(other.clone())).unwrap();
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
    let t = record_run(store.as_ref(), id, &failed).unwrap();
    assert_eq!(t.status, Status::Demoted);
    let demoted = store.routine(id).unwrap().unwrap();
    assert_eq!(demoted.status, Status::Demoted);
    assert!(!demoted.promotion.replay_ok);
    assert_eq!(
        demoted.promotion.learned_from.as_ref(),
        Some(&learned.learned_from)
    );
}

#[test]
fn a_typed_literal_in_the_run_still_lifts_to_a_placeholder() {
    // Tier 3 typed the name as literal text, with no slot: the trace holds
    // it redacted, the real value proves the placeholder's binding.
    let mut steps = message_steps(Some("send"));
    steps[1].0.action = StepAction::Type("Maria Garcia".into());
    steps[1].0.slots.clear();
    steps[1].0.expect = Some("value(id=search) == \"Maria Garcia\"".into());
    let run = traced(REQUEST, steps);
    assert!(!serde_json::to_string(&run.0)
        .unwrap()
        .contains("Maria Garcia\\\""));
    lift_answer(&run, &good_answer().to_string()).0.unwrap();
}

// Review fix 1: claimed bindings cannot hide what was really typed.
#[test]
fn bindings_must_be_what_was_really_typed() {
    let mut a = good_answer();
    a["routine"]["triggers"] = json!(["message {person} saying hello {text}"]);
    a["bindings"]["text"] = json!("there");
    rejected(
        lift(a),
        "step 3 would type something other than what was typed",
    );
}

#[test]
fn without_the_runs_real_values_nothing_is_lifted() {
    let (trace, _) = message_trace(Some("send"));
    let (r, provider) = lift_answer(
        &(trace.clone(), TraceSecrets::default()),
        &good_answer().to_string(),
    );
    rejected(r, "cannot be verified");
    assert_eq!(provider.connect_attempts(), 0);

    // Values of another run (a different action at a step) prove nothing.
    let (_, mut wrong) = message_trace(Some("send"));
    wrong.steps_mut()[3].action = StepAction::Press("return".into());
    rejected(
        lift_answer(&(trace, wrong), &good_answer().to_string()).0,
        "cannot be verified",
    );
}

#[test]
fn the_real_typed_text_is_a_secret_even_if_never_claimed() {
    let mut a = good_answer();
    a["routine"]["opposites"] = json!(["unsend hello there to {person}"]);
    rejected(lift(a), "opposite 0 holds a value");
}

// Review fix 2: slots cannot be remapped between steps.
#[test]
fn slots_cannot_be_swapped_between_steps() {
    let mut a = good_answer();
    steps(&mut a)[1]["type"] = json!("{text}");
    steps(&mut a)[1]["expect"] = json!("value(id=search) == \"{text}\"");
    steps(&mut a)[3]["type"] = json!("{person}");
    steps(&mut a)[3]["expect"] = json!("focused.value == \"{person}\"");
    rejected(
        lift(a),
        "step 1 would type something other than what was typed",
    );
}

#[test]
fn two_routine_slots_for_one_run_slot_are_rejected() {
    let mut a = good_answer();
    a["routine"]["slots"]["who"] = json!({"type": "Contact", "resolve": "entity_cache"});
    a["bindings"]["who"] = json!("maria garcia");
    steps(&mut a)[2]["ax_press"]["title"] = json!("{who}");
    steps(&mut a)[2]["expect"] = json!("window.title contains \"{who}\"");
    rejected(lift(a), "not one-to-one");
}

// Review fix 3: only selector titles and roles fold case.
fn open_run() -> (Trace, TraceSecrets) {
    let open = plan_step(
        StepAction::Open("reflexfixture://user?id=U3".into()),
        "exists(id=message)",
    );
    let shortcut = plan_step(press("cmd+k"), "focused(id=search)");
    traced(
        "open maria garcia",
        vec![
            (open, Some(fixture_tree(None))),
            (shortcut, Some(fixture_tree(None))),
        ],
    )
}

fn open_answer(url: &str, chord: &str) -> Value {
    json!({
        "routine": {
            "id": "learned", "triggers": ["open {person}"], "reversible": true,
            "slots": {"person": {"type": "Contact", "resolve": "entity_cache"}},
            "goal": "exists(id=message)",
            "routes": [{"via": "ui", "steps": [
                {"open": url, "expect": "exists(id=message)"},
                {"press": chord, "expect": "focused(id=search)"}
            ]}]
        },
        "bindings": {"person": "maria garcia"}
    })
}

#[test]
fn urls_and_chords_compare_exactly_titles_do_not() {
    let ok = open_answer("reflexfixture://user?id={person.user_id}", "cmd+k");
    let r = lift_answer(&open_run(), &ok.to_string()).0.unwrap();
    // Review fix 4: never reversible on the model's word.
    assert!(!r.checked.routine.reversible);

    let upper = open_answer("REFLEXFIXTURE://user?id={person.user_id}", "cmd+k");
    rejected(
        lift_answer(&open_run(), &upper.to_string()).0,
        "step 0 is not the step",
    );
    let chord = open_answer("reflexfixture://user?id={person.user_id}", "cmd+K");
    rejected(
        lift_answer(&open_run(), &chord.to_string()).0,
        "step 1 is not the step",
    );

    // A control title matches without regard to case at run time.
    let mut a = good_answer();
    steps(&mut a)[4]["ax_press"]["title"] = json!("SEND");
    lift(a).unwrap();
    // An identifier does not.
    let mut a = good_answer();
    steps(&mut a)[4]["ax_press"]["identifier"] = json!("SEND");
    rejected(lift(a), "step 4 is not the step");
}

// Second review, fix 1: text typed by key presses is never lifted.
#[test]
fn a_run_that_types_by_key_press_is_refused_before_any_call() {
    let run = verified_trace(
        "search for a",
        vec![
            plan_step(press("cmd+k"), "focused(id=search)"),
            plan_step(press("a"), "value(id=search) == \"a\""),
        ],
    );
    let answer = json!({"routine": {"id": "x", "triggers": ["search for a"], "reversible": false,
        "goal": "focused(id=search)",
        "routes": [{"via": "ui", "steps": [
            {"press": "cmd+k", "expect": "focused(id=search)"},
            {"press": "a", "expect": "value(id=search) == \"a\""}]}]}});
    let (r, provider) = lift_answer(&run, &answer.to_string());
    rejected(r, "step 1 types text by key press");
    assert_eq!(provider.connect_attempts(), 0);
    let out: LiftOutput = serde_json::from_value(answer).unwrap();
    let risks = vec![None, None];
    let errs = check_lifted(&run.0, &run.1, &risks, out).unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("types text by key press")),
        "{errs:?}"
    );
}

// Second review, fix 2: a placeholder count that differs is unproven.
#[test]
fn a_run_slot_split_into_two_routine_slots_is_rejected() {
    let mut a = good_answer();
    a["routine"]["slots"]["first"] = json!({"type": "String"});
    a["routine"]["slots"]["last"] = json!({"type": "String"});
    a["bindings"]["first"] = json!("maria");
    a["bindings"]["last"] = json!("garcia");
    steps(&mut a)[2]["ax_press"]["title"] = json!("{first} {last}");
    steps(&mut a)[2]["expect"] = json!("window.title contains \"{first} {last}\"");
    rejected(lift(a), "not one-to-one");
}

// Second review, fix 2: a multi-word value inside a URL is found.
#[test]
fn a_value_percent_encoded_in_a_url_is_a_leak() {
    let mut open = plan_step(
        StepAction::Open("https://example.com/search?q={q}".into()),
        "exists(role=Window)",
    );
    open.slots.insert("q".into(), "hello there".into());
    let run = traced(
        "search the web for hello there",
        vec![(open, Some(fixture_tree(None)))],
    );
    let answer = json!({"routine": {"id": "x", "triggers": ["search the web for {q}"],
        "slots": {"q": {"type": "String"}}, "reversible": false, "goal": "exists(role=Window)",
        "routes": [{"via": "ui", "steps": [
            {"open": "https://example.com/search?q=hello%20there", "expect": "exists(role=Window)"}]}]},
        "bindings": {"q": "hello there"}});
    rejected(
        lift_answer(&run, &answer.to_string()).0,
        "step 0 holds a value",
    );
}

// Second review, fix 3: unpaired or unused slots fail closed.
#[test]
fn a_slot_missing_from_the_reproducing_trigger_is_rejected() {
    let mut a = good_answer();
    a["routine"]["slots"]["extra"] = json!({"type": "String"});
    a["bindings"]["extra"] = json!("saying");
    rejected(lift(a), "not in the trigger that reproduces the request");
}

#[test]
fn a_placeholder_over_literal_text_with_two_candidate_slots_is_rejected() {
    let mut steps_ = message_steps(Some("send"));
    steps_[1].0.action = StepAction::Type("Maria Garcia".into());
    steps_[1].0.slots.clear();
    steps_[1].0.expect = Some("value(id=search) == \"Maria Garcia\"".into());
    let run = traced(REQUEST, steps_);
    let mut a = good_answer();
    a["routine"]["slots"]["who"] = json!({"type": "Contact", "resolve": "entity_cache"});
    a["bindings"]["who"] = json!("maria garcia");
    rejected(lift_answer(&run, &a.to_string()).0, "ambiguous");
}

/// A list row whose name is the value of a title-less field, as in a
/// Finder list.
fn file_row_tree(name: &str) -> reflex_types::AxTree {
    let mut field = reflex_types::AxNode::new("TextField");
    field.value = Some(name.into());
    let mut cell = reflex_types::AxNode::new("Cell");
    cell.children.push(field);
    let mut row = reflex_types::AxNode::new("Row");
    row.children.push(cell);
    tree(vec![row])
}

fn by_value_answer(title: &str, binding: Option<(&str, &str)>) -> Value {
    let (slots, bindings) = match binding {
        Some((k, v)) => (json!({ k: {"type": "String"} }), json!({ k: v })),
        None => (json!({}), json!({})),
    };
    let trigger = match binding {
        Some((k, _)) => format!("press {{{k}}}"),
        None => "press bench old".to_owned(),
    };
    json!({
        "routine": {
            "id": "learned",
            "triggers": [trigger],
            "slots": slots,
            "goal": format!("exists(role=TextField, title=\"{title}\")"),
            "reversible": false,
            "routes": [{"via": "ui", "steps": [
                {"ax_press": {"role": "TextField", "title": title},
                 "expect": format!("exists(role=TextField, title=\"{title}\")")}
            ]}]
        },
        "bindings": bindings
    })
}

#[test]
fn a_step_that_names_its_element_by_the_elements_value_is_never_stored() {
    let step = plan_step(
        StepAction::AxPress(reflex_types::Selector::role("TextField").with_title("Bench old")),
        "exists(role=TextField, title=\"Bench old\")",
    );
    let run = traced(
        "press bench old",
        vec![(step, Some(file_row_tree("Bench old")))],
    );
    let (out, _) = lift_answer(&run, &by_value_answer("Bench old", None).to_string());
    rejected(out, "step 0 names its element by the element's value");
    let (out, _) = lift_answer(&run, &by_value_answer("Bench old", None).to_string());
    rejected(out, "the check of step 0 names an element by its value");
}

#[test]
fn a_value_named_element_from_a_slot_placeholder_is_not_refused_for_it() {
    let mut step = plan_step(
        StepAction::AxPress(reflex_types::Selector::role("TextField").with_title("{file}")),
        "exists(role=TextField, title=\"{file}\")",
    );
    step.slots.insert("file".into(), "bench old".into());
    let run = traced(
        "press bench old",
        vec![(step, Some(file_row_tree("bench old")))],
    );
    let (out, _) = lift_answer(
        &run,
        &by_value_answer("{file}", Some(("file", "bench old"))).to_string(),
    );
    if let Err(LiftError::Rejected(reasons)) = &out {
        assert!(
            !reasons
                .iter()
                .any(|r| r.contains("by the element's value") || r.contains("by its value")),
            "{reasons:?}"
        );
    }
}

#[test]
fn a_titled_element_is_not_refused_as_named_by_value() {
    let mut row = reflex_types::AxNode::new("Row");
    row.title = Some("Bench old".into());
    let step = plan_step(
        StepAction::AxPress(reflex_types::Selector::role("Row").with_title("Bench old")),
        "exists(role=Row, title=\"Bench old\")",
    );
    let run = traced("press bench old", vec![(step, Some(tree(vec![row])))]);
    let mut answer = by_value_answer("Bench old", None);
    answer["routine"]["routes"][0]["steps"][0]["ax_press"]["role"] = json!("Row");
    answer["routine"]["routes"][0]["steps"][0]["expect"] =
        json!("exists(role=Row, title=\"Bench old\")");
    answer["routine"]["goal"] = json!("exists(role=Row, title=\"Bench old\")");
    let (out, _) = lift_answer(&run, &answer.to_string());
    if let Err(LiftError::Rejected(reasons)) = &out {
        assert!(
            !reasons
                .iter()
                .any(|r| r.contains("by the element's value") || r.contains("by its value")),
            "{reasons:?}"
        );
    }
}
