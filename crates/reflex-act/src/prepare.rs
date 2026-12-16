//! PREPARE (amendment 2, change 5): invisible work before the end of the
//! utterance.
//!
//! The only preparation with an effect on the machine is a hidden
//! background launch of the target app. It never goes through the step
//! engine: no window comes forward, focus does not change, no input is
//! posted. A [`Preparation`] remembers which apps Reflex launched during
//! the utterance, so [`Executor::release`] quits only those that turned out
//! unused, and never an app that was running before.
//!
//! **App lifecycle.** A hidden launch may still be in flight when the
//! request commits (a cold start takes seconds; LaunchServices finishes a
//! launch it did not confirm in time, and queues one for an app that is
//! still terminating). The executor keeps one [`AppLife`] across requests:
//!
//! - nothing is prepared for a routine or frame whose effect does not need
//!   the app running (quit, close, hide: [`no_launch_reason`]), nor for an
//!   app quit in the last [`RECENT_QUIT`];
//! - a prepared launch not used by the request is undone, also when it
//!   lands after the request ended: a watcher quits it when it appears,
//!   within [`UNDO_WINDOW`];
//! - a quit step of an app neutralizes every launch of it Reflex has in
//!   flight (they are quit when they appear) and waits a settle to see the
//!   app stay gone; a launch step of the app cancels that.
//!
//! Apps are compared by bundle identifier when the app control can name it
//! ([`AppControl::bundle_id`]), so `chrome` and `com.google.Chrome` are one
//! app.

use crate::{ExecError, Executor, RunContext};
use reflex_types::{
    ActError, ActionKind, ActionRecord, AppId, Clocks, ExecMode, KillSwitch, Predicate, Recorder,
    RiskClass, Routine, StepAction, VerbFrame,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long after Reflex quit an app no preparation launches it: a launch
/// of an app that is still terminating is queued by the system and
/// relaunches it once it is gone.
pub const RECENT_QUIT: Duration = Duration::from_secs(10);

/// How long a launch Reflex no longer wants (unused, or quit since) is
/// watched for: it is quit if it appears within this window. Longer than a
/// cold start of a large app.
pub const UNDO_WINDOW: Duration = Duration::from_secs(20);

/// How often the watcher looks.
const WATCH_POLL: Duration = Duration::from_millis(100);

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
    /// The bundle identifier `app` names (`chrome` and
    /// `com.google.Chrome` name the same one), when this control knows it.
    /// The default knows none: apps are then compared by name.
    fn bundle_id(&self, app: &AppId) -> Option<String> {
        let _ = app;
        None
    }
    /// The app's running processes with what tells whose launch each is.
    /// `None` when this control cannot tell, the default: then a launch
    /// that lands after the request is never quit by the undo watcher.
    fn processes(&self, app: &AppId) -> Option<Vec<AppProcess>> {
        let _ = app;
        None
    }
    /// Asks one process of `app` to quit normally. Never forced. The
    /// default cannot.
    fn quit_process(&self, app: &AppId, pid: i32) -> Result<(), ActError> {
        Err(ActError::Unsupported(format!(
            "cannot quit process {pid} of {app}"
        )))
    }
}

/// One running process of an app, as [`AppControl::processes`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppProcess {
    /// The process id.
    pub pid: i32,
    /// When it was launched, Unix milliseconds; `None` when unknown.
    pub launched_unix_ms: Option<u64>,
    /// It is the active (frontmost) app.
    pub active: bool,
    /// It is hidden; `None` when unknown. A hidden launch by Reflex stays
    /// hidden until someone shows it.
    pub hidden: Option<bool>,
}

/// The processes that can only be Reflex's own hidden launch started at
/// `since_ms` (with a second of slack for clocks): launched since then,
/// hidden, not active, and not one the user took over (`theirs`).
fn ours(procs: &[AppProcess], since_ms: u64, theirs: &[i32]) -> Vec<i32> {
    procs
        .iter()
        .filter(|p| {
            !theirs.contains(&p.pid)
                && !p.active
                && p.hidden == Some(true)
                && p.launched_unix_ms.is_some_and(|t| t + 1000 >= since_ms)
        })
        .map(|p| p.pid)
        .collect()
}

/// What the executor knows about apps across requests: launches it started
/// that may still land, apps it quit, launches it no longer wants. Keyed by
/// [`Executor::app_key`].
#[derive(Debug, Default)]
pub(crate) struct AppLife {
    apps: Mutex<HashMap<String, Life>>,
}

