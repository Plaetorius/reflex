//! The executor: policy over an input sink.

use crate::{AppControl, ExecConfig, ExecError, RunContext, RunOutcome, StepOutcome, TargetHint};
use reflex_ax::{FrameReader, QuickCheck};
use reflex_types::{
    AxSource, CancelToken, Checker, Confirmer, ExecMode, Feedback, InputSink, KillSwitch, PlanStep,
    Recorder, Routine, SafetyGate, SlotValues, SpeedMode, Step,
};
use std::sync::Arc;

/// Carries out routines and plan steps: picks the route, asks the gate,
/// confirms, delivers, checks, recovers, records and paces.
///
/// Built from trait objects, so it is `Send + Sync` and one executor can be
/// shared between threads behind an `Arc`. See the crate documentation for
/// the step engine in order.
pub struct Executor {
    pub(crate) sink: Arc<dyn InputSink>,
    pub(crate) source: Arc<dyn AxSource>,
    pub(crate) checker: Arc<dyn Checker>,
    pub(crate) gate: Arc<dyn SafetyGate>,
    pub(crate) confirmer: Arc<dyn Confirmer>,
    pub(crate) kill: Arc<dyn KillSwitch>,
    pub(crate) recorder: Option<Arc<dyn Recorder>>,
    pub(crate) apps: Option<Arc<dyn AppControl>>,
    /// Answers tree-free facts (which app is in front) when the app's tree
    /// cannot be read. Without one, the source's front app name is used.
    pub(crate) quick: Option<Arc<dyn QuickCheck>>,
    /// Told the element a live step is about to act on (see `target`).
    pub(crate) target: Option<crate::target::Observer>,
    /// Reads that element's frame for the observer.
    pub(crate) frames: Option<Arc<dyn FrameReader>>,
    /// The pixel route's switch (off by default, D30).
    pub(crate) pixel_route: bool,
    /// Posts the pixel route's click.
    pub(crate) pointer: Option<Arc<dyn crate::Pointer>>,
    /// Reads the app's tree with raised limits, once per step, when the
    /// check's own read was partial and could not answer.
    pub(crate) deep: Option<Arc<dyn AxSource>>,
    pub(crate) mode: ExecMode,
    pub(crate) speed: SpeedMode,
    pub(crate) config: ExecConfig,
    /// Launches in flight, apps quit, launches to undo, across requests.
    pub(crate) life: Arc<crate::prepare::AppLife>,
}

impl std::fmt::Debug for Executor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executor")
            .field("mode", &self.mode)
            .field("speed", &self.speed)
            .field("config", &self.config)
            .field("recorder", &self.recorder.is_some())
            .field("quick", &self.quick.is_some())
            .field("target", &self.target.is_some())
            .field("frames", &self.frames.is_some())
            .field("pixel_route", &self.pixel_route)
            .field("pointer", &self.pointer.is_some())
            .field("deep", &self.deep.is_some())
            .finish_non_exhaustive()
    }
}

/// Builds an [`Executor`]. Mode defaults to [`ExecMode::DryRun`], speed to
/// [`SpeedMode::Balanced`], configuration to [`ExecConfig::default`], and
/// there is no recorder.
pub struct ExecutorBuilder {
    exec: Executor,
}

impl ExecutorBuilder {
    /// Sets the execution mode. Live modes need a kill switch that can
    /// monitor and a trusted accessibility source, or every run is refused.
    pub fn mode(mut self, mode: ExecMode) -> Self {
        self.exec.mode = mode;
        self
    }

    /// Sets the speed mode.
    pub fn speed(mut self, speed: SpeedMode) -> Self {
        self.exec.speed = speed;
        self
    }

    /// Sets the recorder that receives one record per step.
    pub fn recorder(mut self, recorder: Arc<dyn Recorder>) -> Self {
        self.exec.recorder = Some(recorder);
        self
    }

    /// Sets the app control PREPARE launches and quits through. Without
    /// one, [`Executor::prepare`] answers `Unsupported`.
    pub fn apps(mut self, apps: Arc<dyn AppControl>) -> Self {
        self.exec.apps = Some(apps);
        self
    }

    /// Sets the reader that answers checks from facts that need no tree,
    /// for one pinned process: `reflex_ax::MacAx` implements it. A check on
    /// which app is in front is then judged from the system's front process
    /// even while the app does not answer accessibility (a cold start).
    /// Without one, the front app's name from the [`AxSource`] is compared
    /// with the app instead, which cannot tell two instances apart.
    pub fn quick(mut self, quick: Arc<dyn QuickCheck>) -> Self {
        self.exec.quick = Some(quick);
        self
    }

