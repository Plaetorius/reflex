use crate::StepAction;
use serde::{Deserialize, Serialize};

/// What the safety gate decided for one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Run it.
    Allow,
    /// Show a confirmation with a countdown first.
    Confirm,
}

/// Everything the gate may look at for one action.
///
/// The action is already rendered: placeholders are filled. All text in here
/// is untrusted and is normalized by the gate before matching.
#[derive(Debug, Clone, PartialEq)]
pub struct GateInput {
    /// The action about to run.
    pub action: StepAction,
    /// Label of the element the action lands on, when it is known: the title
    /// of the button to press, or of the default button when the action is a
    /// `return` key press.
    pub target_label: Option<String>,
    /// True when the element that receives the input is a secure field.
    pub target_secure: bool,
    /// Risk label from the routine, plan or app map. Can only raise risk.
    pub declared_risk: Option<String>,
    /// Risk score from a model, from 0 to 1. Advisory: it can raise risk and
    /// never lower it.
    pub advisory_score: Option<f32>,
}

impl GateInput {
    /// Input for an action with nothing else known about it.
    pub fn new(action: StepAction) -> Self {
        GateInput {
            action,
            target_label: None,
            target_secure: false,
            declared_risk: None,
            advisory_score: None,
        }
    }
}

/// The gate's answer for one action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDecision {
    /// Allow or confirm.
    pub verdict: Verdict,
    /// Why, one entry per rule that fired. Empty when allowed with no match.
    pub reasons: Vec<String>,
    /// Length of the confirmation countdown in milliseconds. Zero when allowed.
    pub countdown_ms: u64,
}

impl GateDecision {
    /// An allow decision with no reasons.
    pub fn allow() -> Self {
        GateDecision {
            verdict: Verdict::Allow,
            reasons: Vec::new(),
            countdown_ms: 0,
        }
    }
}

/// The deterministic safety gate. No model is behind this trait.
pub trait SafetyGate: Send + Sync {
    /// Decides whether one action needs a confirmation.
    fn assess(&self, input: &GateInput) -> GateDecision;
}

/// Asks the user to confirm a risky action.
pub trait Confirmer: Send + Sync {
    /// Shows the confirmation and blocks until the user answers or the
    /// countdown ends. Returns true only on an explicit yes: a countdown that
    /// runs out is a no.
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool;
}