#[derive(Debug, Default)]
struct Life {
    /// Reflex quit the app at this time.
    quit_at: Option<Instant>,
    /// Reflex launched the app on purpose (a launch or open step) at this
    /// time: a preparation of it is used.
    wanted_at: Option<Instant>,
    /// A launch Reflex started may still land until then.
    in_flight_until: Option<Instant>,
    /// Any launch that lands before then is quit.
    undo_until: Option<Instant>,
    /// When Reflex's last hidden launch of the app started, Unix ms.
    launched_ms: Option<u64>,
    /// Bumped by every change of intent: a watcher stops when it changes.
    generation: u64,
}

impl AppLife {
    fn with<T>(&self, key: &str, f: impl FnOnce(&mut Life) -> T) -> T {
        let mut apps = self.apps.lock().unwrap_or_else(|e| e.into_inner());
        f(apps.entry(key.to_owned()).or_default())
    }

    /// A hidden launch was started; it may land until the undo window ends.
    fn launching(&self, key: &str) {
        self.with(key, |l| {
            l.in_flight_until = Some(Instant::now() + UNDO_WINDOW);
            l.launched_ms = Some(reflex_types::now_unix_ms());
        });
    }

    fn launched_ms(&self, key: &str) -> Option<u64> {
        self.with(key, |l| l.launched_ms)
    }

    /// The app was quit by a step. Every launch of it in flight is undone
    /// when it lands. Returns the watcher generation, when one is needed.
    pub(crate) fn quit(&self, key: &str) -> Option<u64> {
        self.with(key, |l| {
            let now = Instant::now();
            l.quit_at = Some(now);
            l.generation += 1;
            let in_flight = l.in_flight_until.is_some_and(|t| t > now);
            in_flight.then(|| {
                l.undo_until = l.in_flight_until;
                l.generation
            })
        })
    }

    /// A step launched or opened the app on purpose: nothing undoes it.
    pub(crate) fn wanted(&self, key: &str) {
        self.with(key, |l| {
            l.wanted_at = Some(Instant::now());
            l.quit_at = None;
            l.undo_until = None;
            l.generation += 1;
        });
    }

    /// An unused preparation: undo its launch when it lands. Returns the
    /// watcher generation.
    fn undo(&self, key: &str) -> u64 {
        self.with(key, |l| {
            l.undo_until = Some(Instant::now() + UNDO_WINDOW);
            l.generation += 1;
            l.generation
        })
    }

    fn recently_quit(&self, key: &str) -> bool {
        self.with(key, |l| {
            l.quit_at.is_some_and(|t| t.elapsed() < RECENT_QUIT)
        })
    }

    fn wanted_since(&self, key: &str, since: Instant) -> bool {
        self.with(key, |l| l.wanted_at.is_some_and(|t| t >= since))
    }

    /// Whether a watcher started at `generation` should still undo.
    fn undoing(&self, key: &str, generation: u64) -> bool {
        self.with(key, |l| l.undoes(generation))
    }

    /// Runs `quit` only while a watcher started at `generation` should
    /// still undo, holding the lock throughout. `None` when it should not.
    fn while_undoing<T>(&self, key: &str, generation: u64, quit: impl FnOnce() -> T) -> Option<T> {
        self.with(key, |l| l.undoes(generation).then(quit))
    }
}

impl Life {
    fn undoes(&self, generation: u64) -> bool {
        self.generation == generation && self.undo_until.is_some_and(|t| t > Instant::now())
    }
}

/// Waits for Reflex's own hidden launch of `app` to land and quits that
/// one process, then ends. On its own thread: the request is not held up.
///
/// It ends without quitting anything when the watch is cancelled (a
/// launch step wants the app: [`AppLife::undoing`] turns false), when its
/// window ends, when the kill switch is pressed (checked again right
/// before the quit), or when it cannot tell which process is Reflex's
/// launch: the control cannot list processes ([`AppControl::processes`]),
/// or more than one could be. A process the user activated or showed is
/// theirs from then on and is never quit, nor one launched before
/// Reflex's launch started. Only the one process is quit
/// ([`AppControl::quit_process`]), never the app's other instances.
#[allow(clippy::too_many_arguments)]
pub(crate) fn watch_and_undo(
    apps: Arc<dyn AppControl>,
    life: Arc<AppLife>,
    kill: Arc<dyn KillSwitch>,
    recorder: Option<Arc<dyn Recorder>>,
    ctx: RunContext,
    app: AppId,
    key: String,
    generation: u64,
) {
    let Some(since) = life.launched_ms(&key) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("reflex-undo-launch".into())
        .spawn(move || {
            let mut theirs: Vec<i32> = Vec::new();
            while life.undoing(&key, generation) && !kill.stop_requested() {
                let Some(procs) = apps.processes(&app) else {
                    return;
                };
                for p in &procs {
                    if (p.active || p.hidden == Some(false)) && !theirs.contains(&p.pid) {
                        theirs.push(p.pid);
                    }
                }
                match ours(&procs, since, &theirs)[..] {
                    [] => {}
                    [pid] => {
                        let started = Instant::now();
                        // Under the lifecycle lock: a launch step that wants
                        // the app cannot slip between the check and the
                        // quit. The kill switch is read once more.
                        let quit = life.while_undoing(&key, generation, || {
                            (!kill.stop_requested()).then(|| apps.quit_process(&app, pid))
                        });
                        if let Some(Some(result)) = quit {
                            log_record(
                                recorder.as_deref(),
                                &ctx,
                                ActionKind::Undo,
                                StepAction::Quit(app.to_string()),
                                started,
                                &result,
                            );
                        }
                        return;
                    }
                    // Whose is which cannot be told: nothing is quit.
                    _ => return,
                }
                std::thread::sleep(WATCH_POLL);
            }
        });
}

