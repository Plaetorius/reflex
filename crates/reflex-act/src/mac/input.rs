//! [`MacInput`]: the macOS [`InputSink`].

use super::ax::{self, Element};
use super::ffi;
use super::keys;
use crate::resolve;
use crate::AppControl;
use crate::{ExecError, Unlocated};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_foundation::NSObjectProtocol;
use objc2_foundation::{NSString, NSURL};
use reflex_ax::{MacAxConfig, ProcessIdentity};
use reflex_types::{
    ActError, AppId, AxNode, AxSource, AxTree, Direction, InputSink, KeyChord, Selector, StepAction,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Which copy of an app counts as the app; see [`MacInput::pin_bundle`]
/// and [`MacInput::register_at`].
#[derive(Debug, Clone, Default, PartialEq)]
struct Pin {
    /// `pin_bundle`: only processes from this copy count; others are
    /// ignored, as if not running.
    path: Option<PathBuf>,
    pid: Option<i32>,
    /// `register_at`: the catalogue's verified copy. Any process of the
    /// bundle from another path is a refusal (`unverified_app`), never
    /// ignored and never used.
    verified: Option<PathBuf>,
}

/// The copy a launch opens, and whether as a new instance.
#[derive(Debug, Clone, PartialEq)]
enum LaunchFrom {
    /// This bundle folder.
    Path(PathBuf),
    /// Whatever copy LaunchServices names for this bundle id.
    BundleId(String),
}

/// Where `pin` says a launch comes from: a `pin_bundle` copy (as a new
/// instance, so it starts even while another copy runs), else the verified
/// copy, else the bundle id as before.
fn launch_from(pin: &Pin, bundle: &str) -> (LaunchFrom, bool) {
    if let Some(p) = &pin.path {
        return (LaunchFrom::Path(p.clone()), true);
    }
    if let Some(v) = &pin.verified {
        return (LaunchFrom::Path(v.clone()), false);
    }
    (LaunchFrom::BundleId(bundle.to_owned()), false)
}

/// A process of the bundle came from a copy other than the verified one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotVerified;

/// Whether the running process `pid`, started from the bundle at
/// `candidate`, counts as the app whose verified copy is at `verified`
/// though the paths differ: the process itself meets the requirement built
/// from the verified copy (`reflex_ax::process_is_accepted`: same non-empty
/// team, same bundle id, valid signature). Arguments: pid, verified,
/// candidate.
type Accepts<'a> = &'a dyn Fn(i32, &Path, &Path) -> bool;

/// Whether a process from `path` counts under the verified location `v`:
/// the exact path, or a copy `accept` accepts. Unreadable path = no.
fn from_verified(v: &Path, pid: i32, path: Option<&Path>, accept: Accepts<'_>) -> bool {
    match path {
        Some(p) => p == v || accept(pid, v, p),
        None => false,
    }
}

/// Narrows the running processes of a bundle (each with its canonical
/// bundle path) to those that count as the app under `pin`: the pinned
/// process, the pinned copy. With a verified location, every remaining one
/// must come from it or be a copy `accept` accepts, or the whole lookup is
/// refused: any other copy is never activated, reached or quit as the app.
/// Unreadable path = not verified.
fn counted<T>(
    pin: &Pin,
    running: Vec<(i32, Option<PathBuf>, T)>,
    accept: Accepts<'_>,
) -> Result<Vec<T>, NotVerified> {
    let mut out = Vec::new();
    for (pid, path, item) in running {
        if pin.pid.is_some_and(|p| p != pid) {
            continue;
        }
        if pin
            .path
            .as_deref()
            .is_some_and(|p| path.as_deref() != Some(p))
        {
            continue;
        }
        if let Some(v) = pin.verified.as_deref() {
            if !from_verified(v, pid, path.as_deref(), accept) {
                return Err(NotVerified);
            }
        }
        out.push(item);
    }
    Ok(out)
}

/// Whether process `pid` from `path` may count as the app under `pin`'s
/// verified location (always, without one).
fn verified_ok(pin: &Pin, pid: i32, path: Option<&Path>, accept: Accepts<'_>) -> bool {
    pin.verified
        .as_deref()
        .is_none_or(|v| from_verified(v, pid, path, accept))
}

/// Answers of the process rule, by process identity (pid and start time)
/// and verified copy: the first check of a process reads signatures (about
/// 0.5 s), later ones are a lookup. A pid reused by another process has
/// another identity, so it is never trusted from the cache.
type AcceptedCache = Arc<Accepted>;

/// The process rule's answers, and the lock one check holds: a lookup that
/// misses while another thread (the warm-up) checks waits for that answer
/// instead of paying the same check again.
#[derive(Debug, Default)]
struct Accepted {
    answers: Mutex<HashMap<(ProcessIdentity, PathBuf), bool>>,
    checking: Mutex<()>,
    /// Warm-ups running, by bundle and verified copy: a second one for the
    /// same app (an app registered under two names) is not started.
    warming: Mutex<std::collections::HashSet<(String, PathBuf)>>,
}

impl Accepted {
    fn answer(&self, key: &(ProcessIdentity, PathBuf)) -> Option<bool> {
        self.answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
    }
}

/// The process rule for `pid`, cached in `cache` under its identity, read
/// now by `identity`. A process whose identity cannot be read is refused
/// (the exact verified path is accepted before this is asked). `check`
/// answers for an identity not in the cache.
fn accepted_cached(
    cache: &AcceptedCache,
    pid: i32,
    verified: &Path,
    identity: impl Fn(i32) -> Option<ProcessIdentity>,
    check: impl Fn(ProcessIdentity) -> bool,
) -> bool {
    let Some(id) = identity(pid) else {
        return false;
    };
    let key = (id, verified.to_path_buf());
    if let Some(ok) = cache.answer(&key) {
        return ok;
    }
    let _one_at_a_time = cache.checking.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ok) = cache.answer(&key) {
        return ok;
    }
    let ok = check(id);
    cache
        .answers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, ok);
    ok
}

/// [`accepted_cached`] with the real reads: the process's identity, and
/// `reflex_ax::process_is_accepted` (which checks the identity again before
/// and after, so a pid reused meanwhile is refused).
fn process_accepted(cache: &AcceptedCache, bundle: &str, pid: i32, v: &Path, p: &Path) -> bool {
    accepted_cached(cache, pid, v, ProcessIdentity::of, |id| {
        reflex_ax::process_is_accepted(bundle, v, id, Some(p))
    })
}

/// Checks, off the caller's thread, every running process of `bundle` that
/// runs from a copy other than `verified`, so a later lookup in a timed
/// step finds the answer cached. Reads signatures only: nothing is
/// launched, activated or sent.
fn warm_in_background(cache: AcceptedCache, bundle: String, verified: PathBuf) {
    let job = (bundle.clone(), verified.clone());
    if !cache
        .warming
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job.clone())
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("reflex-copy-check".into())
        .spawn(move || {
            let procs: Vec<(i32, Option<PathBuf>)> =
                NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
                    &bundle,
                ))
                .iter()
                .filter(|a| !a.isTerminated())
                .map(|a| (a.processIdentifier(), bundle_path(&a)))
                .collect();
            for (pid, path) in procs {
                if let Some(p) = path.filter(|p| *p != verified) {
                    process_accepted(&cache, &bundle, pid, &verified, &p);
                }
            }
            cache
                .warming
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&job);
        });
    // No thread: the first lookup pays the check instead.
    drop(spawned);
}

/// The refusal for an unverified copy: reported precisely to the engine,
/// returned as the `ActError` the traits carry. Names no path.
fn unverified(app: &str) -> ActError {
    crate::delivery::report(ExecError::UnverifiedApp(AppId::from(app)));
    ActError::Invalid(format!(
        "{app} runs from a copy other than the verified one: not used"
    ))
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The canonical path of the bundle `app` was started from.
fn bundle_path(app: &NSRunningApplication) -> Option<PathBuf> {
    let path = app.bundleURL()?.path()?.to_string();
    Some(std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path)))
}

/// Value Reflex writes into the `kCGEventSourceUserData` field of every
/// event it posts, so [`super::MacKillSwitch`] can tell them from the
/// user's own input. ASCII "REFLEX".
pub const REFLEX_EVENT_TAG: i64 = 0x5245_464C_4558;

/// Most UTF-16 units in one Unicode keyboard event; longer text is split.
const UNICODE_CHUNK: usize = 20;

/// Carries out a `call` action: a direct API, MCP tool, AppleScript or App
/// Intent. This is where an API registry plugs into [`MacInput`]. The
/// system calls ([`crate::system::SYSTEM_CALL_NAMES`]) are built in; any
/// other call without a handler is [`ActError::Unsupported`] and the
/// executor falls through to the next route.
pub trait CallHandler: Send + Sync {
    /// Performs the call, or answers `Unsupported` when it has no such call.
    fn call(&self, name: &str, args: &BTreeMap<String, String>) -> Result<(), ActError>;
}

