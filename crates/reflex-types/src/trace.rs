use crate::{AppId, AxTree, CheckRecord, Clocks, Entity, LlmUsage, PlanBackend, PlanStep};
use serde::{Deserialize, Serialize};

/// One executed step of a trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceStep {
    /// The step as tier 3 produced it, with its slot values.
    pub step: PlanStep,
    /// The app's accessibility state just before the step ran.
    #[serde(default)]
    pub before: Option<AxTree>,
    /// The app's accessibility state after the check finished.
    #[serde(default)]
    pub after: Option<AxTree>,
    /// How the step was checked and what came of it.
    #[serde(default)]
    pub check: Option<CheckRecord>,
    /// True when the step's deterministic check passed.
    pub check_passed: bool,
    /// True when the step needed its one retry.
    #[serde(default)]
    pub retried: bool,
    /// The clocks of the step.
    #[serde(default)]
    pub clocks: Clocks,
    /// What the safety gate decided when the step ran. `None` when the
    /// recorder did not see the decision; the learner then asks the gate
    /// again and never treats a missing decision as "allowed".
    #[serde(default)]
    pub gate: Option<crate::GateDecision>,
}

/// The record of one request solved at tier 3, the learner's input. Both
/// backends produce the same trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    /// The request as the user gave it. For a spoken request, the final
    /// transcript.
    pub request: String,
    /// The app it ran in.
    #[serde(default)]
    pub app: Option<AppId>,
    /// The backend that solved it.
    pub backend: PlanBackend,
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
    /// True when there is at least one step and every step passed a
    /// deterministic check. Only such a trace may be compiled into a routine.
    pub fn verified(&self) -> bool {
        !self.steps.is_empty()
            && self.steps.iter().all(|s| {
                s.check_passed
                    && s.check
                        .as_ref()
                        .is_some_and(|c| c.kind == crate::CheckKind::Predicate)
            })
    }
}
