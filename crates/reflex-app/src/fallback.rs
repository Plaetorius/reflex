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
    step_loop_planner_with(provider, store, PlannerConfig::step_loop())
}

/// [`step_loop_planner`] with its configuration given: the fallback builds
/// it from [`planner_config`].
pub fn step_loop_planner_with(
    provider: Arc<dyn LlmProvider>,
    store: Option<Arc<dyn Store>>,
    config: PlannerConfig,
) -> Arc<TextPlanner> {
    let planner = TextPlanner::new(provider, config);
    Arc::new(match store {
        Some(s) => planner.with_store(s),
        None => planner,
    })
}

/// The planner's configuration for `cfg`: [`PlannerConfig::step_loop`]
/// with the planning list (`plan_apps`: a plan that moves to another
/// allowed app reads that app's tree) and, for a one-shot run that asked
/// for it (`reflex run --model-output-file`), the model's raw output kept
/// in memory for the caller; the model thinks or not as
/// `fallback.planner_thinking` says.
pub fn planner_config(cfg: &FallbackConfig, keep_model_output: bool) -> PlannerConfig {
    PlannerConfig {
        plan_apps: Some(cfg.plan_apps.clone()),
        keep_model_output,
        thinking: cfg.planner_thinking.planner(),
        ..PlannerConfig::step_loop()
    }
}

/// Opens (or refreshes) the provider's connection ahead of a call and
/// checks the key and the model; returns the round trip. Sends nothing of
/// the user's and is not billed. The one hook every warm-up goes through.
pub type Warm =
    Arc<dyn Fn(&reflex_types::CancelToken) -> Result<std::time::Duration, String> + Send + Sync>;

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

/// Words that put the app named right after them in charge of the
/// request: "... in Finder", "dans Notes", "on Safari", "open Notes",
/// "switch to Mail".
const APP_MARKERS: &[&str] = &[
    "in", "dans", "on", "sur", "open", "launch", "start", "ouvre", "lance", "to",
];

/// Words that end a file or folder name: an app named a few words before
/// one ("the Reflex Bench folder") is part of that name, not the app the
/// request acts in.
const ITEM_WORDS: &[&str] = &[
    "folder",
    "folders",
    "file",
    "files",
    "document",
    "documents",
    "dossier",
    "dossiers",
    "fichier",
    "fichiers",
];

/// How many words after an app name an [`ITEM_WORDS`] word may stand for
/// the name to count as part of a file or folder name.
const ITEM_REACH: usize = 3;

/// The bundle id of the app a request acts in, among the installed apps
/// it names by name as whole words (ignoring case; the longest name at a
/// place, "Visual Studio Code" over "Code"), keeping only apps for which
/// `allowed` holds:
///
/// 1. the first app named right after "in", "dans", "on", "sur" ("... in
///    finder"), or after "open", "launch", "start", "ouvre", "lance" or
///    "to" ("open notes, then show it in Finder" starts in Notes);
/// 2. otherwise the first app named.
///
/// Either way a name that is part of a file or folder name (followed
/// within three words by "folder", "file", "document", "dossier",
/// "fichier": "the Reflex Bench folder") is left out.
///
/// `None` when it names none.
pub fn request_app(
    text: &str,
    installed: &[reflex_store::InstalledApp],
    allowed: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let names: Vec<(Vec<String>, &str)> = installed
        .iter()
        .map(|a| {
            let n: Vec<String> = a
                .name
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_lowercase)
                .collect();
            (n, a.bundle_id.as_str())
        })
        .filter(|(n, _)| !n.is_empty())
        .collect();
    // (where, how many words, bundle id), in the order the text names them.
    let named: Vec<(usize, usize, &str)> = (0..words.len())
        .filter_map(|i| {
            names
                .iter()
                .filter(|(n, b)| words[i..].starts_with(n) && allowed(b))
                .max_by_key(|(n, _)| n.len())
                .map(|(n, b)| (i, n.len(), *b))
        })
        .collect();
    let in_item_name = |i: usize, len: usize| {
        words
            .iter()
            .skip(i + len)
            .take(ITEM_REACH)
            .any(|w| ITEM_WORDS.contains(&w.as_str()))
    };
    let named: Vec<&(usize, usize, &str)> = named
        .iter()
        .filter(|(i, len, _)| !in_item_name(*i, *len))
        .collect();
    let after_marker = named
        .iter()
        .find(|(i, _, _)| *i > 0 && APP_MARKERS.contains(&words[i - 1].as_str()));
    after_marker
        .or_else(|| named.first())
        .map(|(_, _, b)| (*b).to_owned())
}