/// An app's process state, from [`MacInput::app_state`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppState {
    /// The first running instance, `None` when the app does not run.
    pub pid: Option<i32>,
    /// `AXHidden`, when it answered.
    pub hidden: Option<bool>,
    /// Whether the system says the process is frontmost (not the app's own
    /// `AXFrontmost`), when it could be read.
    pub frontmost: Option<bool>,
}

/// Delivers actions to macOS apps through Accessibility, Quartz events,
/// LaunchServices (`/usr/bin/open`) and `NSRunningApplication`.
///
/// - `call`: a system call ([`crate::system`]: volume, mute, media keys,
///   lock screen, screenshot toolbar) through [`super::MacSystem`], unless
///   [`MacInput::without_system_calls`]; any other through the
///   [`CallHandler`], `Unsupported` without one.
/// - `open`: `/usr/bin/open -u <url>` (with `-g` in background, so the app
///   is not brought forward), run with an argument vector, never a shell.
///   An unknown scheme is `Unsupported`.
/// - `launch` and `quit`: by bundle id, resolved from the short name through
///   a small registry (`fixture` is `dev.reflex.fixture`; a name containing
///   a dot is taken as a bundle id). Unknown names are `Unsupported`.
///   Launch is a direct LaunchServices launch by bundle id; an app that is
///   already running is brought forward instead. Quit asks the app to
///   terminate normally and never forces it.
/// - `ax_press`, `ax_focus`, `ax_set`, `choose`: the node is found in the
///   tree the gate judged, which the executor passes with each delivery
///   (outside a delivery, in a tree read now through `reflex_ax::MacAx`
///   with this sink's `MacAxConfig`), with
///   [`reflex_types::AxNode::find_path`] for a selector. The live element
///   behind it is reached only through `reflex_ax::MacAx::element_at`,
///   which checks the process and the identity at every level; a refusal
///   is final and reported as its own [`crate::Unlocated`] kind. Work in
///   background.
/// - The target process: the one the gated tree was read from, which the
///   executor passes with each delivery. A delivery is refused when that
///   process is no longer an instance of the app, or, when the tree did
///   not say, when more than one instance runs.
/// - `press` and `type`: keyboard events, always to the target process
///   only (`CGEventPostToPid`), so a change of the front app between a
///   check and the post cannot send them elsewhere. In drive mode they
///   are also posted only while the system's front process is the
///   target's, checked right before each event; otherwise nothing more is
///   posted (`ExecError::WrongAppInFront`). Text is sent as Unicode strings, not guessed key codes.
/// - Text with a control character is refused before anything is sent:
///   always for `type`, and for `ax_set` except a newline into a
///   multi-line text area (`AXTextArea`).
/// - `scroll`: scroll-wheel events in lines.
/// - `click`: `Unsupported` (pixel clicks need the vision backend). An
///   `ax_press` on an element without the press action is `Unsupported`
///   too; the executor's pixel route ([`super::MacPointer`]) may then click.
///
/// Every posted event carries [`REFLEX_EVENT_TAG`].
///
/// Several copies of one bundle may be installed and running (the
/// fixture is built by more than one package, with one bundle id and one
/// URL scheme). [`MacInput::pin_bundle`] and [`MacInput::pin_process`] tie
/// an app to one copy: every lookup, launch, URL open, keyboard check and
/// quit then concerns that copy only, and when it is gone the app is not
/// found; no other copy is ever used instead.
pub struct MacInput {
    bundles: RwLock<HashMap<String, String>>,
    pins: RwLock<HashMap<String, Pin>>,
    calls: Option<Arc<dyn CallHandler>>,
    /// Whether the system calls ([`crate::system::SYSTEM_CALL_NAMES`]) are
    /// carried out here, before the plugged handler.
    system: bool,
    ax: MacAxConfig,
    activation_hook: Option<ActivationHook>,
    activation_timeout: Duration,
    launch_timeout: Duration,
    /// The process rule's answers, by process identity (see [`accepted_cached`]).
    accepted: AcceptedCache,
}

/// Called with the target's pid right before Reflex activates another app.
/// An additional path: activation works without it, through
/// LaunchServices. An embedding app that is the active app may set it and
/// yield on its main thread (macOS 14 cooperative activation), for example
/// with [`yield_activation_to`].
pub type ActivationHook = Arc<dyn Fn(i32) + Send + Sync>;

/// Yields activation to the process `pid` (`NSApplication
/// yieldActivationToApplication:`, macOS 14 and later; nothing on older
/// systems). Call it on the main thread of the active app, from an
/// [`ActivationHook`].
pub fn yield_activation_to(pid: i32, mtm: objc2::MainThreadMarker) {
    let Some(target) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    if app.respondsToSelector(objc2::sel!(yieldActivationToApplication:)) {
        app.yieldActivationToApplication(&target);
    }
}

/// Default wait for an activated app to be frontmost.
pub const DEFAULT_ACTIVATION_TIMEOUT: Duration = Duration::from_secs(2);
/// Default wait for LaunchServices to report a launch.
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);

impl Default for MacInput {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for MacInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacInput")
            .field("calls", &self.calls.is_some())
            .finish_non_exhaustive()
    }
}

impl MacInput {
    /// A sink with the registry preloaded with `fixture` and no call
    /// handler.
    pub fn new() -> Self {
        let mut bundles = HashMap::new();
        bundles.insert("fixture".to_owned(), "dev.reflex.fixture".to_owned());
        MacInput {
            bundles: RwLock::new(bundles),
            pins: RwLock::new(HashMap::new()),
            accepted: AcceptedCache::default(),
            calls: None,
            system: true,
            ax: MacAxConfig::default(),
            activation_hook: None,
            activation_timeout: DEFAULT_ACTIVATION_TIMEOUT,
            launch_timeout: DEFAULT_LAUNCH_TIMEOUT,
        }
    }

    /// Sets the hook called before Reflex activates an app (see
    /// [`ActivationHook`]).
    pub fn with_activation_hook(mut self, hook: ActivationHook) -> Self {
        self.activation_hook = Some(hook);
        self
    }

    /// How long an activated app has to become frontmost (default 2 s),
    /// and how long a launch has to be reported and come forward (default
    /// 15 s).
    pub fn with_timeouts(mut self, activation: Duration, launch: Duration) -> Self {
        self.activation_timeout = activation;
        self.launch_timeout = launch;
        self
    }

    /// Uses the same tree limits and timeout as the `MacAx` that feeds the
    /// gate. They must match, or paths would point at different nodes.
    pub fn with_ax_config(mut self, config: MacAxConfig) -> Self {
        self.ax = config;
        self
    }

    /// Turns off the system calls (volume, mute, media keys, lock screen,
    /// screenshot toolbar; [`crate::system`]), which are on by default.
    /// Each is then `Unsupported` unless the plugged handler has it.
    pub fn without_system_calls(mut self) -> Self {
        self.system = false;
        self
    }

    /// Plugs in the handler for `call` actions other than the system
    /// calls.
    pub fn with_calls(mut self, handler: Arc<dyn CallHandler>) -> Self {
        self.calls = Some(handler);
        self
    }

