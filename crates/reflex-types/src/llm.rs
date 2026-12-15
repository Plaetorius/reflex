use crate::{AppId, AppMap, AxTree, CancelToken, CheckKind, ChooseVia, Step, StepAction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// Which tier 3 backend an app needs. Chosen per app, not by failure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanBackend {
    /// The accessibility tree as text. For apps with a usable tree.
    #[default]
    Text,
    /// A screenshot. For apps without one.
    Vision,
}

/// One request to a cloud LLM, provider-neutral.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    /// System instructions.
    pub system: String,
    /// The user turn.
    pub user: String,
    /// A PNG screenshot, for the vision backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png: Option<Vec<u8>>,
    /// Upper bound on output tokens.
    pub max_tokens: u32,
    /// JSON Schema the output must follow, when the provider can constrain it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<serde_json::Value>,
}

/// What one or more LLM calls cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmUsage {
    /// Number of calls.
    pub calls: u32,
    /// Input tokens.
    pub tokens_in: u64,
    /// Output tokens.
    pub tokens_out: u64,
    /// Cost in US dollars, when the provider's prices are known.
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl LlmUsage {
    /// Adds another usage to this one.
    pub fn add(&mut self, other: &LlmUsage) {
        self.calls += other.calls;
        self.tokens_in += other.tokens_in;
        self.tokens_out += other.tokens_out;
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
    }
}

/// A cloud LLM call failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LlmError {
    /// No API key was found in the Keychain or the environment.
    #[error("no API key for provider {0}")]
    NoKey(String),
    /// The provider cannot take this request, for example an image.
    #[error("provider cannot do this: {0}")]
    Unsupported(String),
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The network or the provider failed. The message never holds a key.
    #[error("provider error: {0}")]
    Provider(String),
}

/// A cloud LLM behind a provider-neutral interface.
///
/// Keys come from the macOS Keychain or the environment and are never written
/// to disk or to a log.
pub trait LlmProvider: Send + Sync {
    /// Provider and model, for logs, for example `anthropic/claude-opus-5-5`.
    fn name(&self) -> &str;

    /// True when the provider accepts an image.
    fn supports_vision(&self) -> bool;

    /// Runs one request and streams the output text. `on_delta` is called
    /// with each piece of text as it arrives.
    fn complete(
        &self,
        request: &LlmRequest,
        cancel: &CancelToken,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<LlmUsage, LlmError>;
}

/// One step of a typed plan from tier 3.
///
/// As JSON: `{"action": {"press": "cmd+k"}, "slots": {}, "expect":
/// "focused(role=TextField)", "risk": null}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// What to do. Text may reference the step's slots as `{slot}`.
    pub action: StepAction,
    /// Values the planner took from the request, by slot name. The learner
    /// turns these into the slots of a routine.
    #[serde(default)]
    pub slots: BTreeMap<String, String>,
    /// Expected postcondition as predicate text.
    #[serde(default)]
    pub expect: Option<String>,
    /// Risk label. Advisory: it can raise risk and never lower it.
    #[serde(default)]
    pub risk: Option<String>,
    /// For a `choose` action, how the item is picked.
    #[serde(default)]
    pub via: Option<ChooseVia>,
    /// Set to `model` only when no predicate can express the postcondition.
    #[serde(default)]
    pub check: Option<CheckKind>,
}

impl PlanStep {
    /// The executable step, leaving the slot values aside.
    pub fn to_step(&self) -> Step {
        Step {
            action: self.action.clone(),
            via: self.via,
            expect: self.expect.clone(),
            check: self.check,
            risk: self.risk.clone(),
            timeout_ms: None,
        }
    }
}

/// What tier 3 is asked to plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRequest {
    /// The user's request, or the part tiers 1 and 2 could not resolve.
    pub request: String,
    /// The target app, when known.
    #[serde(default)]
    pub app: Option<AppId>,
    /// Which backend to use for this app.
    #[serde(default)]
    pub backend: PlanBackend,
    /// The app's tree, for the text backend. Untrusted.
    #[serde(default)]
    pub tree: Option<AxTree>,
    /// A PNG screenshot, for the vision backend. Untrusted.
    #[serde(default)]
    pub screenshot_png: Option<Vec<u8>>,
    /// The app's map, when there is one. Untrusted.
    #[serde(default)]
    pub app_map: Option<AppMap>,
}

/// Tier 3 failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlanError {
    /// The provider failed.
    #[error(transparent)]
    Llm(#[from] LlmError),
    /// The model's output was not a valid typed plan.
    #[error("plan output is not valid: {0}")]
    Malformed(String),
    /// The request needs something the backend was not given.
    #[error("missing input: {0}")]
    MissingInput(String),
}

/// Tier 3: turns a request into a typed plan with a cloud LLM.
pub trait Planner: Send + Sync {
    /// Plans the request and streams the steps. `on_step` is called with each
    /// step as soon as it is complete, so the executor can gate and run it
    /// while the rest is still arriving.
    fn plan(
        &self,
        request: &PlanRequest,
        cancel: &CancelToken,
        on_step: &mut dyn FnMut(PlanStep),
    ) -> Result<LlmUsage, PlanError>;
}