/// The app one step of a plan acts on, as the plan moves between apps:
///
/// - a launch acts on the app it launches (`resolve` turns a name into its
///   bundle id), and only when step planning is allowed there (`allowed`):
///   otherwise `Err` with that app, and nothing is run;
/// - any other step acts on the app in front (`front`) when it is allowed
///   there, else on the app the plan acted on last (`current`): a tree is
///   only ever read from, and a step only sent to, an allowed app.
pub fn step_app(
    action: &reflex_types::StepAction,
    front: Option<AppId>,
    current: Option<&AppId>,
    allowed: &dyn Fn(&AppId) -> bool,
    resolve: &dyn Fn(&str) -> AppId,
) -> Result<Option<AppId>, AppId> {
    if let reflex_types::StepAction::Launch(name) = action {
        let app = resolve(name);
        return if allowed(&app) {
            Ok(Some(app))
        } else {
            Err(app)
        };
    }
    match front {
        Some(f) if allowed(&f) => Ok(Some(f)),
        _ => Ok(current.cloned()),
    }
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
    /// Whether a routine pick and the planner's first turn may go out at
    /// the same time under the spend guard (see [`ParallelSpend`]).
    pub parallel_spend: Option<ParallelSpend>,
    /// The provider's warm-up (see [`Warm`]); `None` without a provider.
    pub warm: Option<Warm>,
}

/// Whether the spend guard allows a routine pick (the words sent, the
/// routines offered) and the planner's first turn together: their worst
/// cases summed must fit the per-request cap, the planner's own request
/// cap, and what is left of the day and the month. `false`: they go one
/// after the other. Asks nothing of the network.
pub type ParallelSpend =
    Arc<dyn Fn(&str, &[reflex_plan::pick::RoutineOption]) -> bool + Send + Sync>;

/// The bytes of a planner's first turn assumed for [`ParallelSpend`]
/// before its tree is read: the system prompt, the app map, a tree at
/// its budget and the request, rounded up.
pub const FIRST_TURN_BYTES: usize = 64 * 1024;

/// The worst cost of a pick of `options` for `request` and of a first
/// planner turn of [`FIRST_TURN_BYTES`] with `turn_max_tokens` of output,
/// at `prices`. `None` when the pick's body cannot be built.
pub fn pick_and_turn_cost(
    cfg: &reflex_plan::anthropic::AnthropicConfig,
    request: &str,
    options: &[reflex_plan::pick::RoutineOption],
    turn_max_tokens: u32,
) -> Option<f64> {
    use reflex_plan::anthropic::worst_case_cost;
    let prices = cfg.prices.as_ref()?;
    let body = reflex_plan::pick::request_body(cfg, request, options).ok()?;
    let pick = worst_case_cost(
        prices,
        body.to_string().len(),
        reflex_plan::pick::PICK_MAX_TOKENS,
    );
    let turn = worst_case_cost(
        prices,
        FIRST_TURN_BYTES,
        turn_max_tokens.min(cfg.max_output_tokens),
    );
    Some(pick + turn)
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
    build_with(cfg, store, false)
}

