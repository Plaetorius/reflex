//! The fallback model for requests no route matches: Claude through
//! `reflex-plan`, when this build has the `anthropic` feature and the
//! configuration asks for it. This crate makes no network call itself.

use crate::config::{Fallback as FallbackConfig, FallbackProvider};
use reflex_plan::anthropic::{SpendGuard, SpendReport, DEFAULT_MODEL, KEY_ENV_VAR, PROVIDER_NAME};
use reflex_types::Planner;
use std::sync::Arc;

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
}

impl std::fmt::Debug for Fallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fallback")
            .field("planner", &self.planner.is_some())
            .field("picker", &self.picker.is_some())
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
    match cfg.provider {
        FallbackProvider::None => Fallback {
            planner: None,
            note: "no fallback configured: unmatched requests say \"no match\"".into(),
            vocab_planner: None,
            forms: None,
            picker: None,
        },
        FallbackProvider::Anthropic => anthropic(cfg),
    }
}

#[cfg(feature = "anthropic")]
fn anthropic(cfg: &FallbackConfig) -> Fallback {
    use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
    use reflex_plan::{PlannerConfig, TextPlanner};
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
                }
            }
        };
    let provider = Arc::new(provider);
    let planner = Arc::new(TextPlanner::new(provider.clone(), PlannerConfig::default()));
    Fallback {
        planner: Some(planner.clone()),
        note: if cfg.plan_steps {
            format!("fallback: {PROVIDER_NAME}/{model}: routine pick, then step planning")
        } else {
            format!("fallback: {PROVIDER_NAME}/{model}: routine pick (plan_steps off)")
        },
        vocab_planner: Some(planner),
        picker: Some(Arc::new(crate::pick::AnthropicPicker(provider.clone()))),
        forms: Some(Arc::new(AnthropicForms(provider))),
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
fn anthropic(cfg: &FallbackConfig) -> Fallback {
    Fallback {
        planner: None,
        vocab_planner: None,
        forms: None,
        picker: None,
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
