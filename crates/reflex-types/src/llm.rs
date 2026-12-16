use crate::{
    AppId, AppMap, AudioClip, AxTree, CancelToken, CheckKind, ChooseVia, Frame, Selector, Step,
    StepAction,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;
use thiserror::Error;

/// Which tier 3 backend an app uses. Chosen per app, not by failure, and
/// recorded in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanBackend {
    /// An LLM over the accessibility tree returns a typed plan. For apps
    /// whose tree is good enough.
    Text,
    /// One persistent session to a realtime multimodal model that takes
    /// audio and screen frames continuously and returns actions while it
    /// reasons. For novel and visual tasks.
    Realtime,
}

/// What a provider's sessions accept besides text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The session accepts audio.
    pub audio: bool,
    /// The session accepts screen frames.
    pub frames: bool,
}

/// How a session is set up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfig {
    /// System instructions for the whole session.
    pub system: String,
    /// Upper bound on output tokens per turn.
    pub max_tokens: u32,
    /// JSON Schema each output line must follow, when the provider can
    /// constrain output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<serde_json::Value>,
}

/// One thing sent into a session. Everything carries its time.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInput {
    /// Text: the request, or state such as an accessibility tree.
    Text {
        /// When the text was produced, in Unix milliseconds.
        at_unix_ms: u64,
        /// The text.
        text: String,
    },
    /// The audio of the held utterance, and only that.
    Audio(AudioClip),
    /// A screen frame. Callers send a frame only when it differs from the
    /// last one sent.
    Frame(Frame),
}

/// One thing a session returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutput {
    /// A piece of output text, as it arrives.
    Delta(String),
    /// The model finished its turn.
    TurnDone,
    /// Nothing arrived within the timeout.
    Idle,
    /// The session is closed.
    Closed,
}

/// What one or more LLM calls cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmUsage {
    /// Number of model turns.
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
    /// The provider cannot take this input, for example a frame.
    #[error("provider cannot do this: {0}")]
    Unsupported(String),
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The session is closed.
    #[error("session is closed")]
    Closed,
    /// The network or the provider failed. The message never holds a key.
    #[error("provider error: {0}")]
    Provider(String),
}

/// A cloud model behind one provider-neutral interface. The single trait
/// tier 3 talks to, for both backends.
///
/// A provider that only offers request and response is still a session: it
/// keeps one warm connection and makes one call per turn on it.
///
/// Keys come from the macOS Keychain or the environment and are never
/// written to disk or to a log.
pub trait LlmProvider: Send + Sync {
    /// Provider and model, for logs, for example `acme/realtime-1`.
    fn name(&self) -> &str;

    /// What sessions of this provider accept besides text.
    fn capabilities(&self) -> Capabilities;

    /// Opens one warm, persistent session. Called once when a Reflex session
    /// starts, never per utterance. The time this takes is the connection
    /// clock.
    fn connect(
        &self,
        config: &SessionConfig,
        cancel: &CancelToken,
    ) -> Result<Box<dyn LlmSession>, LlmError>;
}

/// One open session with a cloud model.
pub trait LlmSession: Send {
    /// Sends input. Returns [`LlmError::Unsupported`] for a kind of input
    /// the provider does not accept.
    fn send(&mut self, input: SessionInput) -> Result<(), LlmError>;

    /// Ends the turn: the model should now answer what it has been sent.
    /// A realtime session may already be answering.
    fn commit(&mut self) -> Result<(), LlmError>;

    /// Waits up to `timeout` for the next piece of output.
    fn recv(&mut self, timeout: Duration) -> Result<SessionOutput, LlmError>;

    /// Asks the provider to stop the answer in progress, after a failed
    /// check, a stop or a cancel. Returns [`LlmError::Unsupported`] when
    /// the provider has no such call; the caller then reads and drops the
    /// rest of the turn.
    fn cancel_turn(&mut self) -> Result<(), LlmError> {
        Err(LlmError::Unsupported("cancel_turn".into()))
    }

