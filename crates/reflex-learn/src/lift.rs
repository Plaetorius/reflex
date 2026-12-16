//! Lifting: one offline model call turns a verified trace into a routine.
//!
//! The model is sent the request and the steps as tier 3 ran them (action,
//! slot values, check, risk label), the risk label the learner requires for
//! each step, and the names of resolved entities with the names of their
//! identifier fields. It is never sent an accessibility tree: the state
//! before and after each step stays on the machine. Typed text is already
//! redacted in the trace.
//!
//! The answer is checked by [`crate::check_lifted`] and rejected whole on
//! any failure.

use crate::check::{check_lifted, Checked, LiftOutput};
use crate::recorder::TraceSecrets;
use crate::risk::step_risks;
use reflex_types::{
    now_unix_ms, CancelToken, LlmError, LlmProvider, LlmUsage, SafetyGate, SessionConfig,
    SessionInput, SessionOutput, Trace,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Limits of the lifting call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiftConfig {
    /// Upper bound on output tokens.
    pub max_tokens: u32,
    /// How long to wait for the whole answer.
    pub timeout: Duration,
    /// Longest answer accepted, in bytes. A longer one is rejected.
    pub max_output_bytes: usize,
}

impl Default for LiftConfig {
    fn default() -> Self {
        LiftConfig {
            max_tokens: 2000,
            timeout: Duration::from_secs(60),
            max_output_bytes: 64 * 1024,
        }
    }
}

/// Lifting failed. Nothing was stored.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum LiftError {
    /// Only a trace where every step passed a deterministic check is lifted.
    #[error("the trace is not verified")]
    NotVerified,
    /// The model call failed.
    #[error(transparent)]
    Llm(#[from] LlmError),
    /// The answer was not the expected JSON.
    #[error("the answer is malformed: {0}")]
    Malformed(String),
    /// The answer broke a rule (see [`crate::check`]).
    #[error("the routine was rejected: {}", .0.join("; "))]
    Rejected(Vec<String>),
}

/// A routine lifted from a trace, checked, in shadow.
#[derive(Debug, Clone, PartialEq)]
pub struct Lifted {
    /// The checked routine and the fingerprint of the trace's slot values.
    pub checked: Checked,
    /// What the call cost.
    pub usage: LlmUsage,
}

/// The system instructions of the lifting call.
pub fn system_prompt() -> String {
    "You turn one verified run of a desktop assistant into a reusable routine.\n\
     You are given the user's request and the steps that ran, in order, each with \
     the check that passed after it. Answer with one JSON object and nothing else:\n\
     {\"routine\": {...}, \"bindings\": {\"<slot>\": \"<words of the request>\"}}\n\
     Rules for the routine (Reflex routine schema, as JSON):\n\
     - \"id\": \"learned\"; \"reversible\": false unless every step is harmless.\n\
     - \"triggers\": 1 to 8 templates. One of them, with each {slot} replaced by its \
       binding, must be the request word for word. Put a {slot} wherever the request \
       names a person, place, file, app, or any text the user dictated.\n\
     - \"slots\": one declaration per slot, e.g. {\"person\": {\"type\": \"Contact\", \
       \"resolve\": \"entity_cache\"}}. Types: String, Contact, Channel, App, File, \
       Folder, Url, Number, Setting.\n\
     - \"bindings\": for every slot, the exact words of the request that fill it.\n\
     - \"routes\": exactly one {\"via\": \"ui\", \"steps\": [...]} with exactly the \
       given steps, in order, none added or removed. Each step is the given action \
       with slot values replaced by {slot} placeholders (an entity's identifier as \
       {slot.field}), its \"expect\" set to the given check generalized the same \
       way, and its \"risk\" set to the given required risk when there is one.\n\
     - Typed text is always exactly one {slot} placeholder.\n\
     - \"goal\": the \"expect\" of the step whose check shows the request is done.\n\
     - Optional: \"verb\", \"negatives\", \"opposites\" (templates, same slots).\n\
     Never copy a name, a value or typed text into the routine except through a \
     placeholder."
        .to_owned()
}

/// The user text of the lifting call: the request and the steps, as JSON.
pub fn lift_input(trace: &Trace, risks: &[Option<String>]) -> String {
    let steps: Vec<serde_json::Value> = trace
        .steps
        .iter()
        .zip(risks)
        .map(|(s, risk)| {
            json!({
                "action": s.step.action,
                "slots": s.step.slots,
                "expect": s.step.expect,
                "via": s.step.via,
                "required_risk": risk,
            })
        })
        .collect();
    let entities: Vec<serde_json::Value> = trace
        .entities
        .iter()
        .map(|e| {
            json!({
                "name": e.name,
                "kind": e.kind,
                "fields": e.ids.keys().collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "request": trace.request,
        "app": trace.app,
        "steps": steps,
        "entities": entities,
    })
    .to_string()
}

/// Parses the model's answer. A JSON code fence around it is tolerated. A
/// missing routine `id` is filled in: the learner sets its own anyway.
pub fn parse_output(text: &str) -> Result<LiftOutput, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```"))
        .and_then(|t| t.trim_end().strip_suffix("```"))
        .unwrap_or(t)
        .trim();
    let mut v: serde_json::Value = serde_json::from_str(t).map_err(|e| e.to_string())?;
    if let Some(r) = v.get_mut("routine").and_then(|r| r.as_object_mut()) {
        r.entry("id").or_insert_with(|| json!("learned"));
    }
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// Lifts verified traces into routines with one model call each.
pub struct Lifter {
    provider: Arc<dyn LlmProvider>,
    gate: Arc<dyn SafetyGate>,
    config: LiftConfig,
}

impl std::fmt::Debug for Lifter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lifter")
            .field("provider", &self.provider.name())
            .field("config", &self.config)
            .finish()
    }
}

impl Lifter {
    /// A lifter on this provider, deciding step risk with this gate.
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        gate: Arc<dyn SafetyGate>,
        config: LiftConfig,
    ) -> Self {
        Lifter {
            provider,
            gate,
            config,
        }
    }

    /// Lifts `trace`, proving the answer against the run's real values
    /// `secrets` (never sent). Makes no call when the trace is not
    /// verified, or when `secrets` does not belong to it.
    pub fn lift(
        &self,
        trace: &Trace,
        secrets: &TraceSecrets,
        cancel: &CancelToken,
    ) -> Result<Lifted, LiftError> {
        if !trace.verified() {
            return Err(LiftError::NotVerified);
        }
        if secrets.len() != trace.steps.len() {
            return Err(LiftError::Rejected(vec![
                "the run's values cannot be verified".into(),
            ]));
        }
        // Text typed by key presses cannot become a placeholder: refuse
        // before anything is sent.
        if let Some(i) = (0..trace.steps.len()).find(|&i| {
            secrets.step(i).is_none_or(|real| {
                crate::check::types_by_key(&real.action, &trace.steps[i].step.action)
            })
        }) {
            return Err(LiftError::Rejected(vec![format!(
                "step {i} types text by key press, which cannot be generalised"
            )]));
        }
        let risks = step_risks(trace, self.gate.as_ref());
        let (answer, usage) = self.ask(&lift_input(trace, &risks), cancel)?;
        let output = parse_output(&answer).map_err(LiftError::Malformed)?;
        let checked = check_lifted(trace, secrets, &risks, output).map_err(LiftError::Rejected)?;
        Ok(Lifted { checked, usage })
    }

    /// One turn on a fresh session: send, commit, read to the end.
    fn ask(&self, input: &str, cancel: &CancelToken) -> Result<(String, LlmUsage), LiftError> {
        let config = SessionConfig {
            system: system_prompt(),
            max_tokens: self.config.max_tokens,
            json_schema: None,
        };
        let mut session = self.provider.connect(&config, cancel)?;
        let result = (|| {
            session.send(SessionInput::Text {
                at_unix_ms: now_unix_ms(),
                text: input.to_owned(),
            })?;
            session.commit()?;
            let deadline = Instant::now() + self.config.timeout;
            let mut answer = String::new();
            loop {
                if cancel.is_cancelled() {
                    let _ = session.cancel_turn();
                    return Err(LiftError::Llm(LlmError::Cancelled));
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(LiftError::Llm(LlmError::Provider(
                        "no complete answer before the timeout".into(),
                    )));
                }
                match session.recv(left.min(Duration::from_millis(200)))? {
                    SessionOutput::Delta(d) => {
                        answer.push_str(&d);
                        if answer.len() > self.config.max_output_bytes {
                            return Err(LiftError::Malformed("the answer is too long".into()));
                        }
                    }
                    SessionOutput::TurnDone => return Ok(answer),
                    SessionOutput::Idle => {}
                    SessionOutput::Closed => return Err(LiftError::Llm(LlmError::Closed)),
                }
            }
        })();
        let usage = session.usage();
        session.close();
        result.map(|a| (a, usage))
    }
}
