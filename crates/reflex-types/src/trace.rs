use crate::{AppId, Entity, LlmUsage, PlanStep, SixClocks};
use serde::{Deserialize, Serialize};

/// One executed step of a trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceStep {
    /// The step as tier 3 planned it, with its slot values.
    pub step: PlanStep,
    /// True when the step's deterministic check passed.
    pub check_passed: bool,
    /// The six clocks of the step.
    #[serde(default)]
    pub clocks: SixClocks,
}

/// The record of one request solved at tier 3, the learner's input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    /// The request as the user gave it.
    pub request: String,
    /// The app it ran in.
    #[serde(default)]
    pub app: Option<AppId>,
    /// The steps, in order.
    pub steps: Vec<TraceStep>,
    /// Every name resolved to app identifiers during the run.
    #[serde(default)]
    pub entities: Vec<Entity>,
    /// What tier 3 cost.
    #[serde(default)]
    pub usage: LlmUsage,
}

impl Trace {
    /// True when there is at least one step and every step passed its check.
    /// Only such a trace may be compiled into a routine.
    pub fn verified(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.check_passed)
    }
}