    /// Maps a short app name to a bundle id.
    pub fn register(&self, name: &str, bundle_id: &str) {
        self.bundles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_lowercase(), bundle_id.to_owned());
    }

    /// The bundle id for a short name or bundle id, when known.
    pub fn bundle_id(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if let Some(b) = self
            .bundles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name.to_lowercase())
        {
            return Some(b.clone());
        }
        let looks_like_bundle = name.contains('.')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
        looks_like_bundle.then(|| name.to_owned())
    }

    /// Maps a short app name to a bundle id and the verified location of its
    /// bundle (the catalogue's `.app` folder). From then on:
    ///
    /// - a launch opens that exact folder (`NSWorkspace openApplicationAtURL`
    ///   with its URL), never whatever copy LaunchServices names for the id;
    /// - a running process of the bundle counts as the app only when its
    ///   bundle URL, canonicalised, is that path, or when the process
    ///   itself is one `reflex_ax::process_is_accepted` accepts: it meets
    ///   the requirement built from the verified copy (valid signature, the
    ///   same non-empty Team ID, the same bundle id; a self-updating app
    ///   that runs from its own versioned folder, as Discord does). The
    ///   answer is cached by process identity (pid and start time, so a
    ///   reused pid is checked again); a process whose identity cannot be
    ///   read is refused. The check runs off the caller's thread here and
    ///   in [`Self::warm_copy_checks`]. If any process of the bundle runs from
    ///   another copy (a second copy in Downloads or a build folder, an
    ///   unsigned, ad-hoc or other team's copy, or a translocated copy
    ///   under `/private/var/folders` that fails that check),
    ///   lookups for the app are refused with `ExecError::UnverifiedApp`
    ///   (kind `unverified_app`): it is not activated, reached, quit or
    ///   sent input;
    /// - after a launch, the launched process's bundle path is checked the
    ///   same way before the step can pass;
    /// - URL opens for the app go to that folder (`open -a`).
    ///
    /// `path` is canonicalised here (symlinks resolved). Calling
    /// [`Self::register`] for the same name afterwards keeps the location.
    pub fn register_at(&self, name: &str, bundle_id: &str, path: &Path) {
        self.register(name, bundle_id);
        let path = canonical(path);
        // Answers are kept by verified copy too, so none carries over to a
        // new location; a reload that registers the same one starts no
        // warm-up (every load registers every installed app).
        let new = self.pin(name).verified.as_ref() != Some(&path);
        self.edit_pin(name, |pin| pin.verified = Some(path.clone()));
        if new {
            warm_in_background(self.accepted.clone(), bundle_id.to_owned(), path);
        }
    }

    /// Checks now, off the caller's thread, the signatures of the running
    /// copies of `app` that are not at its verified location, so the first
    /// lookup in a timed step does not pay for it (about 0.5 s per copy).
    /// Call it when the app is first seen or prepared. Reads files only:
    /// nothing is launched, activated or sent. Nothing for an app with no
    /// verified location.
    pub fn warm_copy_checks(&self, app: &str) {
        let (Some(verified), Ok(bundle)) = (self.pin(app).verified, self.bundle_of(app)) else {
            return;
        };
        warm_in_background(self.accepted.clone(), bundle, verified);
    }

    /// The process rule for a process of `app`'s bundle, cached by identity.
    fn accepts(&self, bundle: &str) -> impl Fn(i32, &Path, &Path) -> bool + '_ {
        let bundle = bundle.to_owned();
        move |pid, v, p| process_accepted(&self.accepted, &bundle, pid, v, p)
    }

    /// The verified location of `app`, when one was registered.
    pub fn verified_path(&self, app: &str) -> Option<PathBuf> {
        self.pin(app).verified
    }

    /// Ties `app` to the copy of its bundle at `path` (an `.app` folder):
    /// launches open that copy, URL opens for `app` go to it (`open -a`),
    /// and only processes started from it count as the app.
    ///
    /// For test copies of one bundle (the fixture): other copies are
    /// ignored, not refused. [`Self::register_at`] is the strict form for
    /// a catalogue-verified app; both use the same canonical path, and
    /// when both are set the pinned copy must also be the verified one.
    pub fn pin_bundle(&self, app: &str, path: &Path) {
        let path = canonical(path);
        self.edit_pin(app, |pin| pin.path = Some(path));
    }

    /// Ties `app` to the process `pid`: only that process counts as the
    /// app. When it has quit, the app is not running (`NotFound`); another
    /// instance is never used instead.
    pub fn pin_process(&self, app: &str, pid: i32) {
        self.edit_pin(app, |pin| pin.pid = Some(pid));
    }

    /// Pins the tree reader and this sink to the same process, in one call:
    /// the documented way to tie a run to one instance. Pinning only one of
    /// them lets the reader judge one process while the sink resolves
    /// another; the executor then refuses every delivery (the gated tree's
    /// pid differs from the sink's), but nothing would run.
    pub fn pin_run(&self, reader: &reflex_ax::MacAx, app: &str, pid: i32) {
        reader.pin_process(app, pid);
        self.pin_process(app, pid);
    }

    /// Removes the pins of `app` (`pin_bundle`, `pin_process`); a verified
    /// location stays.
    pub fn unpin(&self, app: &str) {
        self.edit_pin(app, |pin| {
            pin.path = None;
            pin.pid = None;
        });
    }

    fn edit_pin(&self, app: &str, edit: impl FnOnce(&mut Pin)) {
        let mut pins = self.pins.write().unwrap_or_else(|e| e.into_inner());
        edit(pins.entry(app.trim().to_lowercase()).or_default());
    }

    fn pin(&self, app: &str) -> Pin {
        self.pins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&app.trim().to_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    fn bundle_of(&self, app: &str) -> Result<String, ActError> {
        self.bundle_id(app)
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {app:?}")))
    }

    /// The running instances that count as `app`: every instance of its
    /// bundle, narrowed by its pins.
    /// Refused when the app has a verified location and a process of its
    /// bundle runs from another path.
    fn instances(&self, app: &str) -> Result<Vec<Retained<NSRunningApplication>>, ActError> {
        let bundle = self.bundle_of(app)?;
        let pin = self.pin(app);
        let running = self
            .running(&bundle)
            .into_iter()
            .map(|a| (a.processIdentifier(), bundle_path(&a), a))
            .collect();
        counted(&pin, running, &self.accepts(&bundle)).map_err(|NotVerified| unverified(app))
    }

    /// The process ids of every running instance that counts as `app`
    /// (after pins).
    pub fn pids(&self, app: &str) -> Result<Vec<i32>, ActError> {
        Ok(self
            .instances(app)?
            .iter()
            .map(|a| a.processIdentifier())
            .filter(|p| *p > 0)
            .collect())
    }

    /// The process id of the app's first running instance (its pinned one
    /// when pinned).
    pub fn pid(&self, app: &str) -> Result<i32, ActError> {
        self.instances(app)?
            .iter()
            .map(|a| a.processIdentifier())
            .find(|pid| *pid > 0)
            .ok_or_else(|| ActError::NotFound(format!("{app} is not running")))
    }

    /// Whether an instance of the app runs, and if so whether it is hidden
    /// and frontmost, read now through the accessibility server (not
    /// `NSRunningApplication`, whose flags only update on a main run loop).
    /// Reads no window content.
    pub fn app_state(&self, app: &str) -> Result<AppState, ActError> {
        let Some(first) = self.instances(app)?.first().map(|a| a.processIdentifier()) else {
            return Ok(AppState::default());
        };
        let timeout = self.ax.messaging_timeout.as_secs_f32();
        let (hidden, _) = ax::app_flags(first, timeout);
        // The system's view, not the app's own `AXFrontmost`.
        let frontmost = reflex_ax::front_pid().map(|p| p == first);
        Ok(AppState {
            pid: Some(first),
            hidden,
            frontmost,
        })
    }

    /// The process `app` names. With a pin, the one pinned instance (none
    /// is `NotFound`, several are ambiguous). Without one, reflex-ax's
    /// single rule, `MacAx::resolve_pid`: the only instance, or the only
    /// frontmost one; anything else is ambiguous and refused.
    fn resolve(&self, app: &str) -> Result<i32, ActError> {
        let pin = self.pin(app);
        if pin == Pin::default() {
            let bundle = self.bundle_of(app)?;
            return reflex_ax::MacAx::new()
                .resolve_pid(&AppId::from(bundle))
                .map_err(|e| match e {
                    reflex_types::AxError::AppNotFound(_) => {
                        ActError::NotFound(format!("{app} is not running"))
                    }
                    other => ActError::Invalid(other.to_string()),
                });
        }
        match self.pids(app)?.as_slice() {
            [] => Err(ActError::NotFound(format!(
                "the pinned {app} is not running"
            ))),
            [one] => Ok(*one),
            many => Err(ActError::Invalid(format!(
                "ambiguous: {} pinned instances of {app} run; pin one process",
                many.len()
            ))),
        }
    }

    /// The process a delivery to `app` acts on: the one [`Self::resolve`]
    /// names, which must be the process the gated tree was read from when
    /// the engine passed it. Refused when it differs or is ambiguous.
    fn target_pid(&self, app: &str) -> Result<i32, ActError> {
        let resolved = self.resolve(app)?;
        match crate::delivery::expected_pid() {
            Some(judged) if judged != resolved => Err(ActError::NotFound(format!(
                "the {app} process the gate judged (pid {judged}) is not the one {app} names \
                 now (pid {resolved}); not acting on another instance"
            ))),
            _ => Ok(resolved),
        }
    }

    /// The tree to find a node in, and a reader pinned to the process it was
    /// read from: the tree the gate judged during a delivery to this app,
    /// else one read now through `reflex_ax::MacAx` with this sink's limits.
    fn tree_for(&self, app: Option<&AppId>) -> Result<(reflex_ax::MacAx, Rc<AxTree>), ActError> {
        let app = app.ok_or_else(|| ActError::Invalid("no target app given".into()))?;
        let pid = self.target_pid(app.as_str())?;
        let reader = reflex_ax::MacAx::with_config(self.ax);
        reader.pin_process(app.clone(), pid);
        if let Some(tree) = crate::delivery::gated_tree() {
            if &tree.app == app && tree.pid.is_none_or(|p| p == pid) {
                return Ok((reader, tree));
            }
        }
        let tree = reader.snapshot(app).map_err(|e| ax_failure(app, e))?;
        Ok((reader, Rc::new(tree)))
    }

    /// The live element behind the node `find` picks in the target tree,
    /// through `reflex_ax::MacAx::element_at`, which checks the process and
    /// the identity at every level of the path. A refusal is final: no
    /// other way of finding the element is tried.
    fn element(
        &self,
        app: Option<&AppId>,
        find: impl FnOnce(&AxNode) -> Option<Vec<usize>>,
        missing: impl FnOnce() -> String,
    ) -> Result<reflex_ax::MacElement, ActError> {
        let (reader, tree) = self.tree_for(app)?;
        let path = find(&tree.root).ok_or_else(|| ActError::NotFound(missing()))?;
        reader
            .element_at(&tree, &path)
            .map_err(|e| locate_failure(&tree.app, e))
    }

    /// A window or app call ([`crate::system::WINDOW_CALL_NAMES`]) on the
    /// target app's process: the one the gate judged, through a reader
    /// pinned to it, with this sink's accessibility limits.
    fn window_call(
        &self,
        app: Option<&AppId>,
        name: &str,
        args: &BTreeMap<String, String>,
        background: bool,
    ) -> Result<(), ActError> {
        let app = app.ok_or_else(|| ActError::Invalid(format!("{name} needs a target app")))?;
        let pid = self.target_pid(app.as_str())?;
        let reader = reflex_ax::MacAx::with_config(self.ax);
        reader.pin_process(app.clone(), pid);
        let routes = MacWindowRoutes {
            input: self,
            reader,
            background,
        };
        crate::system::WindowCalls::new(routes).call(name, Some(app), args)
    }

    fn by_selector(
        &self,
        app: Option<&AppId>,
        sel: &Selector,
    ) -> Result<reflex_ax::MacElement, ActError> {
        self.element(app, |root| root.find_path(sel), || format!("{sel}"))
    }

    /// Opens `url` in the step's target app: `open -b <bundle id>` when the
    /// app's bundle is known, `open -a <path>` when it is pinned to a copy,
    /// the scheme's default handler otherwise.
    fn open(&self, app: Option<&AppId>, url: &str, background: bool) -> Result<(), ActError> {
        let scheme = url.split_once(':').map(|(s, _)| s).unwrap_or("");
        let scheme_ok = scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if !scheme_ok {
            return Err(ActError::Invalid(format!("not a URL: {url:?}")));
        }
        let mut cmd = Command::new("/usr/bin/open");
        if background {
            cmd.arg("-g");
        }
        // Opened in the target app when it is known (`open -b`, through
        // LaunchServices), so the URL never lands in another handler of
        // its scheme; a pinned copy by its path (`open -a`). An unknown app
        // leaves the choice to the default handler.
        if let Some(app) = app {
            let pin = self.pin(app.as_str());
            if pin.verified.is_some() {
                // A copy from elsewhere must not receive it either.
                self.instances(app.as_str())?;
            }
            if let Some(path) = pin.path.or(pin.verified) {
                cmd.arg("-a").arg(path);
            } else if let Some(bundle) = self.bundle_id(app.as_str()) {
                cmd.arg("-b").arg(bundle);
            }
        }
        // `-u` takes the next argument as a URL, never as a file or option.
        cmd.arg("-u").arg(url);
        run(cmd, || {
            ActError::Unsupported(format!("no app opens {scheme}: URLs"))
        })
    }

    fn running(&self, bundle: &str) -> Vec<Retained<NSRunningApplication>> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle))
            .iter()
            .filter(|a| !a.isTerminated())
            .collect()
    }

    /// Direct launch by bundle id through LaunchServices
    /// (`NSWorkspace openApplicationAtURL:configuration:completionHandler:`),
    /// never by display name and never through Spotlight or the Dock. The
    /// app is located with `URLForApplicationWithBundleIdentifier:`.
    /// `promptsUserIfNeeded` is off, so no system prompt can appear.
    /// A pinned bundle path is opened as is, so the pinned copy starts.
    /// Launches the app and waits for LaunchServices' completion handler
    /// (at most the launch timeout). Its error is returned: a launch that
    /// failed is a failed step, never a silent success. Returns the pid.
    fn open_app(&self, name: &str, activates: bool, hides: bool) -> Result<i32, ActError> {
        let workspace = NSWorkspace::sharedWorkspace();
        let pin = self.pin(name);
        let bundle = self.bundle_of(name)?;
        if pin.verified.is_some() {
            // A copy from elsewhere already running would be reused.
            self.instances(name)?;
        }
        // A pinned copy is started even when a copy at another path runs:
        // without a new instance LaunchServices would reuse that one. The
        // callers only launch when no pinned instance runs.
        let (from, new_instance) = launch_from(&pin, &bundle);
        let url = match &from {
            LaunchFrom::Path(path) => {
                NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
            }
            LaunchFrom::BundleId(bundle) => workspace
                .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
                .ok_or_else(|| ActError::Unsupported(format!("no app with bundle id {bundle}")))?,
        };
        match self.ls_open(&url, activates, hides, new_instance, self.launch_timeout) {
            // The process LaunchServices started (or reused) must come from
            // the verified copy before the step can pass.
            Ok(pid) => {
                let path = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                    .and_then(|a| bundle_path(&a));
                if verified_ok(&pin, pid, path.as_deref(), &self.accepts(&bundle)) {
                    Ok(pid)
                } else {
                    Err(unverified(name))
                }
            }
            Err(None) => Err(ActError::Platform(format!(
                "launching {name}: LaunchServices did not answer within {} ms",
                self.launch_timeout.as_millis()
            ))),
            Err(Some(why)) => Err(ActError::Platform(format!(
                "launching {name} failed: {why}"
            ))),
        }
    }

    /// `NSWorkspace openApplicationAtURL:configuration:completionHandler:`
    /// for the app at `url`, waiting at most `wait` for the completion
    /// handler. `promptsUserIfNeeded` is off, so no system prompt can
    /// appear. Returns the pid LaunchServices names; `Err(Some(why))` for
    /// its error, `Err(None)` when it did not answer in time.
    fn ls_open(
        &self,
        url: &NSURL,
        activates: bool,
        hides: bool,
        new_instance: bool,
        wait: Duration,
    ) -> Result<i32, Option<String>> {
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setActivates(activates);
        config.setHides(hides);
        config.setAddsToRecentItems(false);
        config.setPromptsUserIfNeeded(false);
        config.setCreatesNewApplicationInstance(new_instance);
        let (tx, rx) = std::sync::mpsc::channel::<Result<i32, String>>();
        let tx = std::sync::Mutex::new(Some(tx));
        let handler = block2::RcBlock::new(
            move |app: *mut NSRunningApplication, error: *mut objc2_foundation::NSError| {
                // SAFETY: LaunchServices passes either null or a valid
                // object for each argument, alive for this call.
                let (app, error) = unsafe { (app.as_ref(), error.as_ref()) };
                let result = match (app, error) {
                    (_, Some(e)) => Err(e.localizedDescription().to_string()),
                    (Some(a), None) => Ok(a.processIdentifier()),
                    (None, None) => Err("LaunchServices returned no application".to_owned()),
                };
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(result);
                }
            },
        );
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            url,
            &config,
            Some(&handler),
        );
        match rx.recv_timeout(wait) {
            Ok(r) => r.map_err(Some),
            Err(_) => Err(None),
        }
    }

    /// `launch`: a running app is unhidden and, unless in background mode,
    /// activated and verified frontmost ([`Self::activate_pid`]). Otherwise
    /// a direct launch by bundle id that reports LaunchServices' error, and
    /// outside background mode the new process must become frontmost
    /// within the launch timeout (activation is asserted once more first).
    fn launch(&self, name: &str, background: bool) -> Result<(), ActError> {
        let running = self.instances(name)?;
        if let Some(app) = running.first() {
            app.unhide();
            if !background {
                self.activate_pid(app.processIdentifier())?;
            }
            return Ok(());
        }
        if self.pin(name).pid.is_some() {
            // The pinned process has quit: starting another would switch
            // instance.
            return Err(ActError::NotFound(format!(
                "the pinned {name} process has quit"
            )));
        }
        let pid = self.open_app(name, !background, false)?;
        if background {
            return Ok(());
        }
        if self.wait_front(pid, self.launch_timeout) {
            return Ok(());
        }
        self.activate_pid(pid)
    }

    /// True once the system's frontmost process is `pid`, within `wait`.
    fn wait_front(&self, pid: i32, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if reflex_ax::front_pid() == Some(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Activates the process `pid` and verifies, against the system's
    /// frontmost process (LaunchServices' front application, never the
    /// app's own `AXFrontmost`), that it came forward within the activation
    /// timeout. Works from a host that is not the active app (a terminal
    /// running `reflex run`, a menu bar app):
    ///
    /// 1. when an [`ActivationHook`] is set, the hook (the active app
    ///    yields) and `activateFromApplication:options:`, the cooperative
    ///    form of macOS 14;
    /// 2. LaunchServices: `openApplicationAtURL` on the bundle URL of that
    ///    very process, `activates` on, no new instance, which brings the
    ///    running copy forward (with several copies of one bundle id, the
    ///    URL selects the copy);
    /// 3. only when it is still not in front: the accessibility server
    ///    (`AXRaise` and `AXMain` on its main window, `AXFrontmost` on the
    ///    app).
    ///
    /// An error names the app that stayed in front.
    fn activate_pid(&self, pid: i32) -> Result<(), ActError> {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| ActError::NotFound(format!("process {pid} is not running")))?;
        app.unhide();
        if let Some(hook) = &self.activation_hook {
            hook(pid);
            let me = NSRunningApplication::currentApplication();
            if app.respondsToSelector(objc2::sel!(activateFromApplication:options:)) {
                app.activateFromApplication_options(
                    &me,
                    NSApplicationActivationOptions::ActivateAllWindows,
                );
            }
        }
        if let Some(url) = app.bundleURL() {
            // Its own error or silence is not final: the front is checked.
            let _ = self.ls_open(&url, true, false, false, self.activation_timeout);
        }
        if self.wait_front(pid, self.activation_timeout) {
            return Ok(());
        }
        let timeout = self.ax.messaging_timeout.as_secs_f32();
        if let Ok(element) = Element::application(pid, timeout) {
            element.raise_main_window();
            let _ = element.set_frontmost();
        }
        if self.wait_front(pid, self.activation_timeout) {
            return Ok(());
        }
        let front = reflex_ax::front_pid()
            .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
            .and_then(|a| a.bundleIdentifier())
            .map(|b| b.to_string())
            .unwrap_or_else(|| "an unknown app".to_owned());
        Err(ActError::Platform(format!(
            "process {pid} did not come to the front: {front} stayed there (tried \
             LaunchServices and the accessibility server)"
        )))
    }

    fn quit(&self, name: &str) -> Result<(), ActError> {
        for app in self.instances(name)? {
            // Normal termination: the app may ask to save. Never forced.
            // An app still finishing its launch refuses (`terminate`
            // returns NO): reported at once, never retried here; the
            // engine decides, through its gated path.
            if !app.terminate() && !app.isTerminated() {
                return Err(ActError::Platform(format!(
                    "{name} did not accept the quit (still launching?)"
                )));
            }
        }
        Ok(())
    }

    /// Posts `events` for `app`. Keys (`keys`) always go to the target
    /// process itself (`CGEventPostToPid`), in both modes: a focus change
    /// between the front check and the post cannot hand them to another
    /// app. In drive mode they also leave only while the system's front
    /// process is the target, checked right before every event. Scroll
    /// events in drive mode go to the HID level (they land under the
    /// pointer), with the same front check.
    fn keyboard(
        &self,
        app: Option<&AppId>,
        background: bool,
        keys: bool,
        events: &[ffi::CGEventRef],
    ) -> Result<(), ActError> {
        let app =
            app.ok_or_else(|| ActError::Invalid("keyboard input needs a target app".into()))?;
        // Events go to the judged process itself, never to a fresh lookup
        // by name.
        let pid = self.target_pid(app.as_str())?;
        for &ev in events {
            // The system's front process (never the app's own
            // `AXFrontmost`); unknown counts as another app. The engine
            // re-asserts activation once before the step and again right
            // before keys; the sink never activates on its own.
            if !background && reflex_ax::front_pid() != Some(pid) {
                crate::delivery::report(ExecError::WrongAppInFront(app.clone()));
                return Err(ActError::Invalid(format!(
                    "{app} is not frontmost: refusing to post input another app would receive"
                )));
            }
            // SAFETY: each event is a valid, owned CGEvent created by
            // `Events`, alive until `Events` is dropped by the caller.
            unsafe {
                if background || keys {
                    ffi::CGEventPostToPid(pid, ev);
                } else {
                    ffi::CGEventPost(ffi::kCGHIDEventTap, ev);
                }
            }
        }
        Ok(())
    }
}