/// [`build_with_store`]; `keep_model_output` keeps the planner's raw
/// output per request ([`planner_config`]), for `reflex run
/// --model-output-file` only.
pub fn build_with(
    cfg: &FallbackConfig,
    store: Option<Arc<dyn Store>>,
    keep_model_output: bool,
) -> Fallback {
    let config = planner_config(cfg, keep_model_output);
    match cfg.provider {
        FallbackProvider::None => Fallback {
            planner: None,
            note: "no fallback configured: unmatched requests say \"no match\"".into(),
            vocab_planner: None,
            forms: None,
            picker: None,
            plan_stats: None,
            learn: None,
            parallel_spend: None,
            warm: None,
        },
        FallbackProvider::Anthropic => anthropic(cfg, store, config),
        FallbackProvider::OpenaiCompatible => openai_compatible(cfg, store, config),
    }
}

/// True when this build can call an OpenAI-compatible server.
pub const OPENAI_BUILT_IN: bool = cfg!(feature = "openai");

/// The `reflex-plan` settings of `fallback.openai_compatible`: lines or
/// tools, and a price card from the two prices when both are set (cache
/// reads and writes at the input price).
pub fn openai_config(c: &crate::config::OpenAiCompatible) -> reflex_plan::openai::OpenAiConfig {
    use reflex_plan::anthropic::{PriceCard, Prices};
    let mut cfg =
        reflex_plan::openai::OpenAiConfig::new(c.label.trim(), c.base_url.trim(), c.model.trim());
    cfg.output = match c.output {
        crate::config::OpenAiOutput::Lines => reflex_plan::openai::OutputMode::Lines,
        crate::config::OpenAiOutput::Tools => reflex_plan::openai::OutputMode::Tools,
    };
    cfg.prices = match (c.input_usd_per_mtok, c.output_usd_per_mtok) {
        (Some(input), Some(output)) => Some(PriceCard {
            normal: Prices {
                input,
                cache_write: input,
                cache_read: input,
                output,
            },
            long: None,
        }),
        _ => None,
    };
    cfg
}

/// A fallback with nothing in it, and why.
fn none_with(note: String) -> Fallback {
    Fallback {
        planner: None,
        note,
        vocab_planner: None,
        forms: None,
        picker: None,
        plan_stats: None,
        learn: None,
        parallel_spend: None,
        warm: None,
    }
}

