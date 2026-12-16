//! What the caller tells the executor about the request.

use reflex_types::{AppId, Clocks, RoutineId, Selector, Tier};

/// The request a routine or a plan step belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunContext {
    /// Identifier shared by every action of the request.
    pub request_id: String,
    /// The request text. Stays on the machine.
    pub request: String,
    /// The understanding tier that produced the routine or step.
    pub tier: Tier,
    /// The routine, when the actions come from one. `run_routine` uses the
    /// routine's own id when this is `None`.
    pub routine: Option<RoutineId>,
    /// The target app. When `None`, `run_routine` uses the routine's
    /// `valid_for.app`, and otherwise the frontmost app.
    pub app: Option<AppId>,
    /// Clocks the caller measured before handing the work over:
    /// `connection_us`, `observation_us`, `transport_us` and
    /// `inference_us`. They are copied into the first record of a
    /// `run_routine` call, and into the record of every `run_step` call.
    /// The executor fills `dispatch_us`, `app_response_us` and
    /// `feedback_us` itself and ignores those fields here.
    pub upstream: Clocks,
    /// When the user's request ended (end-of-utterance signal, or typed
    /// text submitted), Unix milliseconds. Time-to-done and
    /// time-to-first-action count from here. When `None`, the moment the
    /// executor was called is used, which hides the time spent upstream.
    pub request_end_unix_ms: Option<u64>,
    /// The order in which to try the routine's routes, as route indexes,
    /// when the caller (the matcher) decided it. Indexes out of range or
    /// repeated are dropped. When `None`, `Routine::routes_by_time_to_done`.
    pub route_order: Option<Vec<usize>>,
    /// A confirmation the caller already obtained from the user for one
    /// step's corrected target (a correction prompt), so the user is not
    /// asked twice. See [`PriorConfirmation`] for what it covers.
    pub confirmed: Option<PriorConfirmation>,
}

/// The user already confirmed acting on one target, in a prompt the caller
/// showed (a correction: "did you mean ...?").
///
/// It stands in for the gate's confirmation of step `step` only when all
/// of these hold; otherwise the executor asks as usual:
/// - the step has that index (`run_step`'s index, or the step's index in
///   the route `run_routine` runs);
/// - the step declares no risk label: a risk label is about the effect,
///   which the correction prompt did not ask about;
/// - the node the gate judged matches `target`, which must name something
///   (an empty selector covers nothing).
///
/// It is never an approval for another step or another element. The
/// step's record holds the confirmation as approved with no wait, and the
/// outcome notes say it came from the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorConfirmation {
    /// Index of the step it covers.
    pub step: usize,
    /// The element the user confirmed.
    pub target: Selector,
    /// What the user was shown and approved. Stays in the outcome notes;
    /// never in a record.
    pub description: String,
}

impl RunContext {
    /// A context with no routine, no app and no upstream clocks.
    pub fn new(request_id: impl Into<String>, request: impl Into<String>, tier: Tier) -> Self {
        RunContext {
            request_id: request_id.into(),
            request: request.into(),
            tier,
            routine: None,
            app: None,
            upstream: Clocks::default(),
            request_end_unix_ms: None,
            route_order: None,
            confirmed: None,
        }
    }

    /// Sets a confirmation the user already gave for one step's corrected
    /// target (see [`PriorConfirmation`]).
    pub fn with_confirmed(mut self, confirmed: PriorConfirmation) -> Self {
        self.confirmed = Some(confirmed);
        self
    }

    /// Sets when the user's request ended, Unix milliseconds.
    pub fn with_request_end(mut self, unix_ms: u64) -> Self {
        self.request_end_unix_ms = Some(unix_ms);
        self
    }

    /// Sets the order in which to try the routine's routes.
    pub fn with_route_order(mut self, order: Vec<usize>) -> Self {
        self.route_order = Some(order);
        self
    }

    /// Sets the target app.
    pub fn with_app(mut self, app: impl Into<AppId>) -> Self {
        self.app = Some(app.into());
        self
    }

    /// Sets the routine id.
    pub fn with_routine(mut self, routine: impl Into<RoutineId>) -> Self {
        self.routine = Some(routine.into());
        self
    }

    /// Sets the clocks measured upstream.
    pub fn with_upstream(mut self, clocks: Clocks) -> Self {
        self.upstream = clocks;
        self
    }
}
