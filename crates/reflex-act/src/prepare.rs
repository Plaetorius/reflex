//! PREPARE (amendment 2, change 5): invisible work before the end of the
//! utterance.
//!
//! The only preparation with an effect on the machine is a hidden
//! background launch of the target app. It never goes through the step
//! engine: no window comes forward, focus does not change, no input is
//! posted. A [`Preparation`] remembers which apps Reflex launched during
//! the utterance, so [`Executor::release`] quits only those that turned out
//! unused, and never an app that was running before.

use crate::{ExecError, Executor, RunContext};
use reflex_types::{
    ActError, ActionRecord, AppId, Clocks, ExecMode, RiskClass, Routine, StepAction, VerbFrame,
};
use std::time::Instant;

/// Launching, finding and quitting apps without showing anything. The
/// input sink cannot carry this (its trait only delivers actions), so it is
/// a separate part of the executor. `MacInput` implements it on macOS.
pub trait AppControl: Send + Sync {
    /// True when an instance of the app is running.
    fn is_running(&self, app: &AppId) -> Result<bool, ActError>;
    /// Starts the app hidden in the background: no window comes forward,
    /// the frontmost app keeps focus, no input is posted.
    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError>;
    /// Asks the app to quit normally. Never forced.
    fn quit(&self, app: &AppId) -> Result<(), ActError>;
    /// Brings the running app to the front and returns once the system
    /// says it is frontmost; an error when it did not come forward. Used to
    /// re-assert the front once before a drive-mode keyboard step. The
    /// default cannot activate.
    fn activate(&self, app: &AppId) -> Result<(), ActError> {
        Err(ActError::Unsupported(format!("cannot activate {app}")))
    }
    /// Whether the running app has a main window (`Some(false)` while it
    /// shows only a splash window or none). `None` when unknown, the
    /// default.
    fn has_main_window(&self, app: &AppId) -> Result<Option<bool>, ActError> {
        let _ = app;
        Ok(None)
    }
    /// The one process `app` names now, read without its tree (the process
    /// a delivery would act on): `Some(Ok(None))` when it is not running,
    /// `Some(Err(..))` when it cannot be told (several instances, an
    /// unverified copy). `None` when this control cannot tell, the default:
    /// the engine then reads the tree.
    fn pid(&self, app: &AppId) -> Option<Result<Option<i32>, ActError>> {
        let _ = app;
        None
    }
}

/// What one utterance prepared. Create one per utterance; hand it to
/// [`Executor::release`] when the request is committed or dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preparation {
    ctx: RunContext,
    launched: Vec<AppId>,
    running_before: Vec<AppId>,
    used: Vec<AppId>,
}

impl Preparation {
    /// An empty preparation for the request in `ctx`.
    pub fn new(ctx: RunContext) -> Self {
        Preparation {
            ctx,
            launched: Vec::new(),
            running_before: Vec::new(),
            used: Vec::new(),
        }
    }

    /// Apps Reflex launched during this utterance.
    pub fn launched(&self) -> &[AppId] {
        &self.launched
    }

    /// Apps that were already running when preparation looked. They are
    /// never quit.
    pub fn running_before(&self) -> &[AppId] {
        &self.running_before
    }

    /// Marks an app as used by the committed request, so release keeps it.
    pub fn mark_used(&mut self, app: &AppId) {
        if !self.used.contains(app) {
            self.used.push(app.clone());
        }
    }

    fn knows(&self, app: &AppId) -> bool {
        self.launched.contains(app) || self.running_before.contains(app)
    }
}

/// What a prepare call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// The app was started hidden in the background.
    Launched,
    /// The app was already running; nothing was done.
    AlreadyRunning,
    /// This utterance already prepared the app; nothing was done.
    AlreadyPrepared,
    /// Dry run: nothing was done.
    DryRun,
}

