//! The realtime backend: one persistent multimodal session that takes the
//! held utterance's audio and change-gated screen frames.

use crate::context::PlanContext;
use crate::engine::{Core, PlanStats, PlannerConfig};
use crate::vocabulary::Vocabulary;
use reflex_types::{
    CancelToken, Feedback, LlmError, LlmProvider, LlmUsage, Observer, PlanBackend, PlanError,
    PlanEvent, PlanRequest, Planner, Store,
};
use std::sync::Arc;
use std::time::Duration;

/// Tier 3 on a realtime multimodal session. Same parser, validator and
/// feedback loop as [`crate::TextPlanner`], plus:
///
/// - It refuses to plan unless [`PlannerConfig::allow_frames`] is true
///   ([`PlanError::MissingInput`] naming the flag), before anything is sent.
///   Frames never leave the machine by default. Even then a frame is sent
///   only for an app in [`PlannerConfig::frame_apps`], and never of a
///   window that holds a secure field or could not be read in full
///   (checked before and after each capture; see
///   [`crate::FrameRefusal`]).
/// - With [`PlannerConfig::realtime_loop`] it follows exactly the text
///   backend's step-loop rules: goal line first, checked by the planner
///   with the model-free evaluator, `expect` on every step, the same caps.
/// - It needs a provider whose sessions take frames, and audio when the
///   request carries audio; otherwise `PlanError::Llm(Unsupported)`.
/// - Per request it sends the request audio (the held utterance, once, and
///   no other audio), the turn text, and a frame from
///   [`Observer::changed_frame`] when one is returned; after each step's
///   feedback it asks for a changed frame again. It never sends a frame the
///   observer did not return, so with a [`crate::ChangeGate`] an unchanged
///   frame is never sent. Capture-to-sent time of each frame is in
///   [`PlanStats::frames`].
/// - The session stays open across `plan` calls. If it drops, the planner
///   reconnects once per request and reports the time in
///   [`PlanStats::reconnect_time`] and [`RealtimePlanner::connection_time`].
///
/// Connection is explicit, as for the text planner: `plan` without a session
/// returns [`PlanError::NotConnected`].
pub struct RealtimePlanner {
    core: Core,
}

/// The name of the flag that lets frames leave the machine.
pub const ALLOW_FRAMES_FLAG: &str = "PlannerConfig::allow_frames";

impl RealtimePlanner {
    /// A planner on this provider. Nothing is opened until `connect`.
    pub fn new(provider: Arc<dyn LlmProvider>, config: PlannerConfig) -> Self {
        RealtimePlanner {
            core: Core::new(provider, config, PlanBackend::Realtime),
        }
    }

    /// Uses the store for the app map, when a request carries none, and
    /// for the URL schemes it records for the target app.
    pub fn with_store(mut self, store: Arc<dyn Store>) -> Self {
        self.core.store = Some(store);
        self
    }

    /// Uses this source for closer looks (`{"zoom": ...}` lines). Without
    /// one, a zoom is answered with a fixed "no capture is available".
    /// Frames rules apply to every closer look as to any frame.
    pub fn with_zoom_source(mut self, source: Arc<dyn crate::frames::ZoomSource>) -> Self {
        self.core.zoom = Some(source);
        self
    }

    /// Opens the warm session at PREPARE time, on a partial transcript,
    /// before the request is known. It sends the fixed session setup (the
    /// system prompt) and nothing of the request: no text, audio, tree or
    /// frame leaves the machine before `plan`. The same as
    /// [`Planner::connect`]; zero when a session is already open.
    pub fn prepare(&self, cancel: &CancelToken) -> Result<Duration, PlanError> {
        Planner::connect(self, cancel)
    }

    /// What happened during the last `plan` call.
    pub fn last_stats(&self) -> PlanStats {
        self.core.last_stats()
    }

    /// How long the last connect or reconnect took.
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
    /// (see [`Vocabulary`]).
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
        self.run(request, context, observer, cancel, on_event)
    }

    /// [`Planner::plan`] with the additions in `context` (see
    /// [`PlanContext`]), each sent only when set.
    pub fn plan_with_context(
        &self,
        request: &PlanRequest,
        context: PlanContext<'_>,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        self.run(request, context, observer, cancel, on_event)
    }

    fn run(
        &self,
        request: &PlanRequest,
        context: PlanContext<'_>,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        if !self.core.config.allow_frames {
            return Err(PlanError::MissingInput(format!(
                "{ALLOW_FRAMES_FLAG} is false: the realtime backend sends screen frames, which \
                 never leave the machine unless the user enables it"
            )));
        }
        self.require_frames()?;
        if request.audio.is_some() && !self.core.provider.capabilities().audio {
            return Err(PlanError::Llm(LlmError::Unsupported(format!(
                "{} does not take audio",
                self.core.provider.name()
            ))));
        }
        self.core
            .run(request, observer, cancel, on_event, true, context)
    }

    fn require_frames(&self) -> Result<(), PlanError> {
        if !self.core.provider.capabilities().frames {
            return Err(PlanError::Llm(LlmError::Unsupported(format!(
                "{} does not take screen frames",
                self.core.provider.name()
            ))));
        }
        Ok(())
    }
}

impl Planner for RealtimePlanner {
    fn backend(&self) -> PlanBackend {
        PlanBackend::Realtime
    }

    fn connect(&self, cancel: &CancelToken) -> Result<Duration, PlanError> {
        self.require_frames()?;
        self.core.connect(cancel)
    }

    fn plan(
        &self,
        request: &PlanRequest,
        observer: &dyn Observer,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(PlanEvent) -> Feedback,
    ) -> Result<LlmUsage, PlanError> {
        self.run(request, PlanContext::default(), observer, cancel, on_event)
    }
}