/// The OpenAI-compatible fallback: the step planner (and learning) over
/// that server, under the same spend guard as Claude for a server off this
/// Mac. No routine pick and no spoken forms: those are Claude's. Its key,
/// for a server off this Mac, comes from the Keychain only.
#[cfg(feature = "openai")]
fn openai_compatible(
    cfg: &FallbackConfig,
    store: Option<Arc<dyn Store>>,
    config: PlannerConfig,
) -> Fallback {
    use reflex_plan::openai::OpenAiProvider;
    let c = &cfg.openai_compatible;
    let oc = openai_config(c);
    let label = oc.label.clone();
    if let Err(e) = oc.check() {
        return none_with(format!("fallback {label} not available: {e}"));
    }
    let key = if oc.is_local() {
        None
    } else {
        #[cfg(target_os = "macos")]
        {
            use reflex_plan::KeySource;
            match reflex_plan::KeychainKeySource.key(&c.key_account()) {
                Ok(k) => Some(k),
                Err(_) => {
                    return none_with(format!(
                        "fallback {label} not available: no key in the Keychain (account {})",
                        c.key_account()
                    ))
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        None
    };
    let provider = match OpenAiProvider::new(oc, key) {
        Ok(p) => p.with_guard(Arc::new(SpendGuard::with_defaults())),
        Err(e) => return none_with(format!("fallback {label} not available: {e}")),
    };
    let local = provider.config().is_local();
    let provider = Arc::new(provider);
    let warm: Warm = {
        let provider = provider.clone();
        Arc::new(move |cancel| provider.warm(cancel).map_err(|e| e.to_string()))
    };
    let planner = step_loop_planner_with(provider.clone(), store, config);
    let guard = provider.guard().clone();
    let learn = crate::learn::LearnSource {
        provider: provider.clone(),
        budget: (!local).then(|| {
            Arc::new(move || {
                guard
                    .check(0.0)
                    .map_err(|r| crate::pick::budget_line(&r).to_owned())
            }) as crate::learn::LearnBudget
        }),
    };
    let place = if local { "on this Mac" } else { "off this Mac" };
    let steps = match (cfg.plan_steps, cfg.plan_apps.len()) {
        (false, _) => "nothing to do: plan_steps is off (routine pick is Claude's)".to_owned(),
        (true, 0) => "step planning on, but plan_apps is empty: no app allowed".to_owned(),
        (true, n) => format!("step planning in {n} allowed app(s)"),
    };
    Fallback {
        planner: Some(planner.clone()),
        note: format!("fallback: {label}/{} ({place}): {steps}", c.model.trim()),
        plan_stats: Some(stats_of(&planner)),
        vocab_planner: Some(planner),
        picker: None,
        forms: None,
        learn: Some(learn),
        parallel_spend: None,
        warm: Some(warm),
    }
}

#[cfg(not(feature = "openai"))]
fn openai_compatible(
    cfg: &FallbackConfig,
    _store: Option<Arc<dyn Store>>,
    _config: PlannerConfig,
) -> Fallback {
    none_with(format!(
        "fallback {} is configured but this build has no OpenAI-compatible transport: \
         rebuild with --features openai",
        cfg.openai_compatible.label.trim()
    ))
}

/// What `reflex-plan` needs to list where data may go under `config`.
/// The planner is listed only when step planning can run (provider on,
/// `plan_steps` on); the routine pick and spoken forms go to Claude only.
pub fn data_flow(config: &crate::config::Config) -> reflex_plan::DataFlowConfig {
    use reflex_plan::ProviderSetting;
    let f = &config.fallback;
    let claude = || {
        ProviderSetting::Anthropic(reflex_plan::anthropic::AnthropicConfig::for_planner(
            &model_of(f),
            &planner_config(f, false),
        ))
    };
    let planner = match f.provider {
        FallbackProvider::None => None,
        FallbackProvider::Anthropic => Some(claude()),
        FallbackProvider::OpenaiCompatible => Some(ProviderSetting::OpenAiCompatible(
            openai_config(&f.openai_compatible),
        )),
    };
    let planner_config = planner_config(f, false);
    let instructions = !config.instructions.trim().is_empty()
        || config.app_notes.values().any(|n| !n.trim().is_empty());
    reflex_plan::DataFlowConfig {
        planner: planner.filter(|_| f.plan_steps),
        planner_config,
        backend: reflex_types::PlanBackend::Text,
        vocabulary: true,
        instructions,
        recent_requests: config.plan_memory,
        routine_pick: (f.provider == FallbackProvider::Anthropic).then(claude),
        spoken_forms: (f.provider == FallbackProvider::Anthropic).then(claude),
    }
}

/// [`data_flow`]'s destinations, as the `destinations` message lists them.
pub fn destinations(config: &crate::config::Config) -> Vec<crate::protocol::DestinationInfo> {
    reflex_plan::destinations(&data_flow(config))
        .into_iter()
        .map(|d| crate::protocol::DestinationInfo {
            name: format!("{} ({})", d.provider, d.purpose),
            host: d.host,
            local: d.local,
            sends: d.data.iter().map(|k| k.label().to_owned()).collect(),
        })
        .collect()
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
fn anthropic(
    cfg: &FallbackConfig,
    store: Option<Arc<dyn Store>>,
    config: PlannerConfig,
) -> Fallback {
    use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
    let model = model_of(cfg);
    let provider = match AnthropicProvider::new(
        AnthropicConfig::for_planner(&model, &config),
        default_key_source(),
    ) {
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
                parallel_spend: None,
                warm: None,
            }
        }
    };
    let provider = Arc::new(provider);
    let warm: Warm = {
        let provider = provider.clone();
        Arc::new(move |cancel| provider.warm(cancel).map_err(|e| e.to_string()))
    };
    let (turn_max_tokens, request_cap) = (config.max_tokens, config.max_request_cost_usd);
    let planner = step_loop_planner_with(provider.clone(), store, config);
    let guard = provider.guard().clone();
    let parallel_spend: ParallelSpend = {
        let (cfg, guard) = (provider.config().clone(), guard.clone());
        Arc::new(move |request, options| {
            pick_and_turn_cost(&cfg, request, options, turn_max_tokens).is_some_and(|sum| {
                request_cap.is_none_or(|cap| sum <= cap) && guard.check(sum).is_ok()
            })
        })
    };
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
        parallel_spend: Some(parallel_spend),
        warm: Some(warm),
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
fn anthropic(
    cfg: &FallbackConfig,
    _store: Option<Arc<dyn Store>>,
    _config: PlannerConfig,
) -> Fallback {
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
        parallel_spend: None,
        warm: None,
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

    fn openai_config_with(base_url: &str) -> crate::config::Config {
        let mut c = crate::config::Config::default();
        c.fallback.provider = FallbackProvider::OpenaiCompatible;
        c.fallback.plan_steps = true;
        c.fallback.plan_apps = vec!["com.example.notes".into()];
        c.fallback.openai_compatible.base_url = base_url.into();
        c.fallback.openai_compatible.model = "qwen3:8b".into();
        c
    }

    #[test]
    fn a_loopback_server_is_listed_as_local_and_a_cloud_one_is_not() {
        let local = destinations(&openai_config_with("http://localhost:1234/v1"));
        assert_eq!(local.len(), 1, "{local:?}");
        assert_eq!(local[0].name, "lm-studio (planning)");
        assert_eq!(local[0].host, "localhost:1234");
        assert!(local[0].local);
        assert!(local[0].sends.contains(&"accessibility tree".to_owned()));
        // plan_memory is off by default: no recent requests are listed.
        assert!(!local[0].sends.contains(&"recent requests".to_owned()));
        let mut with_memory = openai_config_with("http://localhost:1234/v1");
        with_memory.plan_memory = true;
        assert!(destinations(&with_memory)[0]
            .sends
            .contains(&"recent requests".to_owned()));
        let cloud = destinations(&openai_config_with("https://api.example.com/v1"));
        assert!(!cloud[0].local);
        // Plan steps off: an OpenAI-compatible server gets nothing (the
        // routine pick is Claude's).
        let mut off = openai_config_with("http://localhost:1234/v1");
        off.fallback.plan_steps = false;
        assert!(destinations(&off).is_empty());
        // No fallback: nowhere.
        assert!(destinations(&crate::config::Config::default()).is_empty());
    }

    #[test]
    fn an_openai_compatible_fallback_is_built_without_a_call() {
        // No network: building checks the settings and, for a loopback
        // server, needs no key.
        let c = openai_config_with("http://localhost:1234/v1");
        let fb = build(&c.fallback);
        assert!(fb.picker.is_none() && fb.forms.is_none(), "{fb:?}");
        if OPENAI_BUILT_IN {
            assert!(fb.planner.is_some(), "{fb:?}");
            assert!(fb.note.contains("on this Mac"), "{}", fb.note);
        } else {
            assert!(fb.planner.is_none());
            assert!(fb.note.contains("--features openai"), "{}", fb.note);
        }
        // A plain-http server off this Mac is refused before any call.
        let bad = openai_config_with("http://api.example.com/v1");
        let fb = build(&bad.fallback);
        assert!(fb.planner.is_none(), "{fb:?}");
    }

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

#[cfg(test)]
mod step_app_tests {
    use super::step_app;
    use reflex_types::{AppId, StepAction};

    fn allowed(a: &AppId) -> bool {
        matches!(a.as_str(), "com.example.notes" | "com.example.browser")
    }

    fn resolve(name: &str) -> AppId {
        AppId::from(match name {
            "Browser" => "com.example.browser",
            other => other,
        })
    }

    #[test]
    fn a_plan_follows_the_app_it_moves_to_among_allowed_apps() {
        let notes = AppId::from("com.example.notes");
        let browser = AppId::from("com.example.browser");
        let other = AppId::from("com.example.other");
        let at = |action: StepAction, front: Option<&AppId>, current: Option<&AppId>| {
            step_app(&action, front.cloned(), current, &allowed, &resolve)
        };
        // A launch acts on the launched app, by name or bundle id.
        assert_eq!(
            at(
                StepAction::Launch("Browser".into()),
                Some(&notes),
                Some(&notes)
            ),
            Ok(Some(browser.clone()))
        );
        // Then the app in front, once it is there.
        let key = StepAction::Press("cmd+l".into());
        assert_eq!(
            at(key.clone(), Some(&browser), Some(&browser)),
            Ok(Some(browser.clone()))
        );
        // An app off the list in front: the plan stays where it was.
        assert_eq!(
            at(key.clone(), Some(&other), Some(&notes)),
            Ok(Some(notes.clone()))
        );
        // A launch of an app off the list is refused.
        assert_eq!(
            at(
                StepAction::Launch("com.example.other".into()),
                Some(&notes),
                Some(&notes)
            ),
            Err(other)
        );
    }

    #[test]
    fn the_first_app_named_wins_and_the_longest_name_at_a_place() {
        let app = |name: &str, b: &str| reflex_store::InstalledApp {
            name: name.into(),
            bundle_id: b.into(),
            path: "/Applications/x.app".into(),
        };
        let apps = [
            app("Notes", "com.apple.Notes"),
            app("Finder", "com.apple.finder"),
            app("Code", "com.example.code"),
            app("Visual Studio Code", "com.microsoft.VSCode"),
        ];
        let first = |t: &str| crate::fallback::request_app(t, &apps, &|_| true);
        assert_eq!(
            first("open notes, then show it in Finder").as_deref(),
            Some("com.apple.Notes")
        );
        assert_eq!(
            first("in visual studio code open notes").as_deref(),
            Some("com.microsoft.VSCode")
        );
        assert_eq!(
            first("take notes-ish things").as_deref(),
            Some("com.apple.Notes")
        );
        assert_eq!(first("open the downloads folder"), None);
    }

    #[test]
    fn an_app_after_in_wins_and_one_inside_a_folder_name_does_not() {
        let app = |name: &str, b: &str| reflex_store::InstalledApp {
            name: name.into(),
            bundle_id: b.into(),
            path: "/Applications/x.app".into(),
        };
        let apps = [
            app("Notes", "com.apple.Notes"),
            app("Finder", "com.apple.finder"),
            app("Reflex", "dev.reflex.app"),
            app("Safari", "com.apple.Safari"),
        ];
        let all = |t: &str| crate::fallback::request_app(t, &apps, &|_| true);
        // An app the request opens first stays first.
        assert_eq!(
            all("open notes, then show it in finder").as_deref(),
            Some("com.apple.Notes")
        );
        // An app after "in" wins over one named before without a marker.
        assert_eq!(
            all("search for safari tips in notes").as_deref(),
            Some("com.apple.Notes")
        );
        // "in finder" at the end wins over an app named earlier as part of
        // a folder name.
        assert_eq!(
            all("open the Reflex Bench folder on my desktop in finder").as_deref(),
            Some("com.apple.finder")
        );
        assert_eq!(
            all("copy the notes folder to the desktop in finder").as_deref(),
            Some("com.apple.finder")
        );
        assert_eq!(
            all("ouvre le dossier Reflex Bench dans Finder").as_deref(),
            Some("com.apple.finder")
        );
        // Without a marker, a name inside a folder name is left out.
        assert_eq!(
            all("open the Reflex Bench folder with finder").as_deref(),
            Some("com.apple.finder")
        );
        assert_eq!(all("open the Notes folder"), None);
        // An app off the list is never the answer, even after "in".
        let no_reflex = |t: &str| {
            crate::fallback::request_app(t, &apps, &|b| {
                b != "dev.reflex.app" && b != "com.apple.finder"
            })
        };
        assert_eq!(
            no_reflex("open reflex then type it in safari").as_deref(),
            Some("com.apple.Safari")
        );
        assert_eq!(no_reflex("open the reflex settings in finder"), None);
    }
}
