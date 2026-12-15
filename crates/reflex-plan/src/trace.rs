//! Assembles a [`Trace`] from a tier 3 run, for the learner.
//!
//! The planner side feeds the request, the app, the backend and each step
//! with its timing. The executor side fills each step's state before and
//! after, its check record, retry flag and clocks. No I/O.

use reflex_types::{
    AppId, AxTree, CheckRecord, Clocks, Entity, LlmUsage, PlanBackend, PlanStep, PlanTiming, Trace,
    TraceStep,
};
use thiserror::Error;

/// What the executor reports for one step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Execution {
    /// The app's tree just before the step ran.
    pub before: Option<AxTree>,
    /// The app's tree after the check finished.
    pub after: Option<AxTree>,
    /// How the step was checked and what came of it.
    pub check: Option<CheckRecord>,
    /// True when the step needed its one retry.
    pub retried: bool,
    /// The step's clocks. Observation, transport and inference left unset
    /// are filled from the step's [`PlanTiming`].
    pub clocks: Clocks,
}

/// A trace could not be assembled as asked.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TraceError {
    /// No step has this index.
    #[error("no step {0}")]
    NoStep(usize),
}

struct Pending {
    step: PlanStep,
    timing: PlanTiming,
    execution: Option<Execution>,
}

/// Builds a [`Trace`].
pub struct TraceBuilder {
    request: String,
    app: Option<AppId>,
    backend: PlanBackend,
    steps: Vec<Pending>,
    entities: Vec<Entity>,
}

impl TraceBuilder {
    /// Starts a trace of this request. For a spoken request, the final
    /// transcript.
    pub fn new(request: &str, app: Option<AppId>, backend: PlanBackend) -> Self {
        TraceBuilder {
            request: request.to_owned(),
            app,
            backend,
            steps: Vec::new(),
            entities: Vec::new(),
        }
    }

    /// Adds a step as the planner produced it. Returns its index.
    pub fn push_step(&mut self, step: PlanStep, timing: PlanTiming) -> usize {
        self.steps.push(Pending {
            step,
            timing,
            execution: None,
        });
        self.steps.len() - 1
    }

    /// Records what the executor reports for step `index`. Secure values
    /// are scrubbed from both trees. A second call replaces the first.
    pub fn record(&mut self, index: usize, mut execution: Execution) -> Result<(), TraceError> {
        let pending = self.steps.get_mut(index).ok_or(TraceError::NoStep(index))?;
        for tree in [&mut execution.before, &mut execution.after]
            .into_iter()
            .flatten()
        {
            tree.root.scrub_secure();
        }
        pending.execution = Some(execution);
        Ok(())
    }

    /// Adds a name resolved to app identifiers during the run.
    pub fn add_entity(&mut self, entity: Entity) {
        self.entities.push(entity);
    }

    /// Number of steps so far.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// True when no step was added.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// The trace, with the usage of the run. A step with no execution
    /// recorded has no check and did not pass, so the trace is not verified.
    pub fn finish(self, usage: LlmUsage) -> Trace {
        let steps = self
            .steps
            .into_iter()
            .map(|p| {
                let e = p.execution.unwrap_or_default();
                let mut clocks = e.clocks;
                clocks.observation_us = clocks.observation_us.or(p.timing.observation_us);
                clocks.transport_us = clocks.transport_us.or(p.timing.transport_us);
                clocks.inference_us = clocks.inference_us.or(p.timing.inference_us);
                let check_passed = e.check.as_ref().is_some_and(|c| c.passed);
                TraceStep {
                    step: p.step,
                    before: e.before,
                    after: e.after,
                    check: e.check,
                    check_passed,
                    retried: e.retried,
                    clocks,
                }
            })
            .collect();
        Trace {
            request: self.request,
            app: self.app,
            backend: self.backend,
            steps,
            entities: self.entities,
            usage,
        }
    }
}
