//! Spoken-form generation without the network: which names may be sent,
//! the request body, validation of the answer, and the planning gate.
use reflex_plan::anthropic::{AnthropicConfig, BudgetLimits, SpendGuard, PLANNING_QUIET_MS};
use reflex_plan::spoken::{
    eligible_terms, parse_spoken_forms, request_body, valid_spoken_form, SpokenLimits,
};
use reflex_types::{Term, TermSource};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Names that must never be sent, one per source that may not leave
/// (D37: dependencies and the project's own name included).
const PRIVATE: &[(&str, TermSource)] = &[
    ("Maria Lopez", TermSource::Entity),
    ("Quarterly Plan Draft", TermSource::OnScreen),
    ("myprivateword", TermSource::User),
    ("serde_json", TermSource::Project),
    ("acme-internal-tool", TermSource::ProjectName),
];

fn mixed() -> Vec<Term> {
    let mut v = vec![Term::new("Xcode", TermSource::InstalledApp)];
    v.extend(PRIVATE.iter().map(|(n, s)| Term::new(n, *s)));
    v.push(Term::new("Xcode", TermSource::InstalledApp));
    v.push(Term::new(&"a".repeat(65), TermSource::InstalledApp));
    v.push(Term::new("bad\nname", TermSource::InstalledApp));
    v
}

#[test]
fn only_installed_app_names_are_eligible() {
    assert_eq!(
        eligible_terms(&mixed(), &SpokenLimits::default()),
        ["Xcode"]
    );
    for (name, source) in PRIVATE {
        assert!(
            eligible_terms(&[Term::new(name, *source)], &SpokenLimits::default()).is_empty(),
            "{source:?} term {name} is eligible"
        );
    }
}

#[test]
fn the_request_body_holds_no_entity_on_screen_user_or_project_term() {
    let limits = SpokenLimits::default();
    let names = eligible_terms(&mixed(), &limits);
    let body = request_body(&AnthropicConfig::default(), &names, &limits).to_string();
    for (name, _) in PRIVATE {
        assert!(!body.contains(name), "{name} leaked into {body}");
    }
    assert!(body.contains("Xcode"));
    assert!(body.contains(r#""max_tokens":2048"#), "{body}");
    assert!(!body.contains("cache_control"));
}

#[test]
fn forms_are_lower_case_words_within_bounds() {
    let l = SpokenLimits::default();
    for ok in ["next j s", "next js", "café"] {
        assert!(valid_spoken_form(ok, &l), "{ok}");
    }
    for bad in [
        "",
        "Next js",
        "next  js",
        " next",
        "next3",
        "next.js",
        "next-js",
        "a b c d e f g h i j k",
    ] {
        assert!(!valid_spoken_form(bad, &l), "{bad:?}");
    }
    assert!(!valid_spoken_form(&"a".repeat(49), &l));
}

#[test]
fn the_answer_is_validated_and_unasked_names_are_ignored() {
    let l = SpokenLimits::default();
    let asked = vec![
        "NextJS".to_owned(),
        "serde_json".to_owned(),
        "Xcode".to_owned(),
    ];
    let answer = "```json\n\
        {\"term\": \"serde_json\", \"spoken\": [\"serde json\", \"Serde JSON\", \"serde json\", \"serdy jason\"]}\n\
        {\"term\": \"Maria Lopez\", \"spoken\": [\"maria lopez\"]}\n\
        not json at all\n\
        {\"term\": \"NextJS\", \"spoken\": [\"next j s\", \"next js\", \"nextjs\", \"next jay ess\", \"fifth\"]}\n\
        {\"term\": \"NextJS\", \"spoken\": [\"second line ignored\"]}\n\
        {\"term\": \"Xcode\", \"spoken\": [\"X code\", 3]}\n\
        ```";
    assert_eq!(
        parse_spoken_forms(answer, &asked, &l),
        vec![
            (
                "NextJS".to_owned(),
                vec!["next j s", "next js", "nextjs", "next jay ess"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            ),
            (
                "serde_json".to_owned(),
                vec!["serde json".to_owned(), "serdy jason".to_owned()]
            ),
        ]
    );
}

#[test]
fn planning_in_flight_holds_back_background_work() {
    let now = Arc::new(AtomicU64::new(1_000_000));
    let clock = Arc::clone(&now);
    let guard = Arc::new(
        SpendGuard::new(BudgetLimits::default(), None)
            .with_clock(move || clock.load(Ordering::SeqCst)),
    );
    assert!(!guard.planning_busy());
    let turn = guard.planning_turn();
    now.fetch_add(10 * PLANNING_QUIET_MS, Ordering::SeqCst);
    assert!(
        guard.planning_busy(),
        "an open turn is in flight however old"
    );
    drop(turn);
    assert!(guard.planning_busy(), "just ended");
    now.fetch_add(PLANNING_QUIET_MS, Ordering::SeqCst);
    assert!(!guard.planning_busy());
}

#[test]
fn the_planner_engine_cannot_reach_spoken_form_generation() {
    // The entry point takes the concrete AnthropicProvider; the engine and
    // both planners hold only a `dyn LlmProvider` and never name it.
    for (file, src) in [
        ("engine.rs", include_str!("../src/engine.rs")),
        ("text.rs", include_str!("../src/text.rs")),
        ("realtime.rs", include_str!("../src/realtime.rs")),
    ] {
        assert!(!src.contains("spoken"), "{file} mentions spoken forms");
        assert!(
            !src.contains("AnthropicProvider"),
            "{file} names the provider"
        );
    }
}