/// Why nothing may be launched in advance for `routine` or `frame`: their
/// effect does not need the app running (it quits, closes or hides it, or
/// its goal is that the app is not running or is hidden). `None` when a
/// launch may help.
pub fn no_launch_reason(routine: Option<&Routine>, frame: Option<&VerbFrame>) -> Option<String> {
    if let Some(f) = frame {
        let mut verbs = std::iter::once(&f.verb).chain(&f.aliases);
        if let Some(v) = verbs.find(|v| stops_app(v)) {
            return Some(format!("the frame {v:?} does not need the app running"));
        }
    }
    let r = routine?;
    if let Some(Ok(goal)) = r.goal_predicate() {
        if wants_gone(&goal, false) {
            return Some(format!(
                "the goal of {} is that the app is not running or hidden",
                r.id
            ));
        }
    }
    let quits = r.routes.iter().any(|route| {
        route.steps().iter().any(|s| match &s.action {
            StepAction::Quit(_) => true,
            StepAction::Call { name, .. } => STOPPING_CALLS.contains(&name.as_str()),
            _ => false,
        })
    });
    quits.then(|| format!("{} quits, closes or hides the app", r.id))
}

/// Verbs whose effect is that the app stops, closes or goes away.
const STOPPING_VERBS: &[&str] = &[
    "quit",
    "close",
    "hide",
    "exit",
    "kill",
    "terminate",
    "force quit",
    "shut",
    "stop",
    "minimize",
    "minimise",
];

/// Direct calls that close or hide the app's window or the app.
const STOPPING_CALLS: &[&str] = &[
    crate::system::WINDOW_CLOSE,
    crate::system::WINDOW_MINIMIZE,
    crate::system::APP_HIDE,
];

fn stops_app(verb: &str) -> bool {
    let v = verb.trim().to_lowercase();
    STOPPING_VERBS
        .iter()
        .any(|s| v == *s || v.starts_with(&format!("{s} ")))
}