/// The accessibility messaging timeout of each call a window placement
/// makes, in seconds.
const PLACE_MESSAGING_TIMEOUT_S: f32 = 1.0;

/// The window routes of one window or app call on macOS: window actions
/// and hiding through a reader pinned to the judged process, the menu
/// item through the tree read for this delivery (`element_at` checks the
/// process and identity at every level), keys through the sink's own
/// keyboard path (posted to that process; in drive mode only while it is
/// in front).
struct MacWindowRoutes<'a> {
    input: &'a MacInput,
    reader: reflex_ax::MacAx,
    background: bool,
}

impl crate::system::WindowRoutes for MacWindowRoutes<'_> {
    fn window(
        &self,
        app: &AppId,
        action: reflex_ax::WindowAction,
        timeout: Duration,
    ) -> Result<reflex_ax::Performed<reflex_ax::WindowState>, reflex_ax::WindowError> {
        self.reader.window_action(app, action, timeout)
    }

    fn hide(
        &self,
        app: &AppId,
        timeout: Duration,
    ) -> Result<reflex_ax::Performed<bool>, reflex_ax::WindowError> {
        self.reader.hide_app(app, true, timeout)
    }

    fn place(
        &self,
        app: &AppId,
        placement: crate::system::Placement,
        timeout: Duration,
    ) -> Result<reflex_ax::Frame, reflex_ax::WindowError> {
        let pid = self
            .reader
            .resolve_pid(app)
            .map_err(reflex_ax::WindowError::Source)?;
        let frames = super::ax::Frames {
            pid,
            timeout_s: PLACE_MESSAGING_TIMEOUT_S,
        };
        crate::system::place_window(&frames, app, placement, timeout)
    }

    fn press_menu_item(&self, app: &AppId, title: &str) -> Result<bool, ActError> {
        let (reader, tree) = self.input.tree_for(Some(app))?;
        let Some(path) = resolve::menu_item_titled(&tree.root, title) else {
            return Ok(false);
        };
        if tree.root.at_path(&path).is_some_and(|n| !n.enabled) {
            return Err(ActError::Platform(format!("{title} is disabled in {app}")));
        }
        let item = reader
            .element_at(&tree, &path)
            .map_err(|e| locate_failure(&tree.app, e))?;
        acted(Some(app), item.press()).map(|_| true)
    }

    fn press_shortcut(&self, app: &AppId, chord: &str) -> Result<(), ActError> {
        let chord: KeyChord = chord
            .parse()
            .map_err(|e| ActError::Invalid(format!("{e}")))?;
        let mut events = Events::new()?;
        events.chord(&chord)?;
        self.input
            .keyboard(Some(app), self.background, true, &events.list)
    }
}