    /// Measures one network round trip on the open connection.
    fn round_trip(&mut self) -> Result<Duration, LlmError>;

    /// What the session has cost so far.
    fn usage(&self) -> LlmUsage;

    /// Closes the session. Further calls return [`LlmError::Closed`].
    fn close(&mut self);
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
            always: false,
        }
    }
}

/// The shape of an overlay annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationKind {
    /// A circle around the element.
    Circle,
    /// An arrow pointing at the element.
    Arrow,
    /// A text label beside the element.
    Label,
}

/// Something the overlay draws to point at part of an app.
///
/// An annotation is anchored to an accessibility element, never to a
/// coordinate, so it follows the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Annotation {
    /// The shape.
    pub kind: AnnotationKind,
    /// The app the element belongs to, when it is not the frontmost one.
    #[serde(default)]
    pub app: Option<AppId>,
    /// The element it is anchored to.
    pub target: Selector,
    /// Text shown with it.
    #[serde(default)]
    pub text: Option<String>,
}

/// Where the time of one tier 3 action went before it reached the client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTiming {
    /// Client: from the state being captured to it being sent.
    #[serde(default)]
    pub observation_us: Option<u64>,
    /// Network: the round trip, measured on the session.
    #[serde(default)]
    pub transport_us: Option<u64>,
    /// Model: from the input arriving to the action being complete, with the
    /// network time taken out.
    #[serde(default)]
    pub inference_us: Option<u64>,
}

/// One thing tier 3 produces while it works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanEvent {
    /// An action to gate, run and check.
    Step {
        /// The step.
        step: PlanStep,
        /// Where its time went.
        #[serde(default)]
        timing: PlanTiming,
    },
    /// Text for the overlay: the agent's reply.
    Reply(String),
    /// Something for the overlay to draw.
    Annotate(Annotation),
}

/// What became of a plan event, told back to the planner so the model knows
/// before it goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feedback {
    /// The step ran and its check passed, or a reply or annotation was shown.
    Ok,
    /// The step ran and its check failed, after one retry where one was
    /// allowed. The text says what was expected and what was seen.
    CheckFailed(String),
    /// The safety gate asked for a confirmation and it was not given.
    NotConfirmed,
    /// The step was not run: dry run or show-me mode.
    NotRun,
    /// Stop planning: the user stopped the agent, or the request is done.
    Stop,
}

/// Fresh state for a planner while it works. Supplied by the caller, which
/// knows the target app.
pub trait Observer: Send + Sync {
    /// The app's tree now, with its capture time. `None` when it cannot be
    /// read.
    fn tree(&self) -> Option<AxTree>;

    /// A screen frame, only when the screen changed since the last frame
    /// this observer returned. `None` when nothing changed or capture is not
    /// allowed. An unchanged frame is never sent.
    fn changed_frame(&self) -> Option<Frame>;

    /// Forgets which frame was last returned, so the next
    /// [`Observer::changed_frame`] returns the current screen. The planner
    /// calls this after a reconnect: a new session has seen no frame.
    fn forget_frames(&self) {}
}

/// What tier 3 is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanRequest {
    /// The user's request, or the part tiers 1 and 2 could not resolve.
    /// Empty when the request is only in `audio`.
    pub request: String,
    /// The current time, in Unix milliseconds.
    pub now_unix_ms: u64,
    /// The target app, when known.
    pub app: Option<AppId>,
    /// Which backend to use for this app.
    pub backend: PlanBackend,
    /// The audio of the held utterance, for the realtime backend. No other
    /// audio is ever sent.
    pub audio: Option<AudioClip>,
    /// The app's map, when there is one. Untrusted.
    pub app_map: Option<AppMap>,
    /// Show-me mode: the agent explains and points and never acts. The
    /// planner must produce only replies and annotations, and the caller
    /// runs no step whatever the planner produces.
    pub show_only: bool,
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
    /// No session is open. Call [`Planner::connect`] first.
    #[error("no open session")]
    NotConnected,
    /// The plan ended and the goal the model declared did not hold on a
    /// fresh tree, after the re-plans allowed.
    #[error("the goal did not hold when the plan ended ({steps} step(s), {replans} re-plan(s))")]
    GoalNotReached {
        /// Steps handed to the caller.
        steps: usize,
        /// Re-plans made.
        replans: usize,
    },
    /// Planning is not allowed for this app: nothing was asked, connected
    /// or sent. `None` when no app was given.
    #[error("{}", not_allowed_text(.app.as_ref()))]
    NotAllowed {
        /// The app refused.
        app: Option<AppId>,
    },
}

