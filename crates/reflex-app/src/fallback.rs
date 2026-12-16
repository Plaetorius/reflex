//! The fallback model for requests no route matches: Claude through
//! `reflex-plan`, when this build has the `anthropic` feature and the
//! configuration asks for it. This crate makes no network call itself.

use crate::config::{Fallback as FallbackConfig, FallbackProvider};
use reflex_plan::anthropic::{SpendGuard, SpendReport, DEFAULT_MODEL, KEY_ENV_VAR, PROVIDER_NAME};
use reflex_plan::{PlanStats, PlannerConfig, TextPlanner};
use reflex_types::{AppId, LlmProvider, Planner, Store};
use std::sync::Arc;

/// Reads what happened during the step planner's last request
/// ([`TextPlanner::last_stats`]): the goal it declared and whether it held,
/// turns, re-plans, budget stops.
pub type PlanStatsSource = Arc<dyn Fn() -> PlanStats + Send + Sync>;

/// The step planner over the accessibility tree (`fallback.plan_steps`):
/// [`PlannerConfig::step_loop`] (a goal first, an `expect` on every step,
/// hard caps on steps, turns, re-plans and $0.02 per request) and the
/// store, for app maps and recorded URL schemes.
pub fn step_loop_planner(
    provider: Arc<dyn LlmProvider>,
    store: Option<Arc<dyn Store>>,
) -> Arc<TextPlanner> {
    let planner = TextPlanner::new(provider, PlannerConfig::step_loop());
    Arc::new(match store {
        Some(s) => planner.with_store(s),
        None => planner,
    })
}

/// The stats of `planner`'s last request.
pub fn stats_of(planner: &Arc<TextPlanner>) -> PlanStatsSource {
    let p = planner.clone();
    Arc::new(move || p.last_stats())
}

/// Whether step planning may send the tree of `app` (the app in front)
/// to the provider: only when its id, or the bundle id of its app map, is
/// in `plan_apps` (compared without regard to case). No app, or an empty
/// list: never.
pub fn plan_allowed(plan_apps: &[String], app: Option<&AppId>, map_bundle: Option<&str>) -> bool {
    // The planner's own rule, so the app and the planner never disagree.
    reflex_plan::plan_allowed(plan_apps, app, map_bundle)
}

/// One line of a step plan's stats, for the engine's log (stderr): counts
/// and whether the goal held, never the goal's text (model output that may
/// quote typed text).
pub fn describe_plan_stats(s: &PlanStats) -> String {
    let goal = match (s.goal.is_some(), s.goal_reached) {
        (false, _) => "none",
        (true, Some(true)) => "reached",
        (true, Some(false)) => "not reached",
        (true, None) => "not checked",
    };
    format!(
        "plan: {} steps, {} turns, {} re-plans, {} invalid lines, goal {goal} ({} checks), {} budget stops",
        s.steps, s.turns, s.replans, s.invalid_lines, s.goal_checks, s.budget_stops
    )
}

/// The fallback as configured.
pub struct Fallback {
    /// The planner, when one could be built.
    pub planner: Option<Arc<dyn Planner>>,
    /// One line on what is configured, or why there is no fallback.
    pub note: String,
    /// The same planner, taking the vocabulary.
    pub vocab_planner: Option<Arc<dyn crate::vocab::VocabularyPlanner>>,
    /// Extra spoken forms for public names, under the same spend guard.
    pub forms: Option<Arc<dyn crate::vocab::SpokenFormsSource>>,
    /// Picks an existing routine for an unmatched request (D38), under the
    /// same spend guard.
    pub picker: Option<Arc<dyn crate::pick::RoutinePicker>>,
    /// The step planner's stats, read after each plan.
    pub plan_stats: Option<PlanStatsSource>,
    /// The provider and spend guard learning uses (see [`crate::learn`]).
    pub learn: Option<crate::learn::LearnSource>,
}

