//! Tier 2, the local decision model, as the app uses it.
//!
//! - **Off by default** (`tier2.enabled`, the `tier2_enabled` setting). The
//!   runtime is compiled in only with the `tier2` cargo feature (it turns on
//!   `reflex-decide/llama`, which needs cmake); without it the setting is
//!   not offered and nothing loads ([`AVAILABLE`]).
//! - **Loaded once**, at start when enabled or when switched on, through
//!   [`Tier2Parts::load`]: `reflex_decide::load_tier2` checks the pinned
//!   file's checksum and guards the model. A load that fails is a notice
//!   and the session runs without tier 2.
//! - **The matcher's decider** with the [`reflex_decide::HashEmbedder`]
//!   shortlist. The front window's tree is given to the matcher only while
//!   a decider is set (the matcher reads it redacted, only to narrow among
//!   reversible routines); it is never stored or logged here.
//! - **Asks first** ([`asks_first`]): a routine tier 2 picked runs only
//!   after "I think you mean: <sentence>. Run it?" when it is risky (a
//!   step with a declared or built-in risk, or irreversible) or not active,
//!   whatever the gate thinks of each step. The gate still runs.
//! - **Timed**: the matcher call that tier 2 decided is the run's inference
//!   clock.

use reflex_types::{DecisionModel, Routine, Status};
use std::sync::Arc;

/// True when this build has the tier 2 runtime (the `tier2` feature).
pub const AVAILABLE: bool = cfg!(feature = "tier2");

/// Loads the decision model, once. `Err` is a line for the user.
pub type LoadDecider = Arc<dyn Fn() -> Result<Arc<dyn DecisionModel>, String> + Send + Sync>;

/// What the session needs for tier 2.
#[derive(Clone, Default)]
pub struct Tier2Parts {
    /// Use tier 2 at start.
    pub enabled: bool,
    /// Loads the model. `None`: tier 2 cannot be turned on.
    pub load: Option<LoadDecider>,
}

impl std::fmt::Debug for Tier2Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tier2Parts")
            .field("enabled", &self.enabled)
            .field("load", &self.load.is_some())
            .finish()
    }
}

/// The loader of the configured model: `reflex_decide::load_tier2` with
/// the setting switched on (the caller decides when to load). In a build
/// without the runtime it fails with the feature named.
pub fn loader(config: &reflex_decide::Tier2Config) -> LoadDecider {
    let config = reflex_decide::Tier2Config {
        enabled: true,
        ..config.clone()
    };
    Arc::new(move || match reflex_decide::load_tier2(&config) {
        Ok(Some(t2)) => Ok(t2.model),
        Ok(None) => Err("tier 2 is off".into()),
        Err(e) => Err(format!("tier 2 not loaded: {e}")),
    })
}

/// The question before a routine tier 2 picked runs.
pub fn question(sentence: &str) -> String {
    format!("I think you mean: {sentence}. Run it?")
}

/// True when a step of the routine declares a risk, or calls a built-in
/// action the executor gives one (lock, sleep, empty the trash, ...).
pub fn has_risky_step(r: &Routine) -> bool {
    r.routes
        .iter()
        .flat_map(|route| route.steps())
        .any(|s| s.risk.is_some() || reflex_act::system::action_risk(&s.action).is_some())
}

/// True when a routine tier 2 picked must be confirmed before it runs: it
/// is irreversible (`irreversible`, as the matcher reads it), has a risky
/// step, or is not active.
pub fn asks_first(r: &Routine, irreversible: bool) -> bool {
    irreversible || !r.reversible || has_risky_step(r) || r.status != Status::Active
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_sentence() {
        assert_eq!(
            question("mute fixture"),
            "I think you mean: mute fixture. Run it?"
        );
    }

    fn routine(status: Status, risk: Option<&str>, reversible: bool) -> Routine {
        let risk = risk.map_or(String::new(), |r| format!(", risk: {r}"));
        let mut r: Routine = serde_yaml_ng::from_str(&format!(
            "id: t.r\ntriggers: [\"do it\"]\nreversible: {reversible}\nroutes:\n  - via: ui\n    steps:\n      - {{ press: cmd+k{risk} }}\n"
        ))
        .unwrap();
        r.status = status;
        r
    }

    #[test]
    fn risky_or_not_active_asks_first() {
        assert!(!asks_first(&routine(Status::Active, None, true), false));
        assert!(asks_first(&routine(Status::Active, None, true), true));
        assert!(asks_first(&routine(Status::Active, None, false), false));
        assert!(asks_first(
            &routine(Status::Active, Some("send"), true),
            false
        ));
        assert!(asks_first(&routine(Status::Shadow, None, true), false));
    }

    #[test]
    fn the_setting_is_offered_only_with_the_runtime() {
        let parsed = crate::settings::Change::parse("tier2_enabled", &serde_json::json!(true));
        assert_eq!(parsed.is_ok(), AVAILABLE);
    }

    #[test]
    fn without_the_feature_the_loader_names_it() {
        if AVAILABLE {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let load = loader(&reflex_decide::Tier2Config {
            models_dir: Some(dir.path().to_owned()),
            ..Default::default()
        });
        let e = load().err().expect("no model in an empty folder");
        assert!(e.starts_with("tier 2 not loaded"), "{e}");
    }
}
