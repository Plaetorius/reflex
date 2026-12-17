//! The text plan backend: a model over the accessibility tree.

use crate::context::PlanContext;
use crate::engine::{Core, PlanStats, PlannerConfig};
use crate::vocabulary::Vocabulary;
use reflex_types::{
    CancelToken, Feedback, LlmProvider, LlmUsage, Observer, PlanBackend, PlanError, PlanEvent,
    PlanRequest, Planner, Store,
};
use std::sync::Arc;
use std::time::Duration;

/// Tier 3 over the accessibility tree, on one warm session.
///
/// Connection is explicit: [`Planner::connect`] opens the session once and
/// returns how long it took, the connection clock. A second `connect` while
/// the session is open returns zero and opens nothing. `plan` without an
/// open session returns [`PlanError::NotConnected`]; it never connects
/// lazily, so the connection clock is always the value `connect` returned
/// (also kept in [`TextPlanner::connection_time`]).
///
/// When the session drops, `plan` returns `LlmError::Closed` and the
/// session is gone: call `connect` again. Only the realtime planner
/// reconnects by itself.
///
/// `request.audio` is ignored: this backend sends text only. Frames are
/// never read.
pub struct TextPlanner {
    core: Core,
}

impl TextPlanner {
    /// A planner on this provider. Nothing is opened until `connect`.
    pub fn new(provider: Arc<dyn LlmProvider>, config: PlannerConfig) -> Self {
        TextPlanner {
            core: Core::new(provider, config, PlanBackend::Text),
        }
    }

    /// Uses the store for the app map, when a request carries none, and
    /// for the URL schemes it records for the target app.
    pub fn with_store(mut self, store: Arc<dyn Store>) -> Self {
        self.core.store = Some(store);
        self
    }

    /// What happened during the last `plan` call.
    pub fn last_stats(&self) -> PlanStats {
        self.core.last_stats()
    }

    /// How long the last successful connect took.
    pub fn connection_time(&self) -> Option<Duration> {
        self.core.connection_time()
    }

    /// True while a session is open.
    pub fn is_connected(&self) -> bool {
        self.core.connected()
    }

    /// Closes the session.
    pub fn disconnect(&self) {
        self.core.disconnect();
    }

    /// The settings.
    pub fn config(&self) -> &PlannerConfig {
        &self.core.config
    }

    /// [`Planner::plan`] with a vocabulary block in the request's turn
    /// (see [`Vocabulary`]): spellings the model may use in dictated text.
    pub fn plan_with_vocabulary(
        &self,
        request: &PlanRequest,
        vocabulary: &Vocabulary,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        let context = PlanContext {
            vocabulary: Some(vocabulary),
            ..PlanContext::default()
        };
        self.core
            .run(request, observer, cancel, on_event, false, context)
    }

    /// [`Planner::plan`] with the additions in `context`: vocabulary,
    /// custom instructions (only the target app's note) and recent
    /// requests, each sent only when set ([`PlanContext`]).
    pub fn plan_with_context(
        &self,
        request: &PlanRequest,
        context: PlanContext<'_>,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        self.core
            .run(request, observer, cancel, on_event, false, context)
    }
}

impl Planner for TextPlanner {
    fn backend(&self) -> PlanBackend {
        PlanBackend::Text
    }

    fn connect(&self, cancel: &CancelToken) -> Result<Duration, PlanError> {
        self.core.connect(cancel)
    }

    fn plan(
        &self,
        request: &PlanRequest,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        self.core.run(
            request,
            observer,
            cancel,
            on_event,
            false,
            PlanContext::default(),
        )
    }
}
