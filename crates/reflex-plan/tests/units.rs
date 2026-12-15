//! Tests backend selection, provider names, and API key handling.
use reflex_plan::{choose_backend, valid_provider_name, ApiKey, EnvKeySource, KeySource};
use reflex_types::{LlmError, PlanBackend};

#[test]
fn backend_precedence_table() {
    use PlanBackend::{Realtime as R, Text as T};
    for (store, map, enabled, want) in [
        (Some(T), Some(R), true, T),
        (Some(R), None, false, R),
        (None, Some(T), true, T),
        (None, Some(R), false, R),
        (None, None, true, R),
        (None, None, false, T),
    ] {
        assert_eq!(choose_backend(store, map, enabled), want);
    }
}

#[test]
fn keys_are_redacted_and_environment_lookup_is_isolated() {
    let key = ApiKey::new("sk-secret-123".into());
    assert_eq!(format!("{key:?}"), "***");
    assert!(!format!("{key:?}").contains("sk-secret"));
    assert_eq!(key.expose(), "sk-secret-123");
    let source = EnvKeySource::with_lookup(|name| {
        (name == "REFLEX_TEST_FAKE_KEY").then(|| "lookup-secret".to_owned())
    })
    .var("acme", "REFLEX_TEST_FAKE_KEY");
    assert_eq!(source.key("acme").unwrap().expose(), "lookup-secret");
    let absent = EnvKeySource::with_lookup(|_| None).var("acme", "REFLEX_TEST_FAKE_KEY");
    let err = absent.key("acme").unwrap_err();
    assert!(matches!(err, LlmError::NoKey(ref p) if p == "acme"));
    assert!(!err.to_string().contains("lookup-secret"));
    assert!(absent.key("unmapped").is_err());
    let variable = "REFLEX_PLAN_TEST_KEY_9F174E";
    std::env::set_var(variable, "environment-secret");
    let result = EnvKeySource::new().var("acme", variable).key("acme");
    std::env::remove_var(variable);
    assert_eq!(result.unwrap().expose(), "environment-secret");
}

#[test]
fn provider_names_are_restricted() {
    for valid in ["openai", "google/gemini-x"] {
        assert!(valid_provider_name(valid));
    }
    for invalid in ["", "-w", "a b"] {
        assert!(!valid_provider_name(invalid));
    }
}
