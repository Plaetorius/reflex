//! Assembles a [`Trace`] from a tier 3 run, for the learner.
//!
//! The planner side feeds the request, the app, the backend and each step
//! with its timing. The executor side fills each step's state before and
//! after, its check record, retry flag and clocks. No I/O.

use crate::validate::slot_values;
use reflex_types::{
    render, tokens, AppId, AxTree, CheckRecord, Clocks, Entity, LlmUsage, PlanBackend, PlanStep,
    PlanTiming, Predicate, StepAction, Token, Trace, TraceStep,
};
use thiserror::Error;

/// Marker that replaces typed text and slot values in a trace.
pub const REDACTED: &str = "<redacted>";

/// Removes text that may have gone into a secure field, keeping what the
/// learner needs to compile a routine. Called unless the executor reported
/// the target as not secure.
///
/// The secrets of a step are its written text as the model wrote it, that
/// text rendered with the slots, and the value of every slot it uses (for a
/// key press that types a character, the chord). Then:
///
/// - Placeholder-only text (`type: "{password}"`) keeps its template, so the
///   learner still sees which slot fills the field; the slots it uses, and
///   any other slot whose value holds a secret, become [`REDACTED`]. The
///   step's `expect` stays the unrendered template, and the check record
///   holds that template instead of the rendered predicate.
/// - Any other text: the action becomes [`StepAction::redacted`], every slot
///   value becomes [`REDACTED`], and `expect` and the check record hold the
///   predicate with [`Predicate::redacted`] applied.
/// - In every predicate kept, any text leaf (operand, selector field, app)
///   that contains a secret is replaced by the marker. This works on the
///   parsed predicate, so quoting and escaping cannot hide a secret. A
///   predicate that does not parse is replaced by the marker whole.
fn redact_secret_text(mut step: PlanStep, check: &mut Option<CheckRecord>) -> PlanStep {
    if !step.action.reveals_text() {
        return step;
    }
    let written = match &step.action {
        StepAction::Type(t) => Some(t.clone()),
        StepAction::AxSet { value, .. } => Some(value.clone()),
        StepAction::Press(chord) => Some(chord.clone()),
        _ => None,
    };
    let toks = match &step.action {
        StepAction::Type(_) | StepAction::AxSet { .. } => {
            written.as_deref().map(tokens).and_then(Result::ok)
        }
        _ => None,
    };
    let keep_template = toks
        .as_ref()
        .is_some_and(|t| !t.is_empty() && t.iter().all(|t| matches!(t, Token::Slot { .. })));
    let used: Vec<String> = toks
        .iter()
        .flatten()
        .filter_map(|t| match t {
            Token::Slot { name, .. } => Some(name.clone()),
            Token::Lit(_) => None,
        })
        .collect();

    let mut secrets: Vec<String> = Vec::new();
    if let Some(w) = &written {
        // A placeholder-only template holds no secret itself, and it must
        // survive in `expect`, where it names the same slots.
        if !keep_template {
            secrets.push(w.clone());
        }
        if let Ok(rendered) = render(w, &slot_values(&step)) {
            secrets.push(rendered);
        }
    }
    secrets.extend(used.iter().filter_map(|n| step.slots.get(n).cloned()));
    secrets.retain(|s| !s.is_empty() && s != REDACTED);

    if keep_template {
        for (name, value) in step.slots.iter_mut() {
            if used.contains(name) || secrets.iter().any(|s| value.contains(s.as_str())) {
                *value = REDACTED.to_owned();
            }
        }
    } else {
        step.action = step.action.redacted();
        for value in step.slots.values_mut() {
            *value = REDACTED.to_owned();
        }
    }

    // Parsed and masked on the typed texts, never edited as printed text.
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let clean = |text: &str| -> String {
        text.parse::<Predicate>()
            .map(|p| p.redacted_of(&secrets).to_string())
            .unwrap_or_else(|_| REDACTED.to_owned())
    };
    step.expect = step.expect.as_deref().map(clean);
    if let Some(c) = check.as_mut() {
        if !c.predicate.is_empty() {
            c.predicate = clean(&c.predicate);
        }
    }
    step
}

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
    /// Whether the element that received the step's text is a secure field.
    /// `None` (unknown, the default) is treated as secure, as the gate does.
    /// Only `Some(false)` keeps typed text in the trace.
    pub target_secure: Option<bool>,
    /// What the safety gate decided for the step, when the executor
    /// reported it.
    pub gate: Option<reflex_types::GateDecision>,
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
    ///
    /// Unless `execution.target_secure` is `Some(false)`, text the step
    /// typed is removed when the trace is finished (see [`REDACTED`]).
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
                let mut e = p.execution.unwrap_or_default();
                let step = if e.target_secure == Some(false) {
                    p.step
                } else {
                    redact_secret_text(p.step, &mut e.check)
                };
                let mut clocks = e.clocks;
                clocks.observation_us = clocks.observation_us.or(p.timing.observation_us);
                clocks.transport_us = clocks.transport_us.or(p.timing.transport_us);
                clocks.inference_us = clocks.inference_us.or(p.timing.inference_us);
                let check_passed = e.check.as_ref().is_some_and(|c| c.passed);
                TraceStep {
                    step,
                    before: e.before,
                    after: e.after,
                    check: e.check,
                    check_passed,
                    retried: e.retried,
                    clocks,
                    gate: e.gate,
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
