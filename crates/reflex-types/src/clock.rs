use crate::{ExecMode, GateDecision, LlmUsage, RoutineId, Rung, StepAction, Tier};
use serde::{Deserialize, Serialize};

/// The seven clocks of one action, in microseconds. A clock that did not run
/// is `None`, which is different from zero.
///
/// For a tier 3 action the clocks split the time three ways: client
/// (`observation_us` and `dispatch_us`), network (`transport_us`) and model
/// (`inference_us`), so a slow run can be attributed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clocks {
    /// Time to an open, ready tier 3 session. Paid once per session, and set
    /// only on the first action after the session opened.
    #[serde(default)]
    pub connection_us: Option<u64>,
    /// Client: reading the state the decision needs, up to the moment it is
    /// sent. Transcript, tree, or a screen frame from capture to sent.
    #[serde(default)]
    pub observation_us: Option<u64>,
    /// Network: moving the request to the model and the answer back.
    #[serde(default)]
    pub transport_us: Option<u64>,
    /// Model: deciding. Matcher, local model or cloud model.
    #[serde(default)]
    pub inference_us: Option<u64>,
    /// Client: from the decision, or the action arriving from tier 3, to the
    /// input leaving this process, gate included.
    #[serde(default)]
    pub dispatch_us: Option<u64>,
    /// From the input leaving to the app reporting the change. Outside our
    /// control and always reported on its own.
    #[serde(default)]
    pub app_response_us: Option<u64>,
    /// From the app's event to the check verdict.
    #[serde(default)]
    pub feedback_us: Option<u64>,
}

impl Clocks {
    /// Time before the app starts responding: observation, transport,
    /// inference and dispatch. Connection is paid once per session and is
    /// reported on its own, as are app response and feedback. `None` when no
    /// clock ran.
    pub fn before_app_us(&self) -> Option<u64> {
        let parts = [
            self.observation_us,
            self.transport_us,
            self.inference_us,
            self.dispatch_us,
        ];
        parts
            .iter()
            .any(Option::is_some)
            .then(|| parts.iter().flatten().sum())
    }
}

/// How one step's postcondition was checked and what came of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    /// The rendered predicate text, or empty when there was none.
    pub predicate: String,
    /// `predicate`, `model` or `unchecked`.
    pub kind: crate::CheckKind,
    /// True when the check passed.
    pub passed: bool,
}

/// What happened when a confirmation was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationRecord {
    /// True when the user said yes.
    pub approved: bool,
    /// Time from the confirmation appearing to the answer, in milliseconds.
    /// `None` when the countdown ran out.
    #[serde(default)]
    pub answered_after_ms: Option<u64>,
}

/// One line of the benchmark log: one action of one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRecord {
    /// Identifier shared by every action of the same request.
    pub request_id: String,
    /// Wall clock at the start of the action, Unix milliseconds.
    pub ts_unix_ms: u64,
    /// The request text. Stays on the machine.
    pub request: String,
    /// The understanding tier that produced the action.
    pub tier: Tier,
    /// The routine it belongs to, when it came from one.
    #[serde(default)]
    pub routine: Option<RoutineId>,
    /// Position of the step in its route or plan, from zero.
    pub step_index: usize,
    /// The rendered action. Whoever builds the record passes
    /// [`StepAction::redacted`] when the target is a secure field or its
    /// state is unknown, so a typed password is never recorded. Other typed
    /// text is included, which is one reason these logs stay on the machine.
    pub action: StepAction,
    /// The ladder rung used.
    pub rung: Rung,
    /// The execution mode.
    pub mode: ExecMode,
    /// The six clocks.
    pub clocks: Clocks,
    /// The check, when the step ran.
    #[serde(default)]
    pub check: Option<CheckRecord>,
    /// The gate's decision.
    #[serde(default)]
    pub gate: Option<GateDecision>,
    /// The confirmation, when one was shown. A confirmation is latency: the
    /// benchmark counts them per task and per app.
    #[serde(default)]
    pub confirmation: Option<ConfirmationRecord>,
    /// Times the step was retried on fresh state after a failed check. Zero
    /// or one.
    #[serde(default)]
    pub retries: u32,
    /// Model usage attributed to this action.
    #[serde(default)]
    pub usage: LlmUsage,
    /// Local decision model calls attributed to this action.
    #[serde(default)]
    pub local_model_calls: u32,
    /// True when the action ran and its check passed, or was logged in dry run.
    pub ok: bool,
    /// The error, when it failed.
    #[serde(default)]
    pub error: Option<String>,
}

/// Receives one record per action. Implemented by the benchmark logger.
pub trait Recorder: Send + Sync {
    /// Stores the record. Must not block the caller for long.
    fn record(&self, record: &ActionRecord);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_app_sums_only_our_own_clocks() {
        let c = Clocks {
            observation_us: Some(100),
            inference_us: Some(40),
            dispatch_us: Some(10),
            connection_us: Some(700_000),
            app_response_us: Some(90_000),
            feedback_us: Some(500),
            ..Default::default()
        };
        assert_eq!(c.before_app_us(), Some(150));
        assert_eq!(Clocks::default().before_app_us(), None);
    }
}
