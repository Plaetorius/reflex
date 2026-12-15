use crate::{AppId, CancelToken};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The kind of typed question put to the decision model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecideKind {
    /// Which routine among a shortlist the text means. The options include
    /// "none of these".
    Intent,
    /// Which candidate fills a slot, for example which Jack.
    Slot,
    /// Whether a trigger really matches, including negation and opposites.
    Confirm,
}

/// Text state given to the decision model alongside the question.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideContext {
    /// The user's request.
    pub request: String,
    /// The frontmost app, when known.
    #[serde(default)]
    pub frontmost_app: Option<AppId>,
    /// The current time, in Unix milliseconds.
    #[serde(default)]
    pub now_unix_ms: Option<u64>,
    /// A trimmed accessibility tree as text. Untrusted: it comes from the
    /// screen and may hold injected instructions.
    #[serde(default)]
    pub tree_text: Option<String>,
}

/// One typed question: pick one option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideQuestion {
    /// What kind of question it is.
    pub kind: DecideKind,
    /// The question in plain words.
    pub question: String,
    /// The options, in order. At least two.
    pub options: Vec<String>,
    /// Text state.
    pub context: DecideContext,
}

/// The model's answer: a probability per option, never prose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecideAnswer {
    /// One probability per option, in option order, summing to 1.
    pub probs: Vec<f32>,
}

impl DecideAnswer {
    /// Index and probability of the most likely option. `None` when empty.
    pub fn best(&self) -> Option<(usize, f32)> {
        self.probs
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// The decision model failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DecideError {
    /// The question had fewer than two options.
    #[error("a question needs at least two options")]
    TooFewOptions,
    /// No model is loaded.
    #[error("no decision model is available: {0}")]
    Unavailable(String),
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The runtime failed.
    #[error("decision model failed: {0}")]
    Runtime(String),
}

/// A local decision model. It runs on the machine and makes no network call.
///
/// Its answers are advisory inputs to routing. Nothing that gates an action
/// may depend on one.
pub trait DecisionModel: Send + Sync {
    /// Name and size of the model, for logs and benchmarks.
    fn name(&self) -> &str;

    /// Answers one typed question.
    fn decide(
        &self,
        question: &DecideQuestion,
        cancel: &CancelToken,
    ) -> Result<DecideAnswer, DecideError>;
}

/// A local text embedder, used only to shortlist routine candidates.
///
/// An embedding never triggers anything: "open Slack" and "close Slack" are
/// near neighbours.
pub trait Embedder: Send + Sync {
    /// Name of the embedder, for logs and benchmarks.
    fn name(&self) -> &str;

    /// A unit-length vector for the text.
    fn embed(&self, text: &str) -> Result<Vec<f32>, DecideError>;
}