fn not_allowed_text(app: Option<&AppId>) -> String {
    match app {
        Some(a) => format!("planning is not allowed in {a}"),
        None => "planning needs a target app".to_owned(),
    }
}

impl PlanError {
    /// The request outcome kind ([`crate::outcome`]) this error ends a
    /// request with: [`crate::outcome::CHECK_FAILED`] for a goal not
    /// reached, [`crate::outcome::PLAN_NOT_ALLOWED`] for a refused app,
    /// [`crate::outcome::STOPPED`] for a cancel, and
    /// [`crate::outcome::PLANNER_FAILED`] for anything else.
    pub fn outcome(&self) -> &'static str {
        use crate::outcome;
        match self {
            PlanError::GoalNotReached { .. } => outcome::CHECK_FAILED,
            PlanError::NotAllowed { .. } => outcome::PLAN_NOT_ALLOWED,
            PlanError::Llm(LlmError::Cancelled) => outcome::STOPPED,
            PlanError::Llm(_)
            | PlanError::Malformed(_)
            | PlanError::MissingInput(_)
            | PlanError::NotConnected => outcome::PLANNER_FAILED,
        }
    }
}

/// Tier 3: turns a request into actions with a cloud model.
///
/// A planner never posts input. Every step it produces goes back to the
/// caller, which runs it through the safety gate, the executor and the
/// checker.
pub trait Planner: Send + Sync {
    /// The backend this planner implements.
    fn backend(&self) -> PlanBackend;

    /// Opens the warm session, once, when a Reflex session starts. Returns
    /// how long it took: the connection clock.
    fn connect(&self, cancel: &CancelToken) -> Result<Duration, PlanError>;

    /// Works on the request and streams events. `on_event` is called with
    /// each event as soon as it is complete, so a step can be gated and run
    /// while the model is still reasoning. Its return value tells the model
    /// what became of the event. The planner reads fresh state from
    /// `observer` between steps.
    fn plan(
        &self,
        request: &PlanRequest,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome;

    #[test]
    fn plan_errors_end_requests_with_a_known_kind() {
        let cases = [
            (
                PlanError::GoalNotReached {
                    steps: 2,
                    replans: 1,
                },
                outcome::CHECK_FAILED,
            ),
            (
                PlanError::NotAllowed {
                    app: Some(AppId::from("notes")),
                },
                outcome::PLAN_NOT_ALLOWED,
            ),
            (
                PlanError::NotAllowed { app: None },
                outcome::PLAN_NOT_ALLOWED,
            ),
            (PlanError::Llm(LlmError::Cancelled), outcome::STOPPED),
            (PlanError::Malformed("x".into()), outcome::PLANNER_FAILED),
            (PlanError::NotConnected, outcome::PLANNER_FAILED),
        ];
        for (e, kind) in cases {
            assert_eq!(e.outcome(), kind, "{e}");
            assert!(outcome::ALL.contains(&kind));
        }
        assert_eq!(
            PlanError::NotAllowed {
                app: Some(AppId::from("notes"))
            }
            .to_string(),
            "planning is not allowed in notes"
        );
        assert!(PlanError::GoalNotReached {
            steps: 2,
            replans: 1
        }
        .to_string()
        .contains("2 step(s), 1 re-plan(s)"));
    }
}