    /// Sets the observer told, just before a live step delivers its action
    /// to an element, which element that is ([`TargetHint`]). It runs on a
    /// thread of its own, in step order, never on the delivery path; a
    /// panic in it is caught. It is never called in a dry run, nor for a
    /// step that is refused, skipped or not confirmed. With no observer, no
    /// frame is read. See [`crate::TARGET_FRAME_BOUND`].
    pub fn on_target(mut self, observer: Arc<dyn Fn(&TargetHint) + Send + Sync>) -> Self {
        self.exec.target = crate::target::Observer::start(observer);
        self
    }

    /// Sets the reader of the target's frame for [`ExecutorBuilder::on_target`]
    /// (`reflex_ax::MacAx` on macOS). Without one, every hint has
    /// `frame: None`. Only read when an observer is set.
    pub fn frames(mut self, frames: Arc<dyn FrameReader>) -> Self {
        self.exec.frames = Some(frames);
        self
    }

    /// Switches the pixel route on or off. Off by default (decision D30).
    ///
    /// When on, an `ax_press` or `click` step whose element has no
    /// accessibility press (the sink answers `Unsupported`) gets one left
    /// click at the centre of the element's frame, read at that moment with
    /// the reader from [`ExecutorBuilder::frames`], posted through the
    /// [`crate::Pointer`] from [`ExecutorBuilder::pointer`]. Drive mode only,
    /// only for a step the gate allowed without confirmation, never on a
    /// secure field or at the menu bar, and only when the target is the app
    /// in front and its own window is the one under the point. A pixel
    /// click is never sent again after a timeout (D51). Without a pointer
    /// or a frame reader nothing is clicked.
    pub fn pixel_route(mut self, on: bool) -> Self {
        self.exec.pixel_route = on;
        self
    }

    /// Sets what posts the pixel route's click and answers what is under a
    /// point (`reflex_act::mac::MacPointer` on macOS). Unused while the pixel
    /// route is off.
    pub fn pointer(mut self, pointer: Arc<dyn crate::Pointer>) -> Self {
        self.exec.pointer = Some(pointer);
        self
    }

    /// Sets a reader with raised limits (deeper walk, more nodes, a longer
    /// budget) for a step's check. When the check's own read was partial
    /// and the postcondition could not be told on it, nor on the front
    /// window alone, the step reads once more through this reader, before
    /// its timeout. Without one, such a step ends delivered but not
    /// verified ([`crate::StepOutcome::unverified`]).
    pub fn deep_source(mut self, deep: Arc<dyn AxSource>) -> Self {
        self.exec.deep = Some(deep);
        self
    }

    /// Sets the durations.
    pub fn config(mut self, config: ExecConfig) -> Self {
        self.exec.config = config;
        self
    }

    /// The executor.
    pub fn build(self) -> Executor {
        self.exec
    }
}

impl Executor {
    /// Starts a builder from the six parts every executor needs.
    pub fn builder(
        sink: Arc<dyn InputSink>,
        source: Arc<dyn AxSource>,
        checker: Arc<dyn Checker>,
        gate: Arc<dyn SafetyGate>,
        confirmer: Arc<dyn Confirmer>,
        kill: Arc<dyn KillSwitch>,
    ) -> ExecutorBuilder {
        ExecutorBuilder {
            exec: Executor {
                sink,
                source,
                checker,
                gate,
                confirmer,
                kill,
                recorder: None,
                apps: None,
                quick: None,
                target: None,
                frames: None,
                pixel_route: false,
                pointer: None,
                deep: None,
                mode: ExecMode::default(),
                speed: SpeedMode::default(),
                config: ExecConfig::default(),
                life: Arc::default(),
            },
        }
    }

    /// The execution mode.
    pub fn mode(&self) -> ExecMode {
        self.mode
    }

    /// The speed mode.
    pub fn speed(&self) -> SpeedMode {
        self.speed
    }

    /// Whether the pixel route is switched on
    /// ([`ExecutorBuilder::pixel_route`]).
    pub fn pixel_route(&self) -> bool {
        self.pixel_route
    }

    /// The durations in use.
    pub fn config(&self) -> &ExecConfig {
        &self.config
    }