/// True when `p` (under `negated` negations) holds only with an app not
/// running, or hidden.
fn wants_gone(p: &Predicate, negated: bool) -> bool {
    match p {
        Predicate::Running(_) => negated,
        Predicate::Hidden(_) => !negated,
        Predicate::Not(inner) => wants_gone(inner, !negated),
        Predicate::All(ps) if !negated => ps.iter().any(|p| wants_gone(p, false)),
        Predicate::Any(ps) if !negated => ps.iter().all(|p| wants_gone(p, false)),
        Predicate::All(ps) => ps.iter().all(|p| wants_gone(p, true)),
        Predicate::Any(ps) => ps.iter().any(|p| wants_gone(p, true)),
        _ => false,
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
    started: Instant,
}

impl Preparation {
    /// An empty preparation for the request in `ctx`.
    pub fn new(ctx: RunContext) -> Self {
        Preparation {
            ctx,
            launched: Vec::new(),
            running_before: Vec::new(),
            used: Vec::new(),
            started: Instant::now(),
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
    /// or frame: those prepare nothing with an effect; for a routine or
    /// frame whose effect does not need the app running
    /// ([`no_launch_reason`]: quit, close, hide), whatever the caller asks;
    /// and for an app Reflex quit in the last [`RECENT_QUIT`] (a launch of
    /// an app still terminating is queued and relaunches it). Refused after
    /// a stop request. Never asks the gate or the confirmer, never posts
    /// input. Each launch is logged as one [`ActionRecord`] of kind
    /// [`ActionKind::Prepare`] (a process starts), and the quit that undoes
    /// it unused as [`ActionKind::Undo`]; dry run logs nothing and launches nothing. A launch that
    /// returned an error may still land later: it counts as launched, so
    /// [`Executor::release`] undoes it when unused.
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
        if let Some(why) = no_launch_reason(what.routine, what.frame) {
            return Err(ExecError::PrepareRefused(why));
        }
        if self.kill.stop_requested() {
            return Err(ActError::Stopped.into());
        }
        let key = self.app_key(what.app);
        let knows = |list: &[AppId]| list.iter().any(|a| self.app_key(a) == key);
        if knows(&prep.launched) || knows(&prep.running_before) {
            return Ok(Prepared::AlreadyPrepared);
        }
        if self.life.recently_quit(&key) {
            return Err(ExecError::PrepareRefused(format!(
                "{} was quit moments ago: a launch now could start it again",
                what.app
            )));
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
        self.life.launching(&key);
        // Counted before the result: a launch LaunchServices did not
        // confirm in time may still land, and must be undone if unused.
        prep.launched.push(what.app.clone());
        let result = apps.launch_hidden(what.app);
        self.log(
            prep,
            ActionKind::Prepare,
            StepAction::Launch(what.app.to_string()),
            started,
            &result,
        );
        result?;
        Ok(Prepared::Launched)
    }

    /// The key apps are compared by: the bundle identifier when the app
    /// control knows it, else the name in lowercase.
    pub(crate) fn app_key(&self, app: &AppId) -> String {
        self.apps
            .as_ref()
            .and_then(|a| a.bundle_id(app))
            .unwrap_or_else(|| app.as_str().to_owned())
            .trim()
            .to_lowercase()
    }

    /// Ends a preparation: undoes every launch Reflex started during the
    /// utterance that was not used: not marked used, and not launched or
    /// opened on purpose by a step since the utterance began. A running
    /// one is quit now; one still in flight is watched and quit when it
    /// appears (within [`UNDO_WINDOW`], unless a later launch step wants
    /// it). The quit is asked at once in any case. An app that was running before is never quit. Apps are
    /// compared by bundle identifier when known. Returns the apps undone.
    pub fn release(&self, prep: Preparation) -> Vec<AppId> {
        let Some(apps) = self.apps.as_ref() else {
            return Vec::new();
        };
        let keys =
            |list: &[AppId]| -> Vec<String> { list.iter().map(|a| self.app_key(a)).collect() };
        let (used, before) = (keys(&prep.used), keys(&prep.running_before));
        let mut unused: Vec<AppId> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for app in &prep.launched {
            let key = self.app_key(app);
            if used.contains(&key)
                || before.contains(&key)
                || seen.contains(&key)
                || self.life.wanted_since(&key, prep.started)
            {
                continue;
            }
            seen.push(key.clone());
            let generation = self.life.undo(&key);
            // Quit now what is Reflex's own launch. With processes listed,
            // only the process that can be nothing but that launch; without,
            // the app (it was not running when this utterance launched it).
            match (apps.processes(app), self.life.launched_ms(&key)) {
                (Some(procs), Some(since)) => {
                    if let [pid] = ours(&procs, since, &[])[..] {
                        if !self.kill.stop_requested() {
                            let started = Instant::now();
                            let result = apps.quit_process(app, pid);
                            self.log(
                                &prep,
                                ActionKind::Undo,
                                StepAction::Quit(app.to_string()),
                                started,
                                &result,
                            );
                        }
                    }
                }
                _ => {
                    if !self.kill.stop_requested() {
                        let started = Instant::now();
                        let result = apps.quit(app);
                        self.log(
                            &prep,
                            ActionKind::Undo,
                            StepAction::Quit(app.to_string()),
                            started,
                            &result,
                        );
                    }
                }
            }
            // Still in flight: quit when it lands.
            watch_and_undo(
                apps.clone(),
                self.life.clone(),
                self.kill.clone(),
                self.recorder.clone(),
                prep.ctx.clone(),
                app.clone(),
                key,
                generation,
            );
            unused.push(app.clone());
        }
        unused
    }

    fn log(
        &self,
        prep: &Preparation,
        kind: ActionKind,
        action: StepAction,
        started: Instant,
        result: &Result<(), ActError>,
    ) {
        log_record(
            self.recorder.as_deref(),
            &prep.ctx,
            kind,
            action,
            started,
            result,
        );
    }
}

/// Logs one action outside a step (a preparation's launch, its undo, a
/// quit sent again) as an [`ActionRecord`] of `kind`.
pub(crate) fn log_record(
    recorder: Option<&dyn Recorder>,
    ctx: &RunContext,
    kind: ActionKind,
    action: StepAction,
    started: Instant,
    result: &Result<(), ActError>,
) {
    let Some(recorder) = recorder else {
        return;
    };
    let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let record = ActionRecord {
        request_id: ctx.request_id.clone(),
        kind,
        ts_unix_ms: reflex_types::now_unix_ms(),
        request: ctx.request.clone(),
        tier: ctx.tier,
        routine: ctx.routine.clone(),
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