fn run(mut cmd: Command, unsupported: impl FnOnce() -> ActError) -> Result<(), ActError> {
    let out = cmd
        .output()
        .map_err(|e| ActError::Platform(format!("cannot run open: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(unsupported())
    }
}

/// Owned Quartz events from one tagged private event source, released on
/// drop.
struct Events {
    source: ffi::CGEventSourceRef,
    list: Vec<ffi::CGEventRef>,
}

impl Events {
    fn new() -> Result<Events, ActError> {
        // SAFETY: plain constructor; the result is owned (+1) or null.
        let source = unsafe { ffi::CGEventSourceCreate(ffi::kCGEventSourceStatePrivate) };
        if source.is_null() {
            return Err(ActError::Platform("cannot create an event source".into()));
        }
        // SAFETY: `source` is a valid event source.
        unsafe { ffi::CGEventSourceSetUserData(source, REFLEX_EVENT_TAG) };
        Ok(Events {
            source,
            list: Vec::new(),
        })
    }

    fn push(&mut self, ev: ffi::CGEventRef) -> Result<ffi::CGEventRef, ActError> {
        if ev.is_null() {
            return Err(ActError::Platform("cannot create an event".into()));
        }
        // SAFETY: `ev` is a valid event just created; the field is a
        // documented integer field. The tag is set again on the event itself
        // in case the source's user data is not copied.
        unsafe {
            ffi::CGEventSetIntegerValueField(ev, ffi::kCGEventSourceUserData, REFLEX_EVENT_TAG)
        };
        self.list.push(ev);
        Ok(ev)
    }

    fn key(&mut self, code: u16, down: bool, flags: u64, text: &[u16]) -> Result<(), ActError> {
        // SAFETY: `self.source` is valid; the result is owned or null,
        // checked by `push`.
        let ev = self.push(unsafe { ffi::CGEventCreateKeyboardEvent(self.source, code, down) })?;
        // SAFETY: `ev` is valid; `text` points to `text.len()` UTF-16 units
        // that outlive the call (CoreGraphics copies them).
        unsafe {
            ffi::CGEventSetFlags(ev, flags);
            if !text.is_empty() {
                ffi::CGEventKeyboardSetUnicodeString(ev, text.len(), text.as_ptr());
            }
        }
        Ok(())
    }

    fn chord(&mut self, chord: &KeyChord) -> Result<(), ActError> {
        let flags = keys::flags(chord);
        let single = chord.key.chars().count() == 1;
        // Through the user's active layout (read now, cached per layout);
        // the ANSI table only when no layout can be read.
        let layouts = super::layout::current();
        let code = keys::keycode(&chord.key, chord.mods.cmd, layouts.as_deref());
        if code.is_none() && !single {
            return Err(ActError::Invalid(format!("no key code for {chord}")));
        }
        // A shortcut (command or control held) is matched on its key code
        // through the keyboard layout; a Unicode string on that event makes
        // AppKit skip the menu's key equivalent. Plain characters keep the
        // string, so they type the same on every layout.
        let shortcut = chord.mods.cmd || chord.mods.ctrl;
        if shortcut && code.is_none() {
            return Err(ActError::Invalid(format!(
                "no key on the active keyboard layout types the key of {chord}"
            )));
        }
        let text: Vec<u16> = if single && !shortcut {
            chord.key.encode_utf16().collect()
        } else {
            Vec::new()
        };
        let code = code.unwrap_or(0);
        // The modifier keys go down and up around the key, each with the
        // flags held so far. At the HID level the window server takes the
        // modifier state from these events: a flag set on the key's own
        // event alone does not make `cmd+k` a menu shortcut.
        let mods = keys::modifier_keys(chord);
        let mut held = 0;
        for &(mod_code, flag) in &mods {
            held |= flag;
            self.key(mod_code, true, held, &[])?;
        }
        self.key(code, true, flags, &text)?;
        self.key(code, false, flags, &text)?;
        for &(mod_code, flag) in mods.iter().rev() {
            held &= !flag;
            self.key(mod_code, false, held, &[])?;
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), ActError> {
        let mut chunk: Vec<u16> = Vec::new();
        for c in text.chars() {
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            if chunk.len() + units.len() > UNICODE_CHUNK {
                self.key(0, true, 0, &chunk)?;
                self.key(0, false, 0, &chunk)?;
                chunk.clear();
            }
            chunk.extend_from_slice(units);
        }
        if !chunk.is_empty() {
            self.key(0, true, 0, &chunk)?;
            self.key(0, false, 0, &chunk)?;
        }
        Ok(())
    }

    fn scroll(&mut self, direction: Direction, amount: u32) -> Result<(), ActError> {
        let n = i32::try_from(amount).unwrap_or(i32::MAX);
        let (dy, dx) = match direction {
            Direction::Up => (n, 0),
            Direction::Down => (-n, 0),
            Direction::Left => (0, n),
            Direction::Right => (0, -n),
        };
        // SAFETY: `self.source` is valid; this is the non-variadic form.
        let ev = unsafe {
            ffi::CGEventCreateScrollWheelEvent2(
                self.source,
                ffi::kCGScrollEventUnitLine,
                2,
                dy,
                dx,
                0,
            )
        };
        self.push(ev).map(|_| ())
    }
}

impl Events {
    /// A pointer move to `point`, then a left button down and up there.
    fn click(&mut self, point: ffi::CGPoint) -> Result<(), ActError> {
        for kind in [
            ffi::kCGEventMouseMoved,
            ffi::kCGEventLeftMouseDown,
            ffi::kCGEventLeftMouseUp,
        ] {
            // SAFETY: `self.source` is valid; the result is owned or null,
            // checked by `push`.
            let ev = self.push(unsafe {
                ffi::CGEventCreateMouseEvent(self.source, kind, point, ffi::kCGMouseButtonLeft)
            })?;
            if kind != ffi::kCGEventMouseMoved {
                // SAFETY: `ev` is valid; a documented integer field. One
                // click, never a double click.
                unsafe { ffi::CGEventSetIntegerValueField(ev, ffi::kCGMouseEventClickState, 1) };
            }
        }
        Ok(())
    }
}

/// The event type and button number of one gesture event.
fn mouse_kind(
    event: &crate::pixel::PointerEvent,
) -> Option<(ffi::CGEventType, ffi::CGMouseButton)> {
    use crate::pixel::{MouseButton, PointerEvent};
    let button = |b: MouseButton| match b {
        MouseButton::Left => ffi::kCGMouseButtonLeft,
        MouseButton::Right => ffi::kCGMouseButtonRight,
        MouseButton::Middle => ffi::kCGMouseButtonCenter,
    };
    Some(match *event {
        PointerEvent::Move(_) => (ffi::kCGEventMouseMoved, ffi::kCGMouseButtonLeft),
        PointerEvent::Down { button: b, .. } => (
            match b {
                MouseButton::Left => ffi::kCGEventLeftMouseDown,
                MouseButton::Right => ffi::kCGEventRightMouseDown,
                MouseButton::Middle => ffi::kCGEventOtherMouseDown,
            },
            button(b),
        ),
        PointerEvent::Up { button: b, .. } => (
            match b {
                MouseButton::Left => ffi::kCGEventLeftMouseUp,
                MouseButton::Right => ffi::kCGEventRightMouseUp,
                MouseButton::Middle => ffi::kCGEventOtherMouseUp,
            },
            button(b),
        ),
        PointerEvent::Drag { button: b, .. } => (
            match b {
                MouseButton::Left => ffi::kCGEventLeftMouseDragged,
                MouseButton::Right => ffi::kCGEventRightMouseDragged,
                MouseButton::Middle => ffi::kCGEventOtherMouseDragged,
            },
            button(b),
        ),
        PointerEvent::Wait(_) => return None,
    })
}

/// Posts one gesture event at the HID level, tagged with
/// [`REFLEX_EVENT_TAG`]. A button's down and up carry their click count, so
/// a second click reads as a double click. A wait posts nothing. The caller
/// has checked the window under every point; nothing is checked here.
pub(crate) fn post_pointer_event(event: &crate::pixel::PointerEvent) -> Result<(), ActError> {
    use crate::pixel::PointerEvent;
    let Some((kind, button)) = mouse_kind(event) else {
        return Ok(());
    };
    let (at, clicks) = match *event {
        PointerEvent::Down { at, clicks, .. } | PointerEvent::Up { at, clicks, .. } => {
            (at, Some(clicks))
        }
        PointerEvent::Move(at) | PointerEvent::Drag { at, .. } => (at, None),
        PointerEvent::Wait(_) => return Ok(()),
    };
    let mut events = Events::new()?;
    let point = ffi::CGPoint { x: at.x, y: at.y };
    // SAFETY: `events.source` is valid; the result is owned or null,
    // checked by `push`.
    let ev =
        events.push(unsafe { ffi::CGEventCreateMouseEvent(events.source, kind, point, button) })?;
    if let Some(n) = clicks {
        // SAFETY: `ev` is valid; a documented integer field.
        unsafe { ffi::CGEventSetIntegerValueField(ev, ffi::kCGMouseEventClickState, i64::from(n)) };
    }
    // SAFETY: `ev` is a valid, owned CGEvent alive until `events` is dropped.
    unsafe { ffi::CGEventPost(ffi::kCGHIDEventTap, ev) };
    Ok(())
}

/// Posts one left click at `(x, y)` (global points, top-left origin) at the
/// HID level, tagged with [`REFLEX_EVENT_TAG`]. The caller has checked the
/// window under the point; nothing is checked here.
pub(crate) fn post_click(x: f64, y: f64) -> Result<(), ActError> {
    let mut events = Events::new()?;
    events.click(ffi::CGPoint { x, y })?;
    for &ev in &events.list {
        // SAFETY: each event is a valid, owned CGEvent alive until `events`
        // is dropped below.
        unsafe { ffi::CGEventPost(ffi::kCGHIDEventTap, ev) };
    }
    Ok(())
}

impl Drop for Events {
    fn drop(&mut self) {
        // SAFETY: every event and the source are owned (+1) by this value
        // and released exactly once.
        unsafe {
            for &ev in &self.list {
                ffi::CFRelease(ev.cast_const());
            }
            ffi::CFRelease(self.source.cast_const());
        }
    }
}

impl InputSink for MacInput {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        match action {
            StepAction::Call { name, args }
                if self.system && crate::system::SystemCalls::<super::MacSystem>::handles(name) =>
            {
                crate::system::SystemCalls::new(super::MacSystem).call(name, args)
            }
            StepAction::Call { name, args }
                if self.system && crate::system::WindowCalls::<reflex_ax::MacAx>::handles(name) =>
            {
                self.window_call(app, name, args, background)
            }
            StepAction::Call { name, args } if name == crate::system::ELEMENT_SHOW_MENU => {
                let sel = crate::system::show_menu_selector(args)?;
                let el = self.by_selector(app, &sel)?;
                match el.perform("AXShowMenu") {
                    Err(reflex_types::AxError::Platform(m)) if no_press_action(&m) => Err(
                        ActError::Unsupported("the element has no accessibility menu".into()),
                    ),
                    other => acted(app, other),
                }
            }
            StepAction::Call { name, args } => match &self.calls {
                Some(h) => h.call(name, args),
                None => Err(ActError::Unsupported(format!(
                    "no API connection for {name}"
                ))),
            },
            StepAction::Open(url) => self.open(app, url, background),
            StepAction::Launch(name) => self.launch(name, background),
            StepAction::Quit(name) => self.quit(name),
            StepAction::AxPress(sel) => {
                let el = self.by_selector(app, sel)?;
                match el.press() {
                    // The element has no press action: `Unsupported`, so the
                    // executor may try its last fallback (the pixel route).
                    Err(reflex_types::AxError::Platform(m)) if no_press_action(&m) => Err(
                        ActError::Unsupported("the element has no accessibility press".into()),
                    ),
                    other => acted(app, other),
                }
            }
            StepAction::AxFocus(sel) => {
                let el = self.by_selector(app, sel)?;
                acted(app, el.focus())
            }
            StepAction::AxSet { target, value } => {
                let el = self.by_selector(app, target)?;
                // Multi-line only when the platform says `AXTextArea`.
                let role = el.identity().map(|i| i.role);
                let role = acted(app, role)?;
                if let Some(problem) = resolve::control_char_problem(action, Some(&role)) {
                    return Err(ActError::Invalid(problem));
                }
                acted(app, el.set_value(value))
            }
            StepAction::Choose(label) => {
                let item = self.element(
                    app,
                    |root| resolve::choice_path(root, label),
                    || format!("no item {label:?}"),
                )?;
                acted(app, item.press())
            }
            StepAction::Press(chord) => {
                let chord: KeyChord = chord
                    .parse()
                    .map_err(|e| ActError::Invalid(format!("{e}")))?;
                let mut events = Events::new()?;
                events.chord(&chord)?;
                self.keyboard(app, background, true, &events.list)
            }
            StepAction::Type(text) => {
                if let Some(problem) = resolve::control_char_problem(action, None) {
                    return Err(ActError::Invalid(problem));
                }
                let mut events = Events::new()?;
                events.text(text)?;
                self.keyboard(app, background, true, &events.list)
            }
            StepAction::Scroll { direction, amount } => {
                let mut events = Events::new()?;
                events.scroll(*direction, *amount)?;
                self.keyboard(app, background, false, &events.list)
            }
            StepAction::Click(_) => Err(ActError::Unsupported(
                "pixel clicks need the vision backend".into(),
            )),
            // Posted by the engine through the pixel route's pointer only.
            StepAction::PointerClick { .. }
            | StepAction::Drag { .. }
            | StepAction::Stroke { .. } => Err(ActError::Unsupported(
                "pointer gestures go through the pixel route".into(),
            )),
        }
    }
}

/// PREPARE on macOS. The hidden launch is
/// `NSWorkspace openApplicationAtURL:configuration:completionHandler:` with
/// an `NSWorkspaceOpenConfiguration` where `activates = NO` (the frontmost
/// app keeps focus), `hides = YES` (no window shows), `addsToRecentItems =
/// NO`, `promptsUserIfNeeded = NO` and `createsNewApplicationInstance =
/// NO` (yes when the app is pinned to a bundle path: that copy is the one
/// launched, even while a copy at another path runs). Verified live on the
/// native fixture: the launch returns in a few milliseconds and the
/// process appears; whether it stays hidden could not be checked, because
/// the fixture activates itself when it finishes launching.
impl AppControl for MacInput {
    fn is_running(&self, app: &AppId) -> Result<bool, ActError> {
        Ok(!self.instances(app.as_str())?.is_empty())
    }

    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        self.open_app(app.as_str(), false, true).map(|_| ())
    }

    fn activate(&self, app: &AppId) -> Result<(), ActError> {
        let pid = self.target_pid(app.as_str())?;
        self.activate_pid(pid)
    }

    fn has_main_window(&self, app: &AppId) -> Result<Option<bool>, ActError> {
        let Some(pid) = self.pids(app.as_str())?.first().copied() else {
            return Ok(Some(false));
        };
        Ok(ax::has_main_window(
            pid,
            self.ax.messaging_timeout.as_secs_f32(),
        ))
    }

    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        MacInput::quit(self, app.as_str())
    }

    fn bundle_id(&self, app: &AppId) -> Option<String> {
        MacInput::bundle_id(self, app.as_str())
    }

    fn processes(&self, app: &AppId) -> Option<Vec<crate::AppProcess>> {
        let instances = self.instances(app.as_str()).ok()?;
        Some(
            instances
                .iter()
                .map(|a| crate::AppProcess {
                    pid: a.processIdentifier(),
                    launched_unix_ms: a.launchDate().and_then(|d| {
                        let secs = d.timeIntervalSince1970();
                        (secs.is_finite() && secs > 0.0).then_some((secs * 1000.0) as u64)
                    }),
                    active: a.isActive(),
                    hidden: Some(a.isHidden()),
                })
                .collect(),
        )
    }

    fn quit_process(&self, app: &AppId, pid: i32) -> Result<(), ActError> {
        let instance = self
            .instances(app.as_str())?
            .into_iter()
            .find(|a| a.processIdentifier() == pid)
            .ok_or_else(|| ActError::NotFound(format!("{app} process {pid} is not running")))?;
        if !instance.terminate() && !instance.isTerminated() {
            return Err(ActError::Platform(format!(
                "{app} did not accept the quit (still launching?)"
            )));
        }
        Ok(())
    }

    fn pid(&self, app: &AppId) -> Option<Result<Option<i32>, ActError>> {
        Some(match self.resolve(app.as_str()) {
            Ok(pid) => Ok(Some(pid)),
            Err(ActError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        })
    }
}

/// An accessibility failure of the sink: reported precisely to the engine
/// (an ambiguous app is [`reflex_types::AxError::Ambiguous`], not a
/// string), returned as the `ActError` the sink trait carries.
fn ax_failure(app: &AppId, e: reflex_types::AxError) -> ActError {
    use reflex_types::AxError;
    crate::delivery::report(ExecError::Ax(e.clone()));
    match e {
        AxError::NotTrusted => ActError::Platform("accessibility permission is not granted".into()),
        AxError::AppNotFound(_) => ActError::NotFound(format!("{app} is not running")),
        AxError::Ambiguous { instances, .. } => ActError::Invalid(format!(
            "ambiguous: {instances} instances of {app} run; pin one process"
        )),
        AxError::Platform(m) => ActError::Platform(m),
        #[allow(unreachable_patterns)]
        other => ActError::Platform(other.to_string()),
    }
}

/// True for the accessibility layer's message for an element without the
/// action (`kAXErrorActionUnsupported`): `reflex_ax` reports it as a
/// platform error that carries the code.
fn no_press_action(message: &str) -> bool {
    message.contains(&format!("error {} ", ffi::kAXErrorActionUnsupported))
}

/// The result of acting on a located element, as the sink returns it.
fn acted<T>(app: Option<&AppId>, r: Result<T, reflex_types::AxError>) -> Result<T, ActError> {
    let fallback = AppId::from("the app");
    r.map_err(|e| ax_failure(app.unwrap_or(&fallback), e))
}

/// A refusal of `MacAx::element_at`, reported to the engine as its own
/// [`ExecError::Unlocated`] kind and returned as `NotFound`.
fn locate_failure(app: &AppId, e: reflex_ax::LocateError) -> ActError {
    use reflex_ax::{LocateError, Refusal};
    let unlocated = match e {
        LocateError::Source(e) => return ax_failure(app, e),
        LocateError::ProcessChanged { tree, now } => Unlocated::ProcessChanged { tree, now },
        LocateError::Refused(r) => match r {
            Refusal::BadPath => Unlocated::BadPath,
            Refusal::Changed { depth } => Unlocated::Changed { depth },
            Refusal::Ambiguous { depth, candidates } => Unlocated::Ambiguous { depth, candidates },
            Refusal::Unreadable { depth, .. } => Unlocated::Unreadable { depth },
            Refusal::TooLarge => Unlocated::TooLarge,
            #[allow(unreachable_patterns)]
            _ => Unlocated::BadPath,
        },
    };
    let text = unlocated.to_string();
    crate::delivery::report(ExecError::Unlocated(unlocated));
    ActError::NotFound(text)
}

#[cfg(test)]
mod tests {
    //! The verified-location rules, on plain data: no app is launched or
    //! looked up.
    use super::{counted, launch_from, no_press_action, verified_ok, LaunchFrom, NotVerified, Pin};

    #[test]
    fn only_the_missing_action_code_reads_as_no_press() {
        assert!(no_press_action(
            "accessibility error -25206 reading fixture"
        ));
        assert!(!no_press_action(
            "accessibility error -25205 reading fixture"
        ));
        assert!(!no_press_action("fixture did not answer (error -25204)"));
    }

    /// The exact-path rule only: no other copy is accepted.
    fn none(_: i32, _: &Path, _: &Path) -> bool {
        false
    }
    use std::path::{Path, PathBuf};

    const APPS: &str = "/Applications/Obsidian.app";
    const DOWNLOADS: &str = "/Users/someone/Downloads/Obsidian.app";
    const TRANSLOCATED: &str = "/private/var/folders/xy/T/AppTranslocation/ABC/d/Obsidian.app";

    fn verified() -> Pin {
        Pin {
            verified: Some(PathBuf::from(APPS)),
            ..Pin::default()
        }
    }

    fn proc(pid: i32, path: &str) -> (i32, Option<PathBuf>, i32) {
        (pid, Some(PathBuf::from(path)), pid)
    }

    #[test]
    fn a_verified_app_is_launched_from_its_path() {
        assert_eq!(
            launch_from(&verified(), "md.obsidian"),
            (LaunchFrom::Path(PathBuf::from(APPS)), false)
        );
    }

    #[test]
    fn without_a_path_the_launch_is_by_bundle_id_as_before() {
        assert_eq!(
            launch_from(&Pin::default(), "md.obsidian"),
            (LaunchFrom::BundleId("md.obsidian".into()), false)
        );
    }

    #[test]
    fn a_pinned_test_copy_is_launched_as_a_new_instance_as_before() {
        let pin = Pin {
            path: Some(PathBuf::from("/tmp/build/Fixture-copy")),
            ..Pin::default()
        };
        assert_eq!(
            launch_from(&pin, "dev.reflex.fixture"),
            (
                LaunchFrom::Path(PathBuf::from("/tmp/build/Fixture-copy")),
                true
            )
        );
    }

    #[test]
    fn a_running_copy_from_another_path_is_refused_not_used() {
        let pin = verified();
        assert_eq!(counted(&pin, vec![proc(10, APPS)], &none), Ok(vec![10]));
        assert_eq!(
            counted(&pin, vec![proc(11, DOWNLOADS)], &none),
            Err(NotVerified)
        );
        // Even next to the verified copy: fail closed.
        assert_eq!(
            counted(&pin, vec![proc(10, APPS), proc(11, DOWNLOADS)], &none),
            Err(NotVerified)
        );
        assert_eq!(
            counted(&pin, vec![proc(12, TRANSLOCATED)], &none),
            Err(NotVerified)
        );
        assert_eq!(
            counted(&pin, vec![(13, None, 13)], &none),
            Err(NotVerified),
            "unreadable path"
        );
    }

    #[test]
    fn without_a_path_every_copy_counts_as_before() {
        let all = vec![proc(10, APPS), proc(11, DOWNLOADS)];
        assert_eq!(counted(&Pin::default(), all, &none), Ok(vec![10, 11]));
    }

    #[test]
    fn a_pinned_test_copy_ignores_other_copies_as_before() {
        let pin = Pin {
            path: Some(PathBuf::from(DOWNLOADS)),
            ..Pin::default()
        };
        assert_eq!(
            counted(&pin, vec![proc(10, APPS), proc(11, DOWNLOADS)], &none),
            Ok(vec![11])
        );
    }

    #[test]
    fn a_launched_process_must_come_from_the_verified_copy() {
        let pin = verified();
        assert!(verified_ok(&pin, 1, Some(Path::new(APPS)), &none));
        assert!(!verified_ok(&pin, 1, Some(Path::new(DOWNLOADS)), &none));
        assert!(!verified_ok(&pin, 1, Some(Path::new(TRANSLOCATED)), &none));
        assert!(!verified_ok(&pin, 1, None, &none));
        assert!(verified_ok(
            &Pin::default(),
            1,
            Some(Path::new(DOWNLOADS)),
            &none
        ));
    }

    // ----- Processes accepted by signature (`reflex_ax::process_is_accepted`) -----

    const DISCORD: &str = "/Applications/Discord.app";
    const UPDATED: &str =
        "/Users/someone/Library/Application Support/Discord/app-1.0.9/Discord.app";
    const OTHER_TEAM: &str = "/Users/someone/Downloads/Discord.app";
    const UNSIGNED: &str = "/tmp/build/Discord.app";

    fn discord() -> Pin {
        Pin {
            verified: Some(PathBuf::from(DISCORD)),
            ..Pin::default()
        }
    }

    /// A fake of the signature rule: only the updater's copy is validly
    /// signed by the verified copy's team.
    fn signed(_: i32, verified: &Path, candidate: &Path) -> bool {
        verified == Path::new(DISCORD) && candidate == Path::new(UPDATED)
    }

    #[test]
    fn a_copy_accepted_by_signature_counts() {
        let pin = discord();
        assert_eq!(
            counted(&pin, vec![proc(20, UPDATED)], &signed),
            Ok(vec![20])
        );
        assert_eq!(
            counted(&pin, vec![proc(19, DISCORD), proc(20, UPDATED)], &signed),
            Ok(vec![19, 20])
        );
        assert!(verified_ok(&pin, 20, Some(Path::new(UPDATED)), &signed));
    }

    #[test]
    fn another_teams_copy_is_refused() {
        let pin = discord();
        assert_eq!(
            counted(&pin, vec![proc(21, OTHER_TEAM)], &signed),
            Err(NotVerified)
        );
        assert_eq!(
            counted(&pin, vec![proc(20, UPDATED), proc(21, OTHER_TEAM)], &signed),
            Err(NotVerified),
            "fail closed next to an accepted copy"
        );
        assert!(!verified_ok(&pin, 21, Some(Path::new(OTHER_TEAM)), &signed));
    }

    #[test]
    fn an_unsigned_copy_at_another_path_is_refused() {
        let pin = discord();
        assert_eq!(
            counted(&pin, vec![proc(22, UNSIGNED)], &signed),
            Err(NotVerified)
        );
        assert!(!verified_ok(&pin, 22, Some(Path::new(UNSIGNED)), &signed));
        assert!(!verified_ok(&pin, 23, None, &signed), "unreadable path");
    }

    #[test]
    fn the_exact_path_passes_without_a_signature_check() {
        let pin = discord();
        let never = |_: i32, _: &Path, _: &Path| -> bool { panic!("no check for the exact path") };
        assert_eq!(counted(&pin, vec![proc(19, DISCORD)], &never), Ok(vec![19]));
        assert!(verified_ok(&pin, 19, Some(Path::new(DISCORD)), &never));
    }

    #[test]
    fn the_signature_rule_is_asked_with_the_verified_and_the_candidate_path() {
        let seen = std::cell::RefCell::new(Vec::new());
        let record = |pid: i32, v: &Path, c: &Path| {
            seen.borrow_mut().push((pid, v.to_owned(), c.to_owned()));
            false
        };
        let _ = counted(&discord(), vec![proc(24, OTHER_TEAM)], &record);
        assert_eq!(
            seen.into_inner(),
            vec![(24, PathBuf::from(DISCORD), PathBuf::from(OTHER_TEAM))]
        );
    }

    // ----- The cache, by process identity -----

    use super::{accepted_cached, AcceptedCache};
    use reflex_ax::ProcessIdentity;
    use std::cell::Cell;

    fn id(pid: i32, started_us: u64) -> ProcessIdentity {
        ProcessIdentity { pid, started_us }
    }

    #[test]
    fn a_recycled_pid_with_another_start_time_is_not_trusted_from_the_cache() {
        let cache = AcceptedCache::default();
        let checks = Cell::new(0);
        let v = Path::new(DISCORD);
        // The accepted process 30, started at t=1.
        let first = accepted_cached(
            &cache,
            30,
            v,
            |p| Some(id(p, 1)),
            |_| {
                checks.set(checks.get() + 1);
                true
            },
        );
        assert!(first);
        // Asked again: from the cache.
        assert!(accepted_cached(
            &cache,
            30,
            v,
            |p| Some(id(p, 1)),
            |_| panic!("cached")
        ));
        // Pid 30 now names another process, started at t=2: checked again,
        // and refused by its own check.
        let reused = accepted_cached(
            &cache,
            30,
            v,
            |p| Some(id(p, 2)),
            |got| {
                assert_eq!(got, id(30, 2));
                checks.set(checks.get() + 1);
                false
            },
        );
        assert!(!reused);
        assert_eq!(checks.get(), 2);
    }

    #[test]
    fn an_unreadable_process_identity_is_refused() {
        let cache = AcceptedCache::default();
        let v = Path::new(DISCORD);
        assert!(!accepted_cached(
            &cache,
            31,
            v,
            |_| None,
            |_| panic!("not asked")
        ));
        assert!(cache.answers.lock().unwrap().is_empty(), "nothing cached");
    }

    #[test]
    fn the_exact_path_passes_even_with_an_unreadable_identity() {
        // The process rule (which reads the identity) is never asked for the
        // verified path itself.
        let pin = discord();
        let refuse_all = |_: i32, _: &Path, _: &Path| -> bool { false };
        assert!(verified_ok(&pin, 32, Some(Path::new(DISCORD)), &refuse_all));
        assert_eq!(
            counted(&pin, vec![proc(32, DISCORD)], &refuse_all),
            Ok(vec![32])
        );
    }

    #[test]
    fn the_exact_path_costs_zero_signature_validations() {
        let checks = Cell::new(0);
        let count = |_: i32, _: &Path, _: &Path| -> bool {
            checks.set(checks.get() + 1);
            false
        };
        let pin = discord();
        for pid in 40..50 {
            assert!(verified_ok(&pin, pid, Some(Path::new(DISCORD)), &count));
            assert_eq!(
                counted(&pin, vec![proc(pid, DISCORD)], &count),
                Ok(vec![pid])
            );
        }
        assert_eq!(checks.get(), 0);
        // The rule is asked only for another path.
        let _ = counted(&pin, vec![proc(50, OTHER_TEAM)], &count);
        assert_eq!(checks.get(), 1);
    }

    #[test]
    fn a_process_is_checked_once_however_often_it_is_looked_up() {
        let cache = AcceptedCache::default();
        let checks = Cell::new(0);
        for _ in 0..5 {
            assert!(accepted_cached(
                &cache,
                60,
                Path::new(DISCORD),
                |p| Some(id(p, 7)),
                |_| {
                    checks.set(checks.get() + 1);
                    true
                }
            ));
        }
        assert_eq!(checks.get(), 1);
    }
}