    /// Runs a routine: evaluates its goal, tries its routes in
    /// `Routine::routes_by_time_to_done` order, commits to the
    /// first that exists, and runs its steps through the step engine.
    ///
    /// Refuses a routine with a fatal [`Routine::validate`] issue. Does not
    /// look at [`Routine::status`]: the caller decides about shadow
    /// routines.
    pub fn run_routine(
        &self,
        routine: &Routine,
        slots: &SlotValues,
        ctx: &RunContext,
        cancel: &CancelToken,
    ) -> RunOutcome {
        crate::engine::run_routine(self, routine, slots, ctx, cancel)
    }

    /// Runs the routine a matcher committed to: looks `routine` up in
    /// `store` (the matcher's view, `Store::all_routines` semantics: the
    /// routine table, then the app maps), then [`Executor::run_routine`].
    /// Put the request-end time (`RunContext::with_request_end`) and, when
    /// the matcher decided it, the route order
    /// (`RunContext::with_route_order`) in `ctx`. The request record is in
    /// `RunOutcome::request`, and was sent to the recorder.
    pub fn run_committed(
        &self,
        store: &dyn reflex_types::Store,
        routine: &reflex_types::RoutineId,
        slots: &SlotValues,
        ctx: &RunContext,
        cancel: &CancelToken,
    ) -> Result<RunOutcome, ExecError> {
        let found = match store.routine(routine) {
            Ok(Some(r)) => Some(r),
            Ok(None) => store
                .all_routines(None)
                .map_err(|e| ExecError::UnknownRoutine(format!("{routine}: {e}")))?
                .into_iter()
                .find(|r| &r.id == routine),
            Err(e) => return Err(ExecError::UnknownRoutine(format!("{routine}: {e}"))),
        };
        let found = found.ok_or_else(|| ExecError::UnknownRoutine(routine.to_string()))?;
        Ok(self.run_routine(&found, slots, ctx, cancel))
    }

    /// Whether `app` is ready for a committed request: it runs and has a
    /// main window. A prepared (hidden) launch is not ready while it shows
    /// only a splash window or none. `None` without an `AppControl` or when
    /// the app cannot tell; `run_routine` itself waits for a main window
    /// (at most the check timeout) before the first step.
    pub fn app_ready(&self, app: &reflex_types::AppId) -> Option<bool> {
        let apps = self.apps.as_ref()?;
        if !apps.is_running(app).ok()? {
            return Some(false);
        }
        apps.has_main_window(app).ok().flatten()
    }

    /// Runs one streamed step, for tier 3. `index` is the step's position in
    /// the plan, from zero. The record is sent to the recorder.
    pub fn run_step(
        &self,
        step: &Step,
        slots: &SlotValues,
        ctx: &RunContext,
        index: usize,
        cancel: &CancelToken,
    ) -> StepOutcome {
        crate::engine::run_step(self, step, slots, ctx, index, cancel)
    }

    /// Runs a tier 3 [`PlanStep`] (its slots are plain text values) and
    /// returns the outcome with the [`Feedback`] to hand back to the planner.
    pub fn run_plan_step(
        &self,
        plan: &PlanStep,
        ctx: &RunContext,
        index: usize,
        cancel: &CancelToken,
    ) -> (StepOutcome, Feedback) {
        let slots: SlotValues = plan
            .slots
            .iter()
            .map(|(k, v)| (k.clone(), reflex_types::SlotValue::Text(v.clone())))
            .collect();
        let outcome = self.run_step(&plan.to_step(), &slots, ctx, index, cancel);
        let feedback = outcome.feedback();
        (outcome, feedback)
    }

    /// Ends a streamed plan: sends one [`reflex_types::RequestRecord`] for
    /// the request in `ctx` to the recorder and returns it. In a live mode
    /// `goal`, when given, is waited for with the checker; its passing is
    /// the done time. Without a goal the request is done when every step
    /// passed (or was skipped), at the moment of this call. Time counts
    /// from `ctx.request_end_unix_ms`, or from this call when it is `None`.
    pub fn finish_plan(
        &self,
        ctx: &RunContext,
        steps: &[StepOutcome],
        goal: Option<&reflex_types::Predicate>,
        cancel: &CancelToken,
    ) -> reflex_types::RequestRecord {
        crate::engine::finish_plan(self, ctx, steps, goal, cancel)
    }
}