/// What to prepare: the target app, and the routine or verb frame the
/// request is heading for, whose risk decides whether anything may be
/// prepared at all.
#[derive(Debug, Clone, Copy)]
pub struct PrepareFor<'a> {
    /// The app to start hidden.
    pub app: &'a AppId,
    /// The routine the request matched so far, if any.
    pub routine: Option<&'a Routine>,
    /// The verb frame of the request so far, if any.
    pub frame: Option<&'a VerbFrame>,
}

impl Executor {
    /// Prepares invisibly: starts `what.app` hidden in the background
    /// unless it is running. Callable on a partial transcript.
    ///
    /// Refused ([`ExecError::PrepareRefused`]) for an irreversible routine
    /// or frame: those prepare nothing with an effect. Refused after a stop
    /// request. Never asks the gate or the confirmer, never posts input.
    /// Each launch is logged as one [`ActionRecord`] (a process starts);
    /// dry run logs nothing and launches nothing.
    pub fn prepare(
        &self,
        prep: &mut Preparation,
        what: PrepareFor<'_>,
    ) -> Result<Prepared, ExecError> {
        if let Some(r) = what.routine.filter(|r| !r.reversible) {
            return Err(ExecError::PrepareRefused(format!(
                "the irreversible routine {}",
                r.id
            )));
        }
        if let Some(f) = what.frame.filter(|f| f.risk == RiskClass::Irreversible) {
            return Err(ExecError::PrepareRefused(format!(
                "the irreversible frame {:?}",
                f.verb
            )));
        }
        if self.kill.stop_requested() {
            return Err(ActError::Stopped.into());
        }
        if prep.knows(what.app) {
            return Ok(Prepared::AlreadyPrepared);
        }
        if self.mode == ExecMode::DryRun {
            return Ok(Prepared::DryRun);
        }
        let apps = self
            .apps
            .as_ref()
            .ok_or_else(|| ActError::Unsupported("no app control to prepare with".into()))?;
        if apps.is_running(what.app)? {
            prep.running_before.push(what.app.clone());
            return Ok(Prepared::AlreadyRunning);
        }
        let started = Instant::now();
        let result = apps.launch_hidden(what.app);
        self.log(
            prep,
            StepAction::Launch(what.app.to_string()),
            started,
            &result,
        );
        result?;
        prep.launched.push(what.app.clone());
        Ok(Prepared::Launched)
    }

    /// Ends a preparation: quits every app Reflex launched during the
    /// utterance that was not marked used. An app that was running before
    /// is never quit. Returns the apps asked to quit.
    pub fn release(&self, prep: Preparation) -> Vec<AppId> {
        let Some(apps) = self.apps.as_ref() else {
            return Vec::new();
        };
        let unused: Vec<AppId> = prep
            .launched
            .iter()
            .filter(|a| !prep.used.contains(a) && !prep.running_before.contains(a))
            .cloned()
            .collect();
        for app in &unused {
            let started = Instant::now();
            let result = apps.quit(app);
            self.log(&prep, StepAction::Quit(app.to_string()), started, &result);
        }
        unused
    }

    fn log(
        &self,
        prep: &Preparation,
        action: StepAction,
        started: Instant,
        result: &Result<(), ActError>,
    ) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let record = ActionRecord {
            request_id: prep.ctx.request_id.clone(),
            ts_unix_ms: reflex_types::now_unix_ms(),
            request: prep.ctx.request.clone(),
            tier: prep.ctx.tier,
            routine: prep.ctx.routine.clone(),
            step_index: 0,
            rung: action.rung(),
            action,
            // A preparation acts in the background, whatever the mode.
            mode: ExecMode::Background,
            clocks: Clocks {
                dispatch_us: Some(micros),
                ..Clocks::default()
            },
            check: None,
            gate: None,
            confirmation: None,
            retries: 0,
            usage: Default::default(),
            local_model_calls: 0,
            ok: result.is_ok(),
            error: result.as_ref().err().map(|e| e.to_string()),
            skipped: false,
        };
        recorder.record(&record);
    }
}