impl std::fmt::Debug for Fallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fallback")
            .field("planner", &self.planner.is_some())
            .field("picker", &self.picker.is_some())
            .field("plan_stats", &self.plan_stats.is_some())
            .field("note", &self.note)
            .finish()
    }
}

impl Fallback {
    /// The step planner when the configuration lets it plan steps
    /// (`fallback.plan_steps`), else `None`: an unmatched request the model
    /// picks no routine for says "no match".
    pub fn step_planner(&self, cfg: &FallbackConfig) -> Option<Arc<dyn Planner>> {
        if cfg.plan_steps {
            self.planner.clone()
        } else {
            None
        }
    }

    /// The step planner's stats, when it plans steps.
    pub fn step_stats(&self, cfg: &FallbackConfig) -> Option<PlanStatsSource> {
        if cfg.plan_steps {
            self.plan_stats.clone()
        } else {
            None
        }
    }
}

/// True when this build can call the Anthropic API.
pub const ANTHROPIC_BUILT_IN: bool = cfg!(feature = "anthropic");

/// The model a configuration names, or the provider's default.
pub fn model_of(cfg: &FallbackConfig) -> String {
    if cfg.model.trim().is_empty() {
        DEFAULT_MODEL.to_owned()
    } else {
        cfg.model.trim().to_owned()
    }
}

/// Builds the fallback the configuration asks for: the routine picker, and
/// the step planner (used only when `plan_steps` is on; see
/// [`Fallback::step_planner`]). Opening the connection waits for the first
/// request that needs it.
pub fn build(cfg: &FallbackConfig) -> Fallback {
    build_with_store(cfg, None)
}

/// [`build`], with the store the step planner reads app maps and URL
/// schemes from.
pub fn build_with_store(cfg: &FallbackConfig, store: Option<Arc<dyn Store>>) -> Fallback {
    match cfg.provider {
        FallbackProvider::None => Fallback {
            planner: None,
            note: "no fallback configured: unmatched requests say \"no match\"".into(),
            vocab_planner: None,
            forms: None,
            picker: None,
            plan_stats: None,
            learn: None,
        },
        FallbackProvider::Anthropic => anthropic(cfg, store),
    }
}

/// The note's words on step planning.
#[cfg_attr(not(feature = "anthropic"), allow(dead_code))]
fn steps_note(cfg: &FallbackConfig) -> String {
    match (cfg.plan_steps, cfg.plan_apps.len()) {
        (false, _) => "routine pick (plan_steps off)".into(),
        (true, 0) => "routine pick (plan_steps on, but plan_apps is empty: no app allowed)".into(),
        (true, n) => format!("routine pick, then step planning in {n} allowed app(s)"),
    }
}

#[cfg(feature = "anthropic")]
fn anthropic(cfg: &FallbackConfig, store: Option<Arc<dyn Store>>) -> Fallback {
    use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
    let model = model_of(cfg);
    let provider =
        match AnthropicProvider::new(AnthropicConfig::for_model(&model), default_key_source()) {
            Ok(p) => p.with_guard(Arc::new(SpendGuard::with_defaults())),
            Err(e) => {
                return Fallback {
                    planner: None,
                    note: format!("fallback {PROVIDER_NAME}/{model} not available: {e}"),
                    vocab_planner: None,
                    forms: None,
                    picker: None,
                    plan_stats: None,
                    learn: None,
                }
            }
        };
    let provider = Arc::new(provider);
    let planner = step_loop_planner(provider.clone(), store);
    let guard = provider.guard().clone();
    let learn = crate::learn::LearnSource {
        provider: provider.clone(),
        // Over the day's or the month's cap already: nothing is asked.
        budget: Some(Arc::new(move || {
            guard
                .check(0.0)
                .map_err(|r| crate::pick::budget_line(&r).to_owned())
        })),
    };
    Fallback {
        planner: Some(planner.clone()),
        note: format!("fallback: {PROVIDER_NAME}/{model}: {}", steps_note(cfg)),
        plan_stats: Some(stats_of(&planner)),
        vocab_planner: Some(planner),
        picker: Some(Arc::new(crate::pick::AnthropicPicker(provider.clone()))),
        forms: Some(Arc::new(AnthropicForms(provider))),
        learn: Some(learn),
    }
}

/// Extra spoken forms from Claude, for app and dependency names only, under
/// the spend guard (`reflex_plan::anthropic::generate_spoken_forms`).
#[cfg(feature = "anthropic")]
struct AnthropicForms(Arc<reflex_plan::anthropic::AnthropicProvider>);

#[cfg(feature = "anthropic")]
impl crate::vocab::SpokenFormsSource for AnthropicForms {
    fn extra_forms(
        &self,
        terms: &[reflex_types::Term],
    ) -> (Vec<(String, Vec<String>)>, Option<String>) {
        let r = reflex_plan::anthropic::generate_spoken_forms(
            terms,
            &self.0,
            &reflex_plan::spoken::SpokenLimits::default(),
        );
        (r.forms, r.error)
    }
}

#[cfg(not(feature = "anthropic"))]
fn anthropic(cfg: &FallbackConfig, _store: Option<Arc<dyn Store>>) -> Fallback {
    Fallback {
        planner: None,
        vocab_planner: None,
        forms: None,
        picker: None,
        plan_stats: None,
        learn: None,
        note: format!(
            "fallback {PROVIDER_NAME}/{} is configured but this build has no network \
             transport: rebuild with --features anthropic",
            model_of(cfg)
        ),
    }
}

/// True when a key for the Anthropic API is present in the Keychain or the
/// environment. The key is never printed; it is dropped at once.
pub fn key_present() -> bool {
    if std::env::var_os(KEY_ENV_VAR).is_some_and(|v| !v.is_empty()) {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use reflex_plan::KeySource;
        reflex_plan::KeychainKeySource.key(PROVIDER_NAME).is_ok()
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Spend so far from the planner's ledger, as one line, or why it cannot be
/// read.
pub fn spend_line() -> String {
    match SpendGuard::with_defaults().report() {
        Ok(r) => describe_spend(&r),
        Err(e) => format!("spend: cannot read the ledger ({e})"),
    }
}

/// Spend today and this month in US dollars, from the same ledger as
/// [`spend_line`]; `None` when it cannot be read.
pub fn spend_figures() -> Option<(f64, f64)> {
    SpendGuard::with_defaults()
        .report()
        .ok()
        .map(|r| (r.today_usd, r.month_usd))
}

/// One line for a spend report.
pub fn describe_spend(r: &SpendReport) -> String {
    format!(
        "spent today ${:.2} of ${:.2}, this month ${:.2} of ${:.2}{}",
        r.today_usd,
        r.limits.per_day_usd,
        r.month_usd,
        r.limits.per_month_usd,
        if r.warning { " (near the limit)" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_apps_allow_only_the_listed_apps() {
        let fixture = AppId::from("fixture");
        let list = vec!["dev.reflex.fixture".to_owned()];
        assert!(plan_allowed(
            &list,
            Some(&fixture),
            Some("dev.reflex.fixture")
        ));
        assert!(plan_allowed(
            &list,
            Some(&AppId::from("DEV.reflex.FIXTURE")),
            None
        ));
        assert!(!plan_allowed(
            &list,
            Some(&AppId::from("com.example.other")),
            None
        ));
        assert!(!plan_allowed(&list, None, Some("dev.reflex.fixture")));
        assert!(!plan_allowed(
            &[],
            Some(&fixture),
            Some("dev.reflex.fixture")
        ));
        assert!(!plan_allowed(&[" ".into()], Some(&fixture), Some(" ")));
    }

    #[test]
    fn the_default_config_allows_no_app() {
        let cfg = FallbackConfig::default();
        assert!(!cfg.plan_steps);
        assert!(cfg.plan_apps.is_empty());
    }
}
