//! `MacAx`: [`AxSource`] over the macOS Accessibility API.
//!
//! # Thread safety
//!
//! `MacAx` itself holds no accessibility object: only configuration, the
//! short-name registry, process pins and the subscriber lists, each behind a
//! mutex. Every `AXUIElement` a snapshot uses is created, read and released
//! on the calling thread, inside that call.
//!
//! Notifications come from one observer thread per observed app process.
//! That thread creates its own `AXObserver` and application element, runs a
//! `CFRunLoop` holding only that observer's source, and fans each
//! notification out to every live subscriber of the process. A second
//! `subscribe` to an app already observed only adds a sender: no IPC, no
//! thread. A plain `Receiver` from [`AxSource::subscribe`] cannot tell its
//! sender it was dropped, so it is pruned at the next notification; a
//! [`MacSubscription`] from [`MacAx::subscribe_scoped`] removes itself when
//! dropped. Between quarter-second run-loop slices the thread ends when no
//! subscriber is left, and it also ends when the app quits (subscribers then
//! see their channel close). No accessibility object crosses a thread
//! boundary; only [`AxEvent`]s do.
//!
//! Besides the application element, the thread registers value, selected
//! text and title changes on the focused element, and moves that
//! registration when focus moves (and once when a subscriber joins): some
//! apps (Notes) report text edits only to an observer of the element.
//!
//! # Which process
//!
//! An app id resolves to a bundle id, then to one running process, by the
//! single rule in [`MacAx::resolve_pid`]: a pin wins; one instance is that
//! instance; several are an error unless exactly one is frontmost. Which app
//! is frontmost comes from LaunchServices ([`front_pid`]), never from the
//! app's own `AXFrontmost`, which Electron apps set while another app is in
//! front. Every
//! tree carries the process it was read from in [`AxTree::pid`]. A sink
//! acting on what a tree showed must act on `tree.pid` and refuse when its
//! own resolution differs.
//!
//! # Partial trees
//!
//! [`AxTree::partial`] is set when anything was cut or could not be read: the
//! node cap, the depth cap, the time budget, the row cap of a long table,
//! list, outline or grid, a web area with no children (not built yet), or
//! any accessibility error on an attribute, value, children or windows read
//! other than "no value" and "attribute unsupported" (an error on the
//! focused element, the focused window or the system's frontmost app
//! included). [`MacAx::snapshot_with_cuts`] also says where: each [`Cut`]
//! has a path for [`AxNode::at_path`] and a reason.
//!
//! # What the walk reads first
//!
//! The limits stop a walk somewhere, so the order of reading decides what a
//! big app's tree holds: the focused element, its ancestors and its subtree
//! first; then the app's windows and menu bar, the whole menu bar, the
//! focused window's direct children and its toolbars; then everything else,
//! depth first. A table, list, outline or grid gives its first `max_rows`
//! children, plus the row holding the focused element. The tree returned is
//! in document order whatever the order of reading.
//!
//! # What the walk keeps
//!
//! Everything under the application element, in `AXChildren` order, plus any
//! window an app leaves out of `AXChildren`. A menu item's value is its check
//! mark (`AXMenuItemMarkChar`) as `1` or `0`, so a view state such as a
//! ticked menu item can be checked like a check box. Sheets (`Sheet`), dialogs and
//! alerts (`Window` with subrole `Dialog`/`SystemDialog`) and their
//! `StaticText` are kept like any other element, so the text of the dialog
//! enclosing a node can be read from the tree. The one exception is the
//! Apple menu (the first menu of the menu bar): it belongs to the system and
//! lists other apps and recent documents, so only its title is kept.
//!
//! # Secure fields
//!
//! The walk reads each element's role and subrole before anything else. For
//! a secure text field (`AXSecureTextField` as role or subrole) `AXValue` is
//! never requested. The tree is still passed through
//! [`AxNode::scrub_secure`] before it is returned.

use crate::eval::{judge_with, Facts, RunningFacts, Truth};
use crate::frame::{Frame, FrameError, FrameReader, FrameTarget};
use crate::locate::{locate, Cuts, Identity, Refusal};
use crate::menus::{leaves, skips_contents, Keys, RawItem, RawMenu, MAX_DEPTH};
use crate::search::{is_menu, lookup, targets};
use crate::signing::{process_meets, verified_requirement, ProcessIdentity};
use crate::walk::{
    cut_paths, fill_value, node_of, walk, walk_menu, Cut, CutReason, Element, Focus, Limits, Read,
};
use crate::web::{known_native, SetOutcome, WakeSwitch, Waker};
use objc2_app_kit::NSRunningApplication;
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted, AXObserver, AXUIElement, AXValue,
    AXValueType,
};
use objc2_core_foundation::{
    kCFRunLoopDefaultMode, CFArray, CFBoolean, CFNumber, CFRetained, CFRunLoop, CFString, CFType,
};
use objc2_foundation::NSString;
use reflex_types::{
    now_unix_ms, AppId, AxError as RxError, AxEvent, AxEventKind, AxNode, AxSource, AxTree,
    MenuItem, NodeFrame, Predicate, Selector, WindowFlags,
};
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Limits of one snapshot and of every accessibility call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacAxConfig {
    /// Deepest level of the tree read; the application element is level 0.
    /// Elements below it are left out. Default 40.
    pub max_depth: usize,
    /// Most elements read in one snapshot. The walk stops adding elements
    /// once it is reached. Default 3000.
    pub max_nodes: usize,
    /// Longest wait for the app to answer one accessibility call
    /// (`AXUIElementSetMessagingTimeout`), so a hung app cannot hang
    /// Reflex. Default 250 ms.
    pub messaging_timeout: Duration,
    /// Longest time one snapshot may spend walking. Past it the walk adds no
    /// more elements and the tree returned is partial. Default 2 s.
    pub snapshot_budget: Duration,
    /// Most children read from one table, list, outline or grid (Notes'
    /// note list holds thousands of nodes). A row on the way to the focused
    /// element is read even past it. Default 50.
    pub max_rows: usize,
    /// Ask a web-based app (Electron, Chromium) to build its tree: on the
    /// first full snapshot of a process, and when a snapshot comes back
    /// nearly empty, then read again (see [`crate::web`]). Default on.
    pub wake_web_content: bool,
}

impl Default for MacAxConfig {
    fn default() -> Self {
        MacAxConfig {
            max_depth: 40,
            max_nodes: 3000,
            messaging_timeout: Duration::from_millis(250),
            snapshot_budget: Duration::from_secs(2),
            max_rows: 50,
            wake_web_content: true,
        }
    }
}

/// [`AxSource`] over the macOS Accessibility API (`AXUIElement`,
/// `AXObserver`). See the module documentation for thread safety.
///
/// Apps are named by [`AppId`]: either a bundle identifier
/// (`dev.reflex.fixture`) or a short name registered with
/// [`MacAx::register`]. `fixture` is preregistered.
#[derive(Debug)]
pub struct MacAx {
    config: MacAxConfig,
    registry: Mutex<HashMap<String, String>>,
    pinned: Mutex<HashMap<String, libc::pid_t>>,
    /// Verified bundle locations, canonical, by bundle identifier in lower
    /// case (see [`MacAx::register_at`]).
    verified: Mutex<HashMap<String, PathBuf>>,
    /// The code requirement other copies must meet, by verified path
    /// (`None`: the verified copy has no usable team; exact path only).
    requirements: Mutex<HashMap<PathBuf, Option<String>>>,
    /// Whether a running process counts, by process identity (pid and
    /// start time): the signature check runs once per process.
    accepted: Mutex<HashMap<ProcessIdentity, bool>>,
    hubs: Arc<Mutex<HashMap<libc::pid_t, Arc<Hub>>>>,
    threads: Arc<AtomicUsize>,
    /// Processes already asked to build their full tree (see
    /// [`crate::web`]).
    waker: Waker,
}

impl Default for MacAx {
    fn default() -> Self {
        Self::new()
    }
}

impl MacAx {
    /// A source with the default limits.
    pub fn new() -> Self {
        Self::with_config(MacAxConfig::default())
    }

    /// A source with the given limits.
    pub fn with_config(config: MacAxConfig) -> Self {
        let mut registry = HashMap::new();
        registry.insert("fixture".to_owned(), "dev.reflex.fixture".to_owned());
        MacAx {
            config,
            registry: Mutex::new(registry),
            pinned: Mutex::new(HashMap::new()),
            verified: Mutex::new(HashMap::new()),
            requirements: Mutex::new(HashMap::new()),
            accepted: Mutex::new(HashMap::new()),
            hubs: Arc::new(Mutex::new(HashMap::new())),
            threads: Arc::new(AtomicUsize::new(0)),
            waker: Waker::default(),
        }
    }

    /// The limits in use.
    pub fn config(&self) -> MacAxConfig {
        self.config
    }

    /// Maps a short app name (compared without regard to case) to a bundle
    /// identifier. A later call for the same name replaces the earlier one.
    pub fn register(&self, app_id: impl Into<AppId>, bundle_id: &str) {
        self.registry()
            .insert(key(&app_id.into()), bundle_id.to_owned());
    }

    /// Maps a short app name to a bundle identifier, as [`MacAx::register`],
    /// and ties the bundle to one verified copy: the `.app` folder at
    /// `path`. From then on a running process of that bundle counts as the
    /// app only when the bundle it was started from, with symlinks resolved,
    /// is that folder, or when the process itself meets the code requirement
    /// built from the verified copy: Apple-anchored signature, the verified
    /// copy's Team Identifier in the leaf certificate, and the bundle
    /// identifier as signing identifier (see [`crate::process_is_accepted`]
    /// and the rule in `signing.rs`). A self-updating app that runs from a
    /// versioned folder beside its launcher (Discord) counts; an ad-hoc,
    /// unsigned, self-signed or other team's copy does not, and an app with
    /// no team keeps the exact-path rule. The check runs once per process
    /// (pid and start time). Otherwise the rule is the executor's
    /// (`MacInput::register_at` in reflex-act):
    ///
    /// - if any process of the bundle runs from another copy (a second copy
    ///   in Downloads or a build folder, a translocated copy), or from a
    ///   location that cannot be read, the app is not identified: every
    ///   read ([`MacAx::resolve_pid`], snapshots, subscriptions,
    ///   [`MacAx::quick_eval`], [`MacAx::element_at`]) gives
    ///   [`RxError::AppNotFound`], as for an app that cannot be identified,
    ///   and never a tree from the other copy;
    /// - a pinned process ([`MacAx::pin_process`]) must itself come from
    ///   the verified copy; other copies are then ignored, as the pin
    ///   already narrows to one process;
    /// - [`AxSource::frontmost`] does not name the app for a process from
    ///   another copy.
    ///
    /// The location is kept by bundle identifier, so an app id that is the
    /// bundle identifier itself is held to it too. `path` is canonicalised
    /// here; when that fails it is kept as given. A later call replaces the
    /// location. Without one, nothing changes.
    pub fn register_at(&self, app_id: impl Into<AppId>, bundle_id: &str, path: &Path) {
        self.register(app_id, bundle_id);
        lock(&self.verified).insert(bundle_id.trim().to_lowercase(), canonical(path));
        lock(&self.accepted).clear();
        lock(&self.requirements).clear();
    }

    /// Whether process `pid`, running bundle `bid` from `path`, counts as
    /// the app whose verified copy is at `verified` (the rule of
    /// [`MacAx::register_at`]); cached per process (pid and start time).
    fn accepts(&self, bid: &str, verified: &Path, pid: i32, path: &Path) -> bool {
        if path == verified {
            return true;
        }
        // The process identity: a pid reused by a new process is another
        // key, and a process gone or replaced during the check is refused.
        let Some(key) = ProcessIdentity::of(pid) else {
            return false;
        };
        if let Some(&ok) = lock(&self.accepted).get(&key) {
            return ok;
        }
        let req = lock(&self.requirements).get(verified).cloned();
        let req = req.unwrap_or_else(|| {
            let r = verified_requirement(bid, verified);
            lock(&self.requirements).insert(verified.to_path_buf(), r.clone());
            r
        });
        let ok = req.is_some_and(|r| process_meets(pid, bid, &r));
        if ProcessIdentity::of(pid) != Some(key) {
            return false;
        }
        lock(&self.accepted).insert(key, ok);
        ok
    }

    /// The verified location registered for `app`'s bundle, if any.
    pub fn verified_path(&self, app: &AppId) -> Option<PathBuf> {
        self.bundle_id(app).and_then(|b| self.verified_for(&b))
    }

    fn verified_for(&self, bundle_id: &str) -> Option<PathBuf> {
        lock(&self.verified)
            .get(&bundle_id.trim().to_lowercase())
            .cloned()
    }

    /// Whether `app` is running: [`Truth::True`] when a process of it runs
    /// (from its verified copy, when one is registered; the pinned process,
    /// when one is pinned), [`Truth::False`] when none does, and
    /// [`Truth::Unknown`] when that cannot be told: the app id names no
    /// bundle, or, with a verified copy, a process runs whose location
    /// cannot be read. Reads only the process list, never a tree.
    ///
    /// The evaluation of a `running(app)` predicate.
    pub fn is_running(&self, app: &AppId) -> Truth {
        let Some(bid) = self.bundle_id(app) else {
            return Truth::Unknown;
        };
        let verified = self.verified_for(&bid);
        let pinned = self.pins().get(&key(app)).copied();
        let procs: Vec<Proc> = match pinned {
            Some(pid) if alive(pid) => vec![(pid, bundle_path_of(pid))],
            Some(_) => Vec::new(),
            None => running_of(&bid, verified.is_some()),
        };
        let accept = |pid: i32, path: &Path| {
            verified
                .as_deref()
                .is_none_or(|v| self.accepts(&bid, v, pid, path))
        };
        running_truth(Some(&procs), verified.is_some().then_some(&accept))
    }

    /// The leaf commands of `app`'s menu bar (see [`crate::menus`] for what
    /// is skipped), read from `AXMenuBar` of the application element
    /// alone: never through the window walk or its node limits, so a large
    /// window tree does not matter. Each element is read in one batched
    /// call with a 100 ms messaging timeout; the whole read stops after
    /// 2 s and returns what it has. An error only when nothing was read.
    /// The app is resolved as for every read ([`MacAx::resolve_pid`],
    /// verified copy included). Titles are never logged.
    pub fn read_menus(&self, app: &AppId) -> Result<Vec<MenuItem>, RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        // SAFETY: Create rule; released by `CFRetained`.
        let root = unsafe { AXUIElement::new_application(pid) };
        let reader = MenuReader::new(Instant::now() + MENU_BUDGET);
        set_timeout(&root, MENU_TIMEOUT);
        let bar = copy_attr(&root, &CFString::from_static_str("AXMenuBar"))
            .map_err(|e| platform(app, e))?
            .and_then(|v| v.downcast::<AXUIElement>().ok())
            .ok_or_else(|| RxError::Platform(format!("{app} has no menu bar")))?;
        let menus = reader.bar(&bar);
        let items = leaves(&menus);
        if items.is_empty() {
            return Err(RxError::Platform(format!(
                "no menu item of {app} could be read"
            )));
        }
        Ok(items)
    }

    /// Number of subscriptions whose receivers were alive at the last
    /// notification. A dropped receiver is pruned at the next notification
    /// from its app.
    pub fn active_subscriptions(&self) -> usize {
        lock(&self.hubs)
            .values()
            .map(|h| lock(&h.state).subs.len())
            .sum()
    }

    /// Number of observer threads running: at most one per observed app
    /// process. A thread ends at the first notification after its last
    /// receiver is dropped, or when the app quits.
    pub fn observer_threads(&self) -> usize {
        self.threads.load(Ordering::SeqCst)
    }

    fn registry(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        lock(&self.registry)
    }

    /// The bundle identifier an app id stands for, if it can stand for one.
    fn bundle_id(&self, app: &AppId) -> Option<String> {
        if let Some(bid) = self.registry().get(&key(app)) {
            return Some(bid.clone());
        }
        // A bundle identifier is reverse-DNS: it always holds a dot.
        app.as_str()
            .contains('.')
            .then(|| app.as_str().trim().to_owned())
    }

    /// The process `app` names: the one rule every reader and sink uses.
    ///
    /// 1. A pinned process ([`MacAx::pin_process`]) wins while it is alive.
    ///    A dead pin is [`RxError::AppNotFound`], never a silent switch.
    /// 2. Otherwise the running instances of the bundle are listed. None is
    ///    `AppNotFound`; exactly one is that one.
    /// 3. Several: the one that is frontmost, when exactly one is (the
    ///    system's frontmost process, see [`AxTree::frontmost`]).
    ///    Otherwise the choice would be arbitrary, so it is an error
    ///    ([`RxError::Ambiguous`]): pin one.
    ///
    /// A sink must act on the `pid` of the tree it was given
    /// ([`AxTree::pid`]) and refuse when its own resolution differs.
    pub fn resolve_pid(&self, app: &AppId) -> Result<i32, RxError> {
        let not_found = || RxError::AppNotFound(app.clone());
        let verified = self.bundle_id(app).and_then(|b| self.verified_for(&b));
        if let Some(pid) = self.pins().get(&key(app)).copied() {
            if !alive(pid) {
                return Err(not_found());
            }
            // A pinned process from another copy is not the app.
            let bid = self.bundle_id(app).unwrap_or_default();
            return match verified {
                Some(v)
                    if !bundle_path_of(pid).is_some_and(|p| self.accepts(&bid, &v, pid, &p)) =>
                {
                    Err(not_found())
                }
                _ => Ok(pid),
            };
        }
        let bid = self.bundle_id(app).ok_or_else(not_found)?;
        let procs = running_of(&bid, verified.is_some());
        let accept = |pid: i32, path: &Path| {
            verified
                .as_deref()
                .is_none_or(|v| self.accepts(&bid, v, pid, path))
        };
        let pids =
            verified_pids(&procs, verified.is_some().then_some(&accept)).ok_or_else(not_found)?;
        let front = front_pid();
        let candidates: Vec<(i32, bool)> = pids
            .into_iter()
            .map(|pid| (pid, front == Some(pid)))
            .collect();
        match choose(&candidates) {
            Choice::One(pid) => Ok(pid),
            Choice::None => Err(not_found()),
            Choice::Ambiguous(n) => Err(RxError::Ambiguous {
                app: app.clone(),
                instances: n,
            }),
        }
    }

    fn pid(&self, app: &AppId) -> Result<libc::pid_t, RxError> {
        self.resolve_pid(app)
    }

    /// Ties an app id to one process. Use it when several instances of a
    /// bundle may run, for example copies of the fixture built in different
    /// target directories: every snapshot and subscription for `app_id` then
    /// reads that process and no other. When it quits, the app is not found.
    pub fn pin_process(&self, app_id: impl Into<AppId>, pid: i32) {
        self.pins().insert(key(&app_id.into()), pid);
    }

    /// Removes a pin set with [`MacAx::pin_process`].
    pub fn unpin_process(&self, app_id: impl Into<AppId>) {
        self.pins().remove(&key(&app_id.into()));
    }

    fn pins(&self) -> std::sync::MutexGuard<'_, HashMap<String, libc::pid_t>> {
        lock(&self.pinned)
    }

    /// The app id for a bundle identifier: the registered short name if
    /// there is one, else the bundle identifier.
    fn app_for_bundle(&self, bid: &str) -> AppId {
        let reg = self.registry();
        let mut names: Vec<&String> = reg
            .iter()
            .filter(|(_, b)| b.eq_ignore_ascii_case(bid))
            .map(|(k, _)| k)
            .collect();
        names.sort();
        names
            .first()
            .map(|n| AppId::from(n.as_str()))
            .unwrap_or_else(|| AppId::from(bid))
    }

    /// A snapshot and the places where it is incomplete.
    ///
    /// [`AxTree::partial`] is true exactly when the list is not empty, and
    /// [`AxTree::cuts`] holds the same paths (without reasons, each once). Each
    /// [`Cut`] gives the path of the affected node in the returned tree
    /// ([`AxNode::at_path`]) and why. A tree is cut when:
    ///
    /// - the node limit is reached with elements left to read
    ///   ([`CutReason::NodeLimit`]);
    /// - a node at the depth limit has children ([`CutReason::DepthLimit`]);
    /// - the time budget runs out with elements left to read
    ///   ([`CutReason::TimeLimit`]);
    /// - a table, list, outline or grid has more than `max_rows` children
    ///   ([`CutReason::RowLimit`]);
    /// - a web area has no children, which in a web view usually means not
    ///   built yet ([`CutReason::EmptyWebArea`]);
    /// - a read fails with an error other than "attribute unsupported" or
    ///   "no value": an element (left out, its parent marked), its children
    ///   list, any of its attributes, its value, the app's window list, or
    ///   the app's focused element or focused window, or the system's
    ///   frontmost app (marked on the root) ([`CutReason::ReadFailed`]).
    ///
    /// The walk reads the focused element and its ancestors first, then the
    /// menu bar and the focused window's toolbars, then the rest (see the
    /// module documentation), so the limits cut the least useful parts.
    ///
    /// The Apple menu's contents are left out by design and are not a cut.
    /// A failure to read the application element itself is an error, not a
    /// partial tree.
    ///
    /// A web-based app is asked to build its tree on the first snapshot of
    /// its process, and a nearly empty tree is read again
    /// ([`MacAxConfig::wake_web_content`]).
    pub fn snapshot_with_cuts(&self, app: &AppId) -> Result<(AxTree, Vec<Cut>), RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        let mut read = || self.read_snapshot(app, pid);
        if !self.config.wake_web_content {
            return read();
        }
        let native = self.bundle_id(app).is_some_and(|b| known_native(&b));
        self.waker
            .read(pid, native, self, &std::thread::sleep, &mut read)
    }

    /// One snapshot of process `pid`, as [`MacAx::snapshot_with_cuts`]
    /// describes it.
    fn read_snapshot(&self, app: &AppId, pid: libc::pid_t) -> Result<(AxTree, Vec<Cut>), RxError> {
        let names = Names::new();
        let timeout = self.timeout_secs();
        let root = MacEl::application(pid, &names, timeout);
        let mut root_cuts = Vec::new();
        let mut note = |what: &str, e: &dyn std::fmt::Display| {
            root_cuts.push(Cut {
                path: Vec::new(),
                reason: CutReason::ReadFailed(format!("{what}: {e}")),
            });
        };
        let focused = match copy_attr(&root.el, &names.focused_element) {
            Ok(v) => v
                .and_then(|v| v.downcast::<AXUIElement>().ok())
                .map(|el| MacEl::new(el, &names, timeout)),
            Err(AXError::APIDisabled) => return Err(RxError::NotTrusted),
            Err(e) => {
                note("AXFocusedUIElement", &AxErr(e));
                None
            }
        };
        let frontmost = match front_pid() {
            Some(front) => front == pid,
            None => {
                note("frontmost app", &"unknown");
                false
            }
        };
        let window = match focused_window(&root.el, &names) {
            Ok(w) => w.map(|w| MacEl::new(w, &names, timeout)),
            Err(e) => {
                note("focused window", &AxErr(e));
                None
            }
        };
        let window_title = match window.as_ref().map(|w| copy_attr(&w.el, &names.title)) {
            None => None,
            Some(Ok(t)) => t.and_then(|t| t.downcast_ref::<CFString>().map(|s| s.to_string())),
            Some(Err(e)) => {
                note("window title", &AxErr(e));
                None
            }
        };
        let limits = Limits {
            max_depth: self.config.max_depth,
            max_nodes: self.config.max_nodes,
            max_rows: self.config.max_rows,
            deadline: Instant::now() + self.config.snapshot_budget,
        };
        let focus = Focus {
            element: focused.as_ref(),
            window: window.as_ref(),
        };
        let (mut root_node, mut cuts) =
            walk(root, focus, limits).map_err(|e| platform(app, e.0))?;
        root_node.scrub_secure();
        root_cuts.append(&mut cuts);
        let tree = AxTree {
            app: app.clone(),
            captured_unix_ms: now_unix_ms(),
            partial: !root_cuts.is_empty(),
            pid: Some(pid),
            frontmost,
            window_title,
            root: root_node,
            cuts: cut_paths(&root_cuts),
        };
        Ok((tree, root_cuts))
    }

    /// A tree holding the first element in the menu bar that `target`
    /// matches, read without a full walk, and the element's path in it;
    /// `None` when the menu bar holds no match (or a limit stopped the read
    /// before one).
    ///
    /// Only the app's direct children and the menu bar are read, depth
    /// first in document order, every item of a menu opened on the way
    /// included. Along the way to the element the tree therefore has the
    /// shape a snapshot has, so the path works with
    /// [`MacAx::element_at`] and [`AxNode::find_path`] gives it, and the
    /// node (role, title, identifier, `enabled`, its check mark as value)
    /// is the one a snapshot holds. Everything else is a cut
    /// ([`CutReason::NotSearched`]), so the tree is partial. `frontmost` and
    /// `window_title` are read as for a snapshot.
    ///
    /// For a selector that names a menu item, this matches a snapshot's
    /// first match when the app's windows hold no element it matches (a
    /// closed menu's items are not in a window's tree).
    pub fn menu_tree(
        &self,
        app: &AppId,
        target: &Selector,
    ) -> Result<Option<(AxTree, Vec<usize>)>, RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        let names = Names::new();
        let timeout = self.timeout_secs();
        let root = MacEl::application(pid, &names, timeout);
        let mut root_cuts = Vec::new();
        let mut note = |what: &str, e: &dyn std::fmt::Display| {
            root_cuts.push(Cut {
                path: Vec::new(),
                reason: CutReason::ReadFailed(format!("{what}: {e}")),
            });
        };
        let frontmost = match front_pid() {
            Some(front) => front == pid,
            None => {
                note("frontmost app", &"unknown");
                false
            }
        };
        let window_title = match window_title(&root.el, &names, timeout) {
            Ok(t) => t,
            Err(e) => {
                note("window title", &AxErr(e));
                None
            }
        };
        let limits = Limits {
            max_depth: self.config.max_depth,
            max_nodes: self.config.max_nodes,
            max_rows: self.config.max_rows,
            deadline: Instant::now() + self.config.snapshot_budget,
        };
        let (mut node, mut cuts, path) =
            walk_menu(root, target, limits).map_err(|e| platform(app, e.0))?;
        let Some(path) = path else {
            return Ok(None);
        };
        node.scrub_secure();
        root_cuts.append(&mut cuts);
        let tree = AxTree {
            app: app.clone(),
            captured_unix_ms: now_unix_ms(),
            partial: !root_cuts.is_empty(),
            pid: Some(pid),
            frontmost,
            window_title,
            root: node,
            cuts: cut_paths(&root_cuts),
        };
        Ok(Some((tree, path)))
    }

    /// Answers a simple predicate from a few targeted reads instead of a
    /// walk, or `None` when the predicate needs the tree.
    ///
    /// Supported: `window.title`, `frontmost(app)`, `running(app)`,
    /// `focused(selector)` without an index, `focused.value` (false for a
    /// secure element, whose value is not requested), `exists(selector)`
    /// without an index, `value(selector)` with an identifier and no index,
    /// and `&&`, `||`, `!` over those. The answer is the same rule
    /// [`crate::judge`] applies to a snapshot.
    ///
    /// `exists(..)` and `value(..)` are answered by a targeted search that
    /// stops once every named element is found, reading the toolbars and
    /// the focused window first and long tables last, and never the menu
    /// bar. A named element not found leaves the answer unknown. Any read
    /// error other than "no value", and any unknown answer, is returned as
    /// an error, so a caller falls back to a snapshot.
    pub fn quick_eval(&self, app: &AppId, predicate: &Predicate) -> Option<Result<bool, RxError>> {
        if !quick_supported(predicate) {
            return None;
        }
        if !self.trusted() {
            return Some(Err(RxError::NotTrusted));
        }
        // `running(..)` is read from the process list, `hidden(..)` and the
        // window flags from the app's own attributes, here and below.
        let running = RunningFacts::ask_about(app, predicate, self);
        let mut needs = Needs::default();
        needs.scan(predicate);
        if !(needs.focus || needs.title || needs.front || !needs.targets.is_empty()) {
            // Only `running(..)`, `hidden(..)` and window flags: no
            // element of `app` is read here, and no tree. The stand-in tree names no app, so it never
            // answers for one; an unknown answer is no verdict.
            let tree = AxTree {
                app: AppId::from(""),
                captured_unix_ms: now_unix_ms(),
                partial: true,
                pid: None,
                frontmost: false,
                window_title: None,
                root: AxNode::new("Application"),
                cuts: vec![Vec::new()],
            };
            let facts = Facts {
                frontmost_read: false,
                title_read: false,
                focus_read: false,
                running: &running,
                window: running.window(app),
            };
            return Some(match judge_with(predicate, &tree, facts) {
                Truth::True => Ok(true),
                Truth::False => Ok(false),
                Truth::Unknown => Err(platform(app, AXError::CannotComplete)),
            });
        }
        let pid = match self.pid(app) {
            Ok(pid) => pid,
            Err(e) => return Some(Err(e)),
        };
        let names = Names::new();
        let root = MacEl::application(pid, &names, self.timeout_secs());
        let mut q = Quick {
            pid,
            app,
            root: &root,
            names: &names,
            timeout: self.timeout_secs(),
            focused: None,
            running: &running,
            limits: Limits {
                max_depth: self.config.max_depth,
                max_nodes: self.config.max_nodes,
                max_rows: self.config.max_rows,
                deadline: Instant::now() + self.config.snapshot_budget,
            },
        };
        Some(q.verdict(predicate).map_err(|e| platform(app, e)))
    }

    /// Like [`AxSource::subscribe`], but the returned handle ends the
    /// subscription when it is dropped: when it was the last one for its
    /// app, the observer thread stops within one run-loop slice (250 ms)
    /// instead of at the app's next notification. A plain `Receiver` cannot
    /// tell its sender that it was dropped; this handle can.
    pub fn subscribe_scoped(&self, app: &AppId) -> Result<MacSubscription, RxError> {
        let (rx, id, hub) = self.attach(app)?;
        Ok(MacSubscription { rx, id, hub })
    }

    /// The live element a snapshot's node stands for, as a handle to act on.
    ///
    /// `tree` is a snapshot this crate produced and `path` a path in it
    /// ([`AxNode::at_path`]). The tree gives the process (its
    /// [`AxTree::pid`]) and the identity expected at every level of the
    /// path. The process must still be the one `tree.app` resolves to
    /// ([`MacAx::resolve_pid`]); otherwise the answer is
    /// [`LocateError::ProcessChanged`].
    ///
    /// The path is not trusted blindly: the walk may have kept fewer
    /// children than the app has (row cap, limits, a failed read), and the
    /// app may have changed since. At every level the live children are
    /// listed as the walk lists them and matched by identity (role,
    /// identifier, title); see [`Refusal`] for the rule and the refusals.
    /// At most `max_nodes` elements are read.
    ///
    /// This is the only way this crate turns a path into an element: act
    /// through the returned [`MacElement`].
    pub fn element_at(&self, tree: &AxTree, path: &[usize]) -> Result<MacElement, LocateError> {
        if !self.trusted() {
            return Err(LocateError::Source(RxError::NotTrusted));
        }
        let now = self.pid(&tree.app).map_err(LocateError::Source)?;
        if tree.pid != Some(now) {
            return Err(LocateError::ProcessChanged {
                tree: tree.pid,
                now,
            });
        }
        let names = Names::new();
        let timeout = self.timeout_secs();
        let root = MacEl::application(now, &names, timeout);
        let found = locate(
            root,
            &tree.root,
            Cuts::of(tree),
            path,
            self.config.max_nodes,
        )
        .map_err(LocateError::Refused)?;
        Ok(MacElement {
            el: found.el,
            app: tree.app.clone(),
            timeout,
        })
    }

    pub(crate) fn timeout_secs(&self) -> f32 {
        self.config.messaging_timeout.as_secs_f32().max(0.001)
    }
}

impl crate::QuickCheck for MacAx {
    fn quick_check(&self, app: &AppId, predicate: &Predicate) -> Option<Result<bool, RxError>> {
        self.quick_eval(app, predicate)
    }

    /// [`MacAx::menu_tree`] for a menu item or menu bar item selector.
    fn target_tree(&self, app: &AppId, target: &Selector) -> Option<Result<AxTree, RxError>> {
        if !is_menu(target) {
            return None;
        }
        Some(match self.menu_tree(app, target) {
            Ok(Some((tree, _))) => Ok(tree),
            Ok(None) => Err(RxError::Platform(format!(
                "no menu item in {app} matches {target}"
            ))),
            Err(e) => Err(e),
        })
    }
}

impl AxSource for MacAx {
    fn trusted(&self) -> bool {
        // SAFETY: `AXIsProcessTrusted` takes no argument and only reads the
        // permission state; it never shows a prompt (unlike
        // `AXIsProcessTrustedWithOptions` with the prompt option).
        unsafe { AXIsProcessTrusted() }
    }

    fn frontmost(&self) -> Result<AppId, RxError> {
        // Only the app's identity is read, never its tree.
        let front = front_pid();
        let bid = front
            .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
            .and_then(|a| a.bundleIdentifier())
            .map(|s| s.to_string())
            .ok_or_else(|| RxError::Platform("no frontmost app with a bundle identifier".into()))?;
        if let (Some(v), Some(pid)) = (self.verified_for(&bid), front) {
            if !bundle_path_of(pid).is_some_and(|p| self.accepts(&bid, &v, pid, &p)) {
                // Not the app: neither the verified copy nor one signed
                // validly by the same team.
                return Err(RxError::Platform(
                    "the frontmost app runs from a copy that is neither the verified one nor \
                     validly signed by the same team (ad-hoc and unsigned copies never count)"
                        .into(),
                ));
            }
        }
        Ok(self.app_for_bundle(&bid))
    }

    fn snapshot(&self, app: &AppId) -> Result<AxTree, RxError> {
        self.snapshot_with_cuts(app).map(|(tree, _)| tree)
    }

    /// [`MacAx::read_menus`].
    fn menus(&self, app: &AppId) -> Result<Vec<MenuItem>, RxError> {
        self.read_menus(app)
    }

    /// [`MacAx::is_running`]: unknown is an error, never an answer.
    fn running(&self, app: &AppId) -> Result<bool, RxError> {
        match self.is_running(app) {
            Truth::True => Ok(true),
            Truth::False => Ok(false),
            Truth::Unknown => Err(RxError::Platform(
                "whether the app is running is not known".into(),
            )),
        }
    }

    /// The app's own `AXHidden` ([`crate::WindowControl::is_hidden`]).
    fn hidden(&self, app: &AppId) -> Result<bool, RxError> {
        crate::WindowControl::is_hidden(self, app).map_err(window_error)
    }

    /// [`MacAx::front_window_flags`].
    fn window_flags(&self, app: &AppId) -> Result<Option<WindowFlags>, RxError> {
        self.front_window_flags(app).map_err(window_error)
    }

    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, RxError> {
        self.attach(app).map(|(rx, ..)| rx)
    }
}

/// A window read error as the source's error: unknown, never an answer.
fn window_error(e: crate::WindowError) -> RxError {
    match e {
        crate::WindowError::Source(e) => e,
        other => RxError::Platform(other.to_string()),
    }
}

impl MacAx {
    /// Adds a subscriber for `app`, starting its observer thread if needed.
    fn attach(&self, app: &AppId) -> Result<(Receiver<AxEvent>, u64, Arc<Hub>), RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        let (tx, rx) = mpsc::channel();
        let id = NEXT_SUB.fetch_add(1, Ordering::Relaxed);
        let sub = Sub {
            id,
            app: app.clone(),
            tx,
        };
        let mut hubs = lock(&self.hubs);
        if let Some(hub) = hubs.get(&pid) {
            let mut st = lock(&hub.state);
            if st.running {
                // The app is already observed: joining costs no IPC.
                st.subs.push(sub);
                st.refocus = true;
                return Ok((rx, id, Arc::clone(hub)));
            }
        }
        let hub = Arc::new(Hub {
            state: Mutex::new(HubState {
                subs: vec![sub],
                running: true,
                refocus: false,
            }),
        });
        hubs.insert(pid, Arc::clone(&hub));
        drop(hubs);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let job = Observe {
            pid,
            app: app.clone(),
            hub: Arc::clone(&hub),
            hubs: Arc::clone(&self.hubs),
            timeout: self.timeout_secs(),
            threads: Arc::clone(&self.threads),
        };
        let started = thread::Builder::new()
            .name(format!("reflex-ax-observer-{app}"))
            .spawn(move || job.run(&ready_tx));
        let result = match started {
            Err(e) => Err(RxError::Platform(format!(
                "cannot start the observer thread: {e}"
            ))),
            Ok(_) => match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok((rx, id, Arc::clone(&hub))),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(RxError::Platform(format!(
                    "the observer for {app} did not start"
                ))),
            },
        };
        if result.is_err() {
            retire(&self.hubs, pid, &hub);
        }
        result
    }
}

/// Source of subscriber ids.
static NEXT_SUB: AtomicU64 = AtomicU64::new(1);

/// A subscription from [`MacAx::subscribe_scoped`]. Dereferences to the
/// event [`Receiver`]. Dropping it removes the subscriber at once; when it
/// was the last one for its app, the observer thread stops within one
/// run-loop slice (250 ms).
#[derive(Debug)]
pub struct MacSubscription {
    rx: Receiver<AxEvent>,
    id: u64,
    hub: Arc<Hub>,
}

impl std::ops::Deref for MacSubscription {
    type Target = Receiver<AxEvent>;

    fn deref(&self) -> &Receiver<AxEvent> {
        &self.rx
    }
}

impl Drop for MacSubscription {
    fn drop(&mut self) {
        lock(&self.hub.state).subs.retain(|s| s.id != self.id);
    }
}

/// Why [`MacAx::element_at`] gave no element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateError {
    /// The source could not be read (not trusted, app not found, ambiguous
    /// instances).
    Source(RxError),
    /// The snapshot was read from another process than the one its app
    /// resolves to now.
    ProcessChanged {
        /// The process the snapshot was read from.
        tree: Option<i32>,
        /// The process the app resolves to now.
        now: i32,
    },
    /// The path could not be matched safely; see [`Refusal`].
    Refused(Refusal),
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocateError::Source(e) => write!(f, "{e}"),
            LocateError::ProcessChanged { tree, now } => write!(
                f,
                "the snapshot was read from process {tree:?}, the app is now process {now}"
            ),
            LocateError::Refused(r) => write!(f, "{r}"),
        }
    }
}

impl std::error::Error for LocateError {}

/// A live accessibility element found by [`MacAx::element_at`].
///
/// Every call messages the app with the reader's messaging timeout. The
/// handle stays valid while the element exists; once the app removes it,
/// calls fail with [`RxError::AppNotFound`] (invalid element) or a platform
/// error. Use it on the thread that created it.
#[derive(Debug)]
pub struct MacElement {
    el: CFRetained<AXUIElement>,
    app: AppId,
    timeout: f32,
}

impl MacElement {
    /// Presses it (`AXPress`).
    pub fn press(&self) -> Result<(), RxError> {
        self.perform("AXPress")
    }

    /// Performs a named accessibility action (`AXPress`, `AXShowMenu`,
    /// `AXConfirm`, `AXIncrement`, ...).
    pub fn perform(&self, action: &str) -> Result<(), RxError> {
        // SAFETY: `el` is a valid element and the action a CFString.
        let err = unsafe { self.el.perform_action(&CFString::from_str(action)) };
        self.check(err)
    }

    /// Gives it keyboard focus (`AXFocused = true`).
    pub fn focus(&self) -> Result<(), RxError> {
        // SAFETY: `el` is valid; `AXFocused` takes a CFBoolean.
        let err = unsafe {
            self.el.set_attribute_value(
                &CFString::from_static_str("AXFocused"),
                CFBoolean::new(true),
            )
        };
        self.check(err)
    }

    /// Sets its value (`AXValue`) to `text`. Writing is allowed on a secure
    /// field; reading its value never is, and nothing here reads it.
    pub fn set_value(&self, text: &str) -> Result<(), RxError> {
        // SAFETY: `el` is valid; `AXValue` of a text element takes a
        // CFString.
        let err = unsafe {
            self.el.set_attribute_value(
                &CFString::from_static_str("AXValue"),
                &CFString::from_str(text),
            )
        };
        self.check(err)
    }

    /// Its identity now: role, identifier, title (read live).
    pub fn identity(&self) -> Result<Identity, RxError> {
        let names = Names::new();
        let el = MacEl::new(self.el.clone(), &names, self.timeout);
        let read = el.read().map_err(|e| platform(&self.app, e.0))?;
        Ok(Identity::of(&node_of(&read)))
    }

    /// Whether it is a secure text field (role or subrole
    /// `AXSecureTextField`). Its value is never read.
    pub fn is_secure(&self) -> Result<bool, RxError> {
        let names = Names::new();
        let el = MacEl::new(self.el.clone(), &names, self.timeout);
        let read = el.read().map_err(|e| platform(&self.app, e.0))?;
        Ok(node_of(&read).secure)
    }

    /// Its frame on screen (`AXPosition`, `AXSize`, one round trip), in
    /// global points from the top-left of the main display. `Ok(None)` when
    /// either attribute is missing. Its value is never read.
    pub fn frame(&self) -> Result<Option<Frame>, RxError> {
        frame_of(&self.el).map_err(|e| platform(&self.app, e))
    }

    fn check(&self, err: AXError) -> Result<(), RxError> {
        if err == AXError::Success {
            Ok(())
        } else {
            Err(platform(&self.app, err))
        }
    }
}

impl WakeSwitch for MacAx {
    /// `AXUIElementSetAttributeValue` on the application element, with the
    /// reader's messaging timeout. Nothing else is sent.
    fn set_true(&self, pid: i32, attr: &'static str) -> SetOutcome {
        // SAFETY: Create rule; released by `CFRetained` at the end of this
        // function.
        let el = unsafe { AXUIElement::new_application(pid) };
        set_timeout(&el, self.timeout_secs());
        // SAFETY: `el` is valid, the attribute name is a CFString and the
        // value a CFBoolean, the type both switches take.
        let err =
            unsafe { el.set_attribute_value(&CFString::from_str(attr), CFBoolean::new(true)) };
        match err {
            AXError::Success => SetOutcome::Set,
            AXError::AttributeUnsupported | AXError::NotImplemented | AXError::IllegalArgument => {
                SetOutcome::Unsupported
            }
            _ => SetOutcome::Failed,
        }
    }
}

impl FrameReader for MacAx {
    /// A path is located as [`MacAx::element_at`] locates it (same process,
    /// identity at every level); the focused element is the application's
    /// `AXFocusedUIElement`, in the process given, if one was. Then
    /// `AXPosition` and `AXSize` in one round trip, with the reader's
    /// messaging timeout.
    fn frame(&self, target: &FrameTarget<'_>) -> Result<Option<Frame>, FrameError> {
        let unreachable = |e: &dyn std::fmt::Display| FrameError::Unreachable(e.to_string());
        let unreadable = |e: RxError| FrameError::Unreadable(e.to_string());
        match target {
            FrameTarget::Path { tree, path } => self
                .element_at(tree, path)
                .map_err(|e| unreachable(&e))?
                .frame()
                .map_err(unreadable),
            FrameTarget::Focused { app, pid } => {
                if !self.trusted() {
                    return Err(unreachable(&RxError::NotTrusted));
                }
                let now = self.pid(app).map_err(|e| unreachable(&e))?;
                if pid.is_some_and(|p| p != now) {
                    return Err(unreachable(&LocateError::ProcessChanged {
                        tree: *pid,
                        now,
                    }));
                }
                let timeout = self.timeout_secs();
                // SAFETY: as in `MacEl::application`: a new element under
                // the Create rule, released by `CFRetained`.
                let root = unsafe { AXUIElement::new_application(now) };
                set_timeout(&root, timeout);
                let el = copy_attr(&root, &CFString::from_static_str("AXFocusedUIElement"))
                    .map_err(|e| unreachable(&AxErr(e)))?
                    .and_then(|v| v.downcast::<AXUIElement>().ok())
                    .ok_or_else(|| {
                        FrameError::Unreachable(format!("{app} has no focused element"))
                    })?;
                set_timeout(&el, timeout);
                frame_of(&el).map_err(|e| unreadable(platform(app, e)))
            }
        }
    }
}

/// `AXPosition` and `AXSize` of `el` in one round trip. `Ok(None)` when
/// either is missing or of another type.
fn frame_of(el: &AXUIElement) -> Result<Option<Frame>, AXError> {
    let names = [
        CFString::from_static_str("AXPosition"),
        CFString::from_static_str("AXSize"),
    ];
    let names = CFArray::from_retained_objects(&names);
    // SAFETY: erasing the element type of an array of CFStrings, as in
    // `Names::new`.
    let names: CFRetained<CFArray> = unsafe { CFRetained::cast_unchecked(names) };
    let values = copy_attrs(el, &names)?;
    if let Some(e) = values.iter().find_map(|v| slot_error(v)) {
        return Err(e);
    }
    Ok(frame_in(values.first(), values.get(1)))
}

/// The frame held by an `AXPosition` and an `AXSize` value, `None` when
/// either is missing or of another type.
fn frame_in(
    position: Option<&CFRetained<CFType>>,
    size: Option<&CFRetained<CFType>>,
) -> Option<Frame> {
    let pair = |v: Option<&CFRetained<CFType>>, kind: AXValueType| -> Option<[f64; 2]> {
        let v = v?.downcast_ref::<AXValue>()?;
        // SAFETY: `v` is a valid AXValue for the duration of the call.
        if unsafe { v.r#type() } != kind {
            return None;
        }
        // A CGPoint and a CGSize are both two CGFloats, which are `f64` on
        // every 64-bit macOS target.
        let mut out = [0f64; 2];
        // SAFETY: the type was checked just above, so the value is a CGPoint
        // or CGSize: two f64 laid out as `[f64; 2]`, written into a live
        // local of that size.
        let ok = unsafe { v.value(kind, NonNull::from(&mut out).cast()) };
        ok.then_some(out)
    };
    let [x, y] = pair(position, AXValueType::CGPoint)?;
    let [w, h] = pair(size, AXValueType::CGSize)?;
    Some(Frame { x, y, w, h })
}

/// Locks a mutex, recovering from a panic in another thread: every state
/// guarded here stays consistent between statements.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Marks a hub stopped, disconnects its subscribers, and removes it from
/// the map if it is still the hub for `pid`.
fn retire(hubs: &Mutex<HashMap<libc::pid_t, Arc<Hub>>>, pid: libc::pid_t, hub: &Arc<Hub>) {
    let mut map = lock(hubs);
    {
        let mut st = lock(&hub.state);
        st.running = false;
        st.subs.clear();
    }
    if map.get(&pid).is_some_and(|h| Arc::ptr_eq(h, hub)) {
        map.remove(&pid);
    }
}

/// Registry and pin key of an app id: trimmed and lowercased.
fn key(app: &AppId) -> String {
    app.as_str().trim().to_lowercase()
}

/// An accessibility error as an [`RxError`].
fn platform(app: &AppId, e: AXError) -> RxError {
    match e {
        AXError::APIDisabled => RxError::NotTrusted,
        AXError::CannotComplete => {
            RxError::Platform(format!("{app} did not answer (error {})", e.0))
        }
        AXError::InvalidUIElement => RxError::AppNotFound(app.clone()),
        other => RxError::Platform(format!("accessibility error {} reading {app}", other.0)),
    }
}

pub(crate) fn set_timeout(el: &AXUIElement, secs: f32) {
    // SAFETY: `el` is a valid element borrowed for the call. The call only
    // stores a per-element timeout in this process and sends nothing.
    unsafe {
        el.set_messaging_timeout(secs);
    }
}

/// One attribute of an element. `Ok(None)` when the element has no such
/// attribute or no value for it.
pub(crate) fn copy_attr(
    el: &AXUIElement,
    name: &CFString,
) -> Result<Option<CFRetained<CFType>>, AXError> {
    let mut out: *const CFType = ptr::null();
    // SAFETY: `out` is a live local pointer the call writes into. On
    // success the value follows the Copy rule (+1 retain), so ownership is
    // taken with `from_raw` exactly once and released by `CFRetained`.
    let err = unsafe { el.copy_attribute_value(name, NonNull::from(&mut out)) };
    match err {
        AXError::Success => {
            Ok(NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) }))
        }
        AXError::NoValue | AXError::AttributeUnsupported => Ok(None),
        other => Err(other),
    }
}

/// Several attributes of an element in one round trip. Slots the element
/// could not answer hold an `AXValue` of error type, which every caller
/// ignores because it downcasts to the type it expects.
pub(crate) fn copy_attrs(
    el: &AXUIElement,
    names: &CFArray,
) -> Result<Vec<CFRetained<CFType>>, AXError> {
    let mut out: *const CFArray = ptr::null();
    // SAFETY: as in `copy_attr`: `out` is a live local, the result follows
    // the Copy rule and is owned once by `CFRetained`. `names` is an array
    // of CFStrings built by `Names`.
    let err = unsafe {
        el.copy_multiple_attribute_values(
            names,
            AXCopyMultipleAttributeOptions(0),
            NonNull::from(&mut out),
        )
    };
    if err != AXError::Success {
        return Err(err);
    }
    let Some(arr) = NonNull::new(out.cast_mut()) else {
        return Ok(Vec::new());
    };
    // SAFETY: owned +1 reference, see above.
    let arr: CFRetained<CFArray> = unsafe { CFRetained::from_raw(arr) };
    // SAFETY: a CFArray returned by the accessibility API holds CF objects,
    // so viewing its elements as `CFType` is valid.
    let arr: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(arr) };
    Ok(arr.to_vec())
}

/// Attribute names, built once per call on the calling thread.
struct Names {
    /// Read for every element, in this order (see the `A_*` indexes).
    common: CFRetained<CFArray>,
    value: CFRetained<CFString>,
    title: CFRetained<CFString>,
    windows: CFRetained<CFString>,
    focused_element: CFRetained<CFString>,
    focused_window: CFRetained<CFString>,
    main_window: CFRetained<CFString>,
    parent: CFRetained<CFString>,
    mark: CFRetained<CFString>,
}

const A_ROLE: usize = 0;
const A_SUBROLE: usize = 1;
const A_TITLE: usize = 2;
const A_DESCRIPTION: usize = 3;
const A_IDENTIFIER: usize = 4;
const A_ENABLED: usize = 5;
const A_SELECTED: usize = 6;
const A_CHILDREN: usize = 7;
const A_POSITION: usize = 8;
const A_SIZE: usize = 9;
/// `AXValue` is deliberately not here: it is requested separately, and only
/// once the element is known not to be secure. `AXPosition` and `AXSize`
/// give the node's transient frame ([`reflex_types::AxNode::frame`]).
const COMMON: [&str; 10] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXIdentifier",
    "AXEnabled",
    "AXSelected",
    "AXChildren",
    "AXPosition",
    "AXSize",
];

impl Names {
    fn new() -> Self {
        let common: Vec<CFRetained<CFString>> = COMMON
            .iter()
            .map(|n| CFString::from_static_str(n))
            .collect();
        let common = CFArray::from_retained_objects(&common);
        // SAFETY: erasing the element type of an array of CFStrings; the
        // accessibility call reads it as an untyped CFArray of CFStrings.
        let common: CFRetained<CFArray> = unsafe { CFRetained::cast_unchecked(common) };
        Names {
            common,
            value: CFString::from_static_str("AXValue"),
            title: CFString::from_static_str("AXTitle"),
            windows: CFString::from_static_str("AXWindows"),
            focused_element: CFString::from_static_str("AXFocusedUIElement"),
            focused_window: CFString::from_static_str("AXFocusedWindow"),
            main_window: CFString::from_static_str("AXMainWindow"),
            parent: CFString::from_static_str("AXParent"),
            mark: CFString::from_static_str("AXMenuItemMarkChar"),
        }
    }
}

fn text(v: Option<&CFRetained<CFType>>) -> Option<String> {
    v.and_then(|v| v.downcast_ref::<CFString>())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

/// The accessibility elements of an array attribute value. Anything that is
/// not an array, and any item that is not an element, is left out.
pub(crate) fn elements(v: Option<&CFRetained<CFType>>) -> Vec<CFRetained<AXUIElement>> {
    let Some(arr) = v.and_then(|v| v.downcast_ref::<CFArray>()) else {
        return Vec::new();
    };
    // SAFETY: a CFArray from the accessibility API holds CF objects, so
    // viewing its items as `CFType` is valid; each is still checked by
    // `downcast`.
    let arr: &CFArray<CFType> = unsafe { &*(arr as *const CFArray).cast() };
    arr.iter()
        .filter_map(|c| c.downcast::<AXUIElement>().ok())
        .collect()
}

pub(crate) fn flag(v: Option<&CFRetained<CFType>>) -> Option<bool> {
    let v = v?;
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool());
    }
    v.downcast_ref::<CFNumber>()
        .and_then(CFNumber::as_i64)
        .map(|n| n != 0)
}

/// A value as text: strings as they are, integral numbers without a
/// fraction, booleans as `1`/`0` for check boxes and radio buttons and
/// `true`/`false` otherwise. Other value types (points, ranges, URLs) are
/// left out.
fn value_text(v: &CFType, role: &str) -> Option<String> {
    if let Some(s) = v.downcast_ref::<CFString>() {
        return Some(s.to_string());
    }
    let toggle = matches!(
        role,
        "CheckBox" | "RadioButton" | "Switch" | "MenuItemCheckbox"
    );
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        let on = b.as_bool();
        return Some(match (toggle, on) {
            (true, true) => "1".into(),
            (true, false) => "0".into(),
            (false, on) => on.to_string(),
        });
    }
    let n = v.downcast_ref::<CFNumber>()?;
    if n.is_float_type() {
        let f = n.as_f64()?;
        if f.fract() == 0.0 && f.abs() < 1e15 {
            // Integral and well inside i64, so the cast is exact.
            return Some(format!("{}", f as i64));
        }
        return Some(f.to_string());
    }
    n.as_i64().map(|i| i.to_string())
}

/// An `AXUIElement` as a walker [`Element`]. Created, used and released on
/// one thread, inside one call.
#[derive(Clone)]
struct MacEl<'a> {
    el: CFRetained<AXUIElement>,
    names: &'a Names,
    timeout: f32,
}

/// An accessibility error code, printable.
#[derive(Debug, Clone, Copy)]
struct AxErr(AXError);

impl std::fmt::Display for AxErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.0 {
            AXError::CannotComplete => "cannot complete (no answer in time)",
            AXError::InvalidUIElement => "invalid element",
            AXError::APIDisabled => "accessibility disabled",
            AXError::Failure => "failure",
            AXError::IllegalArgument => "illegal argument",
            AXError::NotImplemented => "not implemented",
            _ => "error",
        };
        write!(f, "{name} ({})", self.0 .0)
    }
}

impl<'a> MacEl<'a> {
    fn new(el: CFRetained<AXUIElement>, names: &'a Names, timeout: f32) -> Self {
        set_timeout(&el, timeout);
        MacEl { el, names, timeout }
    }

    fn application(pid: libc::pid_t, names: &'a Names, timeout: f32) -> Self {
        // SAFETY: `AXUIElementCreateApplication` returns a new element under
        // the Create rule; `CFRetained` releases it. Any pid is accepted; a
        // dead one only makes later calls fail.
        let el = unsafe { AXUIElement::new_application(pid) };
        MacEl::new(el, names, timeout)
    }

    fn wrap(&self, items: Vec<CFRetained<AXUIElement>>) -> Vec<MacEl<'a>> {
        items
            .into_iter()
            .map(|el| MacEl::new(el, self.names, self.timeout))
            .collect()
    }
}

/// The error an attribute slot of a batched read holds, if it holds one
/// that matters: "attribute unsupported" and "no value" do not.
fn slot_error(v: &CFType) -> Option<AXError> {
    let v = v.downcast_ref::<AXValue>()?;
    // SAFETY: `v` is a valid AXValue for the duration of the call.
    if unsafe { v.r#type() } != AXValueType::AXError {
        return None;
    }
    let mut code = AXError::Success;
    // SAFETY: an AXValue of type AXError holds one AXError (an i32), and
    // `code` is a live local of that type.
    let ok = unsafe { v.value(AXValueType::AXError, NonNull::from(&mut code).cast()) };
    match code {
        _ if !ok => Some(AXError::Failure),
        AXError::NoValue | AXError::AttributeUnsupported | AXError::Success => None,
        e => Some(e),
    }
}

impl<'a> Element for MacEl<'a> {
    type Error = AxErr;

    fn read(&self) -> Result<Read<Self>, AxErr> {
        let attrs = copy_attrs(&self.el, &self.names.common).map_err(AxErr)?;
        let get = |i: usize| attrs.get(i);
        let failed = attrs
            .iter()
            .enumerate()
            // The children slot is reported through `children` below; a
            // frame that could not be read is only absent (see `Read`).
            .filter(|(i, _)| ![A_CHILDREN, A_POSITION, A_SIZE].contains(i))
            .filter_map(|(i, v)| slot_error(v).map(|e| format!("{}: {}", COMMON[i], AxErr(e))))
            .collect();
        let children = match get(A_CHILDREN) {
            Some(v) => match slot_error(v) {
                Some(e) => Err(AxErr(e).to_string()),
                None => Ok(self.wrap(elements(Some(v)))),
            },
            None => Ok(Vec::new()),
        };
        Ok(Read {
            role: text(get(A_ROLE)),
            subrole: text(get(A_SUBROLE)),
            title: text(get(A_TITLE)),
            description: text(get(A_DESCRIPTION)),
            identifier: text(get(A_IDENTIFIER)),
            enabled: flag(get(A_ENABLED)),
            selected: flag(get(A_SELECTED)),
            frame: frame_in(get(A_POSITION), get(A_SIZE))
                .and_then(|f| NodeFrame::from_points(f.x, f.y, f.w, f.h)),
            children,
            failed,
        })
    }

    fn value(&self, role: &str) -> Result<Option<String>, AxErr> {
        if role == "MenuItem" {
            // A menu item's state is its check mark: `1` when it has one
            // (a tick, a dot or a dash), `0` when not, like a check box.
            let mark = copy_attr(&self.el, &self.names.mark).map_err(AxErr)?;
            let on = text(mark.as_ref()).is_some_and(|m| !m.trim().is_empty());
            return Ok(Some(if on { "1" } else { "0" }.to_owned()));
        }
        Ok(copy_attr(&self.el, &self.names.value)
            .map_err(AxErr)?
            .and_then(|v| value_text(&v, role)))
    }

    fn windows(&self) -> Result<Vec<Self>, AxErr> {
        let v = copy_attr(&self.el, &self.names.windows).map_err(AxErr)?;
        Ok(self.wrap(elements(v.as_ref())))
    }

    fn parent(&self) -> Option<Self> {
        let p = copy_attr(&self.el, &self.names.parent).ok()??;
        let p = p.downcast::<AXUIElement>().ok()?;
        Some(MacEl::new(p, self.names, self.timeout))
    }

    fn same(&self, other: &Self) -> bool {
        self.el == other.el
    }
}

/// The app's focused window, else its main window.
fn focused_window(
    app: &AXUIElement,
    names: &Names,
) -> Result<Option<CFRetained<AXUIElement>>, AXError> {
    for attr in [&names.focused_window, &names.main_window] {
        if let Some(win) = copy_attr(app, attr)?.and_then(|v| v.downcast::<AXUIElement>().ok()) {
            return Ok(Some(win));
        }
    }
    Ok(None)
}

/// Title of the app's focused window, else its main window.
fn window_title(app: &AXUIElement, names: &Names, timeout: f32) -> Result<Option<String>, AXError> {
    let Some(win) = focused_window(app, names)? else {
        return Ok(None);
    };
    set_timeout(&win, timeout);
    Ok(copy_attr(&win, &names.title)?
        .and_then(|t| t.downcast_ref::<CFString>().map(|s| s.to_string())))
}

/// A Process Manager process serial number.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    /// Deprecated since macOS 10.9, but still LaunchServices' front
    /// application (what `lsappinfo front` reports).
    fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i16;
    fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut i32) -> i32;
}

/// The process the system has in front, read now from LaunchServices
/// (`GetFrontProcess`, the front application `lsappinfo front` reports), or
/// `None` when it cannot be read. A caller treats `None` as "not frontmost":
/// it is never replaced by a guess.
///
/// This is the one implementation: [`AxTree::frontmost`], the `frontmost`
/// predicate of [`MacAx::quick_eval`], [`MacAx::resolve_pid`] and
/// [`AxSource::frontmost`] all use it, and so should any other crate.
///
/// Not the app's own `AXFrontmost` (Electron apps report true while another
/// app is in front), and not the system-wide `AXFocusedApplication` nor
/// `NSWorkspace.frontmostApplication`: in a long-running process both kept
/// naming the previous front app for seconds after a change, while
/// LaunchServices followed at once. The read messages no app.
///
/// Only a regular app (activation policy `Regular`: one with a Dock icon
/// and menu bar) counts. LaunchServices may name a background agent in
/// front (Universal Control while the pointer is shared, a login item's
/// helper); then `NSWorkspace.frontmostApplication` is asked instead, and
/// taken only when it is a regular app. Neither: `None`.
pub fn front_pid() -> Option<i32> {
    let mut psn = ProcessSerialNumber::default();
    let mut pid: i32 = 0;
    // SAFETY: both functions take valid pointers to plain local values and
    // write only through them.
    let ok = unsafe { GetFrontProcess(&mut psn) == 0 && GetProcessPID(&psn, &mut pid) == 0 };
    let front = (ok && pid > 0).then_some(pid);
    let regular = |pid: i32| {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_none_or(|a| {
            a.activationPolicy() == objc2_app_kit::NSApplicationActivationPolicy::Regular
        })
    };
    match front {
        Some(pid) if regular(pid) => Some(pid),
        _ => objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .filter(|a| {
                a.activationPolicy() == objc2_app_kit::NSApplicationActivationPolicy::Regular
            })
            .map(|a| a.processIdentifier())
            .filter(|p| *p > 0),
    }
}

/// The outcome of choosing among running instances.
#[derive(Debug, PartialEq, Eq)]
enum Choice {
    None,
    One(i32),
    Ambiguous(usize),
}

/// The resolution rule over `(pid, frontmost)` candidates: none, the only
/// one, or the only frontmost one; anything else is ambiguous.
fn choose(candidates: &[(i32, bool)]) -> Choice {
    match candidates {
        [] => Choice::None,
        [(pid, _)] => Choice::One(*pid),
        many => {
            let front: Vec<i32> = many.iter().filter(|c| c.1).map(|c| c.0).collect();
            match front[..] {
                [pid] => Choice::One(pid),
                _ => Choice::Ambiguous(many.len()),
            }
        }
    }
}

/// True when [`MacAx::quick_eval`] can answer the predicate.
fn quick_supported(p: &Predicate) -> bool {
    match p {
        Predicate::WindowTitle { .. }
        | Predicate::Frontmost(_)
        | Predicate::Running(_)
        | Predicate::Hidden(_)
        | Predicate::WindowMinimized
        | Predicate::WindowFullScreen
        | Predicate::FocusedValue { .. } => true,
        Predicate::Focused(sel) => sel.index.is_none(),
        Predicate::Exists(_) | Predicate::Value { .. } => targets(p, &mut Vec::new()),
        Predicate::All(ps) | Predicate::Any(ps) => ps.iter().all(quick_supported),
        Predicate::Not(inner) => quick_supported(inner),
        Predicate::Count { .. } | Predicate::ChildCount { .. } => false,
    }
}

/// One quick evaluation: targeted reads, each done at most once.
struct Quick<'a> {
    pid: libc::pid_t,
    app: &'a AppId,
    root: &'a MacEl<'a>,
    names: &'a Names,
    timeout: f32,
    /// The focused element as a node (value filled unless secure), once read.
    focused: Option<Option<AxNode>>,
    /// Answers to `running(..)`, from the process list.
    running: &'a RunningFacts,
    /// Bounds of a targeted search.
    limits: Limits,
}

impl Quick<'_> {
    fn focused(&mut self) -> Result<Option<&AxNode>, AXError> {
        if self.focused.is_none() {
            let node = match copy_attr(&self.root.el, &self.names.focused_element)?
                .and_then(|v| v.downcast::<AXUIElement>().ok())
            {
                None => None,
                Some(el) => {
                    let el = MacEl::new(el, self.names, self.timeout);
                    let read = el.read().map_err(|e| e.0)?;
                    Some(quick_node(&el, &read).ok_or(AXError::CannotComplete)?)
                }
            };
            self.focused = Some(node);
        }
        Ok(self.focused.as_ref().and_then(Option::as_ref))
    }

    /// The verdict, by the same rule as a snapshot's ([`judge`]): the
    /// facts the predicate needs are read (each once), put in a small
    /// partial tree holding only the focused element, and judged with
    /// those facts marked as read. When that leaves the verdict unknown and
    /// the predicate names elements (`exists(..)`, `value(..)`), they are
    /// searched for ([`search`]) and the matches found join the tree. An
    /// unknown verdict is an error, so the caller falls back to a snapshot.
    fn verdict(&mut self, p: &Predicate) -> Result<bool, AXError> {
        let mut needs = Needs::default();
        needs.scan(p);
        let mut root = AxNode::new("Application");
        if needs.focus {
            if let Some(node) = self.focused()? {
                root.children.push(node.clone());
            }
        }
        let window_title = if needs.title {
            window_title(&self.root.el, self.names, self.timeout)?
        } else {
            None
        };
        let frontmost = needs.front && front_pid().ok_or(AXError::CannotComplete)? == self.pid;
        let mut tree = AxTree {
            app: self.app.clone(),
            captured_unix_ms: now_unix_ms(),
            partial: true,
            pid: Some(self.pid),
            frontmost,
            window_title,
            root,
            // Everything but the focused element is left out.
            cuts: vec![Vec::new()],
        };
        let facts = Facts {
            frontmost_read: needs.front,
            title_read: needs.title,
            focus_read: needs.focus,
            running: self.running,
            window: self.running.window(self.app),
        };
        // Without the named elements first: `frontmost(..) && ..` is
        // decided by a false `frontmost` alone. An element not present
        // decides nothing, so a verdict reached here stands.
        let mut truth = judge_with(p, &tree, facts);
        if truth == Truth::Unknown && !needs.targets.is_empty() {
            tree.root.children.extend(self.search(&needs.targets)?);
            truth = judge_with(p, &tree, facts);
        }
        match truth {
            Truth::True => Ok(true),
            Truth::False => Ok(false),
            Truth::Unknown => Err(AXError::CannotComplete),
        }
    }

    /// The first match of each selector found by a targeted search, or for
    /// a menu item by a read of the menu bar ([`lookup`]), within the
    /// snapshot limits.
    fn search(&self, wanted: &[Selector]) -> Result<Vec<AxNode>, AXError> {
        let focused = copy_attr(&self.root.el, &self.names.focused_element)?
            .and_then(|v| v.downcast::<AXUIElement>().ok())
            .map(|el| MacEl::new(el, self.names, self.timeout));
        let window = focused_window(&self.root.el, self.names)?
            .map(|w| MacEl::new(w, self.names, self.timeout));
        let focus = Focus {
            element: focused.as_ref(),
            window: window.as_ref(),
        };
        let app = || MacEl::application(self.pid, self.names, self.timeout);
        lookup(app, self.root, focus, wanted, self.limits).map_err(|e| e.0)
    }
}

/// The focused element as a node for the quick path, or `None` when any of
/// its own reads failed (an attribute, or the value): no verdict is drawn
/// from partly read data, so the caller falls back to a snapshot, where the
/// failure is a cut. A role or subrole that could not be read would also
/// mark the element secure ([`node_of`]) and hide that the value was
/// withheld, not read.
fn quick_node<E: Element>(el: &E, read: &Read<E>) -> Option<AxNode> {
    if !read.failed.is_empty() {
        return None;
    }
    let mut node = node_of(read);
    node.focused = true;
    if fill_value(el, &mut node).is_some() {
        return None;
    }
    Some(node)
}

/// A running process of a bundle, with the canonical location of the copy
/// it was started from (`None` when that cannot be read or was not asked).
type Proc = (i32, Option<PathBuf>);

/// `path` with symlinks resolved, or as given when that fails.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The canonical bundle location of process `pid`, if it can be read.
fn bundle_path_of(pid: i32) -> Option<PathBuf> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    let path = app.bundleURL()?.path()?.to_string();
    Some(canonical(Path::new(&path)))
}

/// The live processes of bundle `bid`, with their locations when `paths`.
fn running_of(bid: &str, paths: bool) -> Vec<Proc> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bid))
        .iter()
        .filter(|a| !a.isTerminated() && a.processIdentifier() > 0)
        .map(|a| {
            let pid = a.processIdentifier();
            let path = paths
                .then(|| {
                    a.bundleURL()?
                        .path()
                        .map(|p| canonical(Path::new(&p.to_string())))
                })
                .flatten();
            (pid, path)
        })
        .collect()
}

/// Whether the copy a process runs from counts as the app: the verified
/// copy, or one signed by the same team (see [`MacAx::register_at`]).
type Accept<'a> = &'a dyn Fn(i32, &Path) -> bool;

/// The processes that count as the app, or `None` when the app is not
/// identified: with a verified copy (`accept`), every process of the bundle
/// must run from an accepted copy (an unreadable location is not), else
/// none counts. The executor's rule (`counted` in reflex-act).
fn verified_pids(procs: &[Proc], accept: Option<Accept>) -> Option<Vec<i32>> {
    if let Some(ok) = accept {
        if procs
            .iter()
            .any(|(pid, p)| !p.as_deref().is_some_and(|p| ok(*pid, p)))
        {
            return None;
        }
    }
    Some(procs.iter().map(|(pid, _)| *pid).collect())
}

/// `running(app)` over a process list (`None` when it could not be read):
/// true when a process runs from an accepted copy (any process, with no
/// verified copy), unknown when one runs from a location that cannot be
/// read, false otherwise. A process from another copy is not the app.
fn running_truth(procs: Option<&[Proc]>, accept: Option<Accept>) -> Truth {
    let Some(procs) = procs else {
        return Truth::Unknown;
    };
    match accept {
        None => Truth::of(!procs.is_empty()),
        Some(ok)
            if procs
                .iter()
                .any(|(pid, p)| p.as_deref().is_some_and(|p| ok(*pid, p))) =>
        {
            Truth::True
        }
        Some(_) if procs.iter().any(|(_, p)| p.is_none()) => Truth::Unknown,
        Some(_) => Truth::False,
    }
}

/// Per-message timeout for menu reads: a menu answers in well under 1 ms.
const MENU_TIMEOUT: f32 = 0.1;
/// Longest a whole menu bar read may take.
const MENU_BUDGET: Duration = Duration::from_secs(2);
/// Read per menu item, in one call (see the `M_*` indexes).
const MENU_ATTRS: [&str; 7] = [
    "AXTitle",
    "AXEnabled",
    "AXChildren",
    "AXMenuItemCmdChar",
    "AXMenuItemCmdModifiers",
    "AXMenuItemCmdVirtualKey",
    "AXMenuItemCmdGlyph",
];
const M_TITLE: usize = 0;
const M_ENABLED: usize = 1;
const M_CHILDREN: usize = 2;
const M_CHAR: usize = 3;
const M_MODIFIERS: usize = 4;
const M_VKEY: usize = 5;
const M_GLYPH: usize = 6;

/// Reads a menu bar into [`RawItem`]s until its deadline.
struct MenuReader {
    attrs: CFRetained<CFArray>,
    deadline: Instant,
}

impl MenuReader {
    fn new(deadline: Instant) -> Self {
        let names: Vec<CFRetained<CFString>> = MENU_ATTRS
            .iter()
            .map(|n| CFString::from_static_str(n))
            .collect();
        let attrs = CFArray::from_retained_objects(&names);
        // SAFETY: erasing the element type of an array of CFStrings; the
        // accessibility call reads it as an untyped CFArray of CFStrings.
        let attrs: CFRetained<CFArray> = unsafe { CFRetained::cast_unchecked(attrs) };
        MenuReader { attrs, deadline }
    }

    /// One element's menu attributes, `None` past the deadline or when the
    /// read fails.
    fn read(&self, el: &AXUIElement) -> Option<Vec<CFRetained<CFType>>> {
        if Instant::now() >= self.deadline {
            return None;
        }
        set_timeout(el, MENU_TIMEOUT);
        copy_attrs(el, &self.attrs).ok()
    }

    /// The top-level menus. The first (the Apple menu) is listed by title
    /// only: its contents are skipped and not read.
    fn bar(&self, bar: &AXUIElement) -> Vec<RawMenu> {
        set_timeout(bar, MENU_TIMEOUT);
        let tops = match copy_attr(bar, &CFString::from_static_str("AXChildren")) {
            Ok(v) => elements(v.as_ref()),
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        for (i, top) in tops.iter().enumerate() {
            let Some(attrs) = self.read(top) else {
                break;
            };
            let title = text(attrs.get(M_TITLE)).unwrap_or_default();
            let items = match elements(attrs.get(M_CHILDREN)).first() {
                Some(menu) if i > 0 => self.items(menu, 1, &[]),
                _ => Vec::new(),
            };
            out.push((title, items));
        }
        out
    }

    /// The items of the menu `menu`, at `depth` menus from the bar.
    /// `up` holds the menus above `menu`: a submenu that is one of them, or
    /// `menu` itself, is not read again (an element listed below itself,
    /// see `walk::Chain`).
    fn items(&self, menu: &AXUIElement, depth: usize, up: &[&AXUIElement]) -> Vec<RawItem> {
        let Some(attrs) = self.read(menu) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for el in elements(attrs.get(M_CHILDREN)) {
            let Some(a) = self.read(&el) else {
                break;
            };
            let title = text(a.get(M_TITLE));
            let number = |i: usize| {
                a.get(i)
                    .and_then(|v| v.downcast_ref::<CFNumber>())
                    .and_then(CFNumber::as_i64)
            };
            let keys = Keys {
                char: text(a.get(M_CHAR)).and_then(|s| s.chars().next()),
                modifiers: number(M_MODIFIERS),
                virtual_key: number(M_VKEY),
                glyph: number(M_GLYPH),
            };
            let submenu = elements(a.get(M_CHILDREN)).first().map(|sub| {
                let t = title.as_deref().unwrap_or("");
                // Recent documents and services are skipped by
                // `leaves`; not reading them saves time.
                if skips_contents(t) || depth >= MAX_DEPTH {
                    Vec::new()
                } else {
                    let mut path = up.to_vec();
                    path.push(menu);
                    if path.iter().any(|m| *m == &**sub) {
                        Vec::new()
                    } else {
                        self.items(sub, depth + 1, &path)
                    }
                }
            });
            out.push(RawItem {
                title,
                enabled: flag(a.get(M_ENABLED)).unwrap_or(true),
                keys,
                submenu,
            });
        }
        out
    }
}

/// Which facts a quick predicate needs.
#[derive(Debug, Default)]
struct Needs {
    focus: bool,
    title: bool,
    front: bool,
    /// Elements named by `exists(..)` and `value(..)`, searched for.
    targets: Vec<Selector>,
}

impl Needs {
    fn scan(&mut self, p: &Predicate) {
        match p {
            Predicate::Exists(_) | Predicate::Value { .. } => {
                targets(p, &mut self.targets);
            }
            Predicate::Focused(_) | Predicate::FocusedValue { .. } => self.focus = true,
            Predicate::WindowTitle { .. } => self.title = true,
            Predicate::Frontmost(_) => self.front = true,
            // From the source (`RunningFacts`), not the app's elements.
            Predicate::Running(_)
            | Predicate::Hidden(_)
            | Predicate::WindowMinimized
            | Predicate::WindowFullScreen => {}
            Predicate::All(ps) | Predicate::Any(ps) => ps.iter().for_each(|p| self.scan(p)),
            Predicate::Not(inner) => self.scan(inner),
            // Not supported by the quick path (see `quick_supported`).
            Predicate::Count { .. } | Predicate::ChildCount { .. } => {}
        }
    }
}

/// Notifications every subscription registers on the application element.
/// The window and hide notifications let the post-state of a direct window
/// action (`crate::windows::perform`) be read when it happens.
const NOTIFICATIONS: [&str; 18] = [
    "AXFocusedUIElementChanged",
    "AXValueChanged",
    "AXTitleChanged",
    "AXCreated",
    "AXUIElementDestroyed",
    "AXWindowCreated",
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXSelectedChildrenChanged",
    "AXSelectedRowsChanged",
    "AXApplicationActivated",
    "AXApplicationDeactivated",
    "AXRowCountChanged",
    "AXWindowMiniaturized",
    "AXWindowDeminiaturized",
    "AXWindowResized",
    "AXApplicationHidden",
    "AXApplicationShown",
];

/// Notifications registered on the focused element as well, and moved with
/// focus. Some apps (Notes) post value changes of their text views to an
/// observer of the element but not to one of the application.
const FOCUS_NOTIFICATIONS: [&str; 3] =
    ["AXValueChanged", "AXSelectedTextChanged", "AXTitleChanged"];

/// Maps a notification name to an event kind.
fn kind_of(name: &str) -> AxEventKind {
    match name {
        "AXFocusedUIElementChanged" => AxEventKind::FocusChanged,
        "AXValueChanged" => AxEventKind::ValueChanged,
        "AXTitleChanged" => AxEventKind::TitleChanged,
        "AXCreated" | "AXWindowCreated" => AxEventKind::Created,
        "AXUIElementDestroyed" => AxEventKind::Destroyed,
        "AXFocusedWindowChanged"
        | "AXMainWindowChanged"
        | "AXWindowMiniaturized"
        | "AXWindowDeminiaturized"
        | "AXWindowResized" => AxEventKind::WindowChanged,
        "AXSelectedChildrenChanged" | "AXSelectedRowsChanged" => AxEventKind::SelectionChanged,
        "AXApplicationActivated" | "AXApplicationDeactivated" => AxEventKind::AppActivation,
        other => AxEventKind::Other(other.to_owned()),
    }
}

/// The subscribers of one observed app process.
#[derive(Debug)]
struct Hub {
    state: Mutex<HubState>,
}

#[derive(Debug)]
struct HubState {
    /// The subscribers. Pruned when a send fails, or when a scoped
    /// subscription is dropped.
    subs: Vec<Sub>,
    /// False once the observer thread stops or is stopping; a stopped hub
    /// takes no new subscriber.
    running: bool,
    /// Set when a subscriber joins a running observer: the thread re-reads
    /// the focused element at the end of its current run-loop slice, in case
    /// focus moved without a notification.
    refocus: bool,
}

/// One subscriber of a hub.
#[derive(Debug)]
struct Sub {
    id: u64,
    /// The app id it subscribed with (several ids may name one process).
    app: AppId,
    tx: Sender<AxEvent>,
}

/// What an observer thread needs.
struct Observe {
    pid: libc::pid_t,
    app: AppId,
    hub: Arc<Hub>,
    hubs: Arc<Mutex<HashMap<libc::pid_t, Arc<Hub>>>>,
    timeout: f32,
    threads: Arc<AtomicUsize>,
}

/// State the observer callback reaches through `refcon`. Lives on the
/// observer thread's stack, which outlives the observer. Only that thread
/// touches it.
struct Ctx {
    hub: Arc<Hub>,
    stop: Cell<bool>,
    /// The observer, once created.
    observer: RefCell<Option<CFRetained<AXObserver>>>,
    /// The focused element the [`FOCUS_NOTIFICATIONS`] are registered on.
    focus: RefCell<Option<CFRetained<AXUIElement>>>,
    /// Messaging timeout for that element.
    timeout: f32,
}

impl Ctx {
    /// Moves the focus registrations to `element` (or removes them when
    /// `None`). Errors are ignored: an element that refuses them still
    /// reports through the application registrations.
    fn watch(&self, element: Option<CFRetained<AXUIElement>>) {
        let observer = self.observer.borrow();
        let Some(observer) = observer.as_ref() else {
            return;
        };
        let mut focus = self.focus.borrow_mut();
        if let (Some(old), Some(new)) = (focus.as_ref(), element.as_ref()) {
            if old == new {
                return;
            }
        }
        if let Some(old) = focus.take() {
            for name in FOCUS_NOTIFICATIONS {
                // SAFETY: removes a registration made below on the same
                // observer and element; an unknown one is a harmless error.
                unsafe {
                    observer.remove_notification(&old, &CFString::from_static_str(name));
                }
            }
        }
        if let Some(new) = element {
            set_timeout(&new, self.timeout);
            let refcon = ptr::from_ref(self).cast_mut().cast::<c_void>();
            for name in FOCUS_NOTIFICATIONS {
                // SAFETY: `refcon` points to this `Ctx`, which outlives every
                // registration (they are removed before it is dropped).
                unsafe {
                    observer.add_notification(&new, &CFString::from_static_str(name), refcon);
                }
            }
            *focus = Some(new);
        }
    }
}

/// The focused element of an application element, if it can be read.
fn focused_of(app: &AXUIElement) -> Option<CFRetained<AXUIElement>> {
    copy_attr(app, &CFString::from_static_str("AXFocusedUIElement"))
        .ok()??
        .downcast::<AXUIElement>()
        .ok()
}

unsafe extern "C-unwind" fn on_notification(
    _observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let at = Instant::now();
    let at_unix_ms = now_unix_ms();
    // SAFETY: `refcon` is the `Ctx` the observer thread registered with
    // every notification. That thread is the only one running this
    // observer's run loop source, so the callback runs on it, and it
    // releases the observer before the `Ctx`.
    let Some(ctx) = (unsafe { refcon.cast::<Ctx>().as_ref() }) else {
        return;
    };
    // SAFETY: the notification name is a CFString valid for the duration of
    // the callback.
    let kind = kind_of(&unsafe { name.as_ref() }.to_string());
    if kind == AxEventKind::FocusChanged {
        // The element of this notification is the newly focused one.
        // SAFETY: valid for the callback; retaining it keeps it past that.
        let focused = unsafe { CFRetained::retain(element) };
        ctx.watch(Some(focused));
    }
    let mut st = lock(&ctx.hub.state);
    st.subs.retain(|sub| {
        sub.tx
            .send(AxEvent {
                app: sub.app.clone(),
                kind: kind.clone(),
                at,
                at_unix_ms,
            })
            .is_ok()
    });
    if st.subs.is_empty() {
        // Every receiver is gone: stop observing this app.
        st.running = false;
        ctx.stop.set(true);
        if let Some(rl) = CFRunLoop::current() {
            rl.stop();
        }
    }
}

pub(crate) fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 sends nothing; it only checks that the process
    // exists. EPERM means it exists under another user.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

impl Observe {
    fn run(self, ready: &mpsc::SyncSender<Result<(), RxError>>) {
        let ctx = Ctx {
            hub: Arc::clone(&self.hub),
            stop: Cell::new(false),
            observer: RefCell::new(None),
            focus: RefCell::new(None),
            timeout: self.timeout,
        };
        let fail = |e: RxError| {
            let _ = ready.send(Err(e));
        };

        let mut raw: *mut AXObserver = ptr::null_mut();
        // SAFETY: `raw` is a live local the call writes the new observer
        // into; `on_notification` has the required signature.
        let err =
            unsafe { AXObserver::create(self.pid, Some(on_notification), NonNull::from(&mut raw)) };
        let Some(raw) = NonNull::new(raw).filter(|_| err == AXError::Success) else {
            return fail(platform(&self.app, err));
        };
        // SAFETY: `AXObserverCreate` follows the Create rule (+1 retain), so
        // ownership is taken once here and released when `observer` drops.
        let observer: CFRetained<AXObserver> = unsafe { CFRetained::from_raw(raw) };
        // SAFETY: Create rule, released by `CFRetained` on this thread.
        let element = unsafe { AXUIElement::new_application(self.pid) };
        set_timeout(&element, self.timeout);

        let refcon = ptr::from_ref(&ctx).cast_mut().cast::<c_void>();
        let mut added = Vec::new();
        let mut last_err = AXError::Success;
        for name in NOTIFICATIONS {
            let name = CFString::from_static_str(name);
            // SAFETY: `refcon` points to `ctx`, which outlives the
            // observer's registration (see `on_notification`).
            let err = unsafe { observer.add_notification(&element, &name, refcon) };
            if err == AXError::Success {
                added.push(name);
            } else {
                last_err = err;
            }
        }
        if added.is_empty() {
            return fail(platform(&self.app, last_err));
        }
        *ctx.observer.borrow_mut() = Some(observer.clone());
        ctx.watch(focused_of(&element));

        let Some(run_loop) = CFRunLoop::current() else {
            return fail(RxError::Platform(
                "no run loop on the observer thread".into(),
            ));
        };
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        // SAFETY: the observer is valid; its source is retained here.
        let source = unsafe { observer.run_loop_source() };
        run_loop.add_source(Some(&source), mode);
        self.threads.fetch_add(1, Ordering::SeqCst);
        let _ = ready.send(Ok(()));

        // Wait for notifications. Between slices: stop when the app quit, or when no subscriber is
        // left (a scoped subscription was dropped). Nothing reads the tree.
        while !ctx.stop.get() && alive(self.pid) {
            CFRunLoop::run_in_mode(mode, 0.25, false);
            let refocus = {
                let mut st = lock(&self.hub.state);
                if st.subs.is_empty() {
                    st.running = false;
                    break;
                }
                std::mem::take(&mut st.refocus)
            };
            if refocus {
                // One read of the focused element, only when a subscriber
                // joined; this is not a poll.
                ctx.watch(focused_of(&element));
            }
        }
        ctx.watch(None);
        ctx.observer.borrow_mut().take();

        for name in &added {
            // SAFETY: removing a registration made above on the same
            // observer and element.
            unsafe {
                observer.remove_notification(&element, name);
            }
        }
        run_loop.remove_source(Some(&source), mode);
        drop(source);
        drop(observer);
        drop(element);
        // Subscribers still attached (the app quit) see their channel close.
        retire(&self.hubs, self.pid, &self.hub);
        drop(ctx);
        self.threads.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::normalize;

    #[test]
    fn a_verified_location_admits_only_its_own_copy() {
        let v = Path::new("/Applications/Obsidian.app");
        let ours = (10, Some(v.to_path_buf()));
        let other = (11, Some(PathBuf::from("/Users/x/Downloads/Obsidian.app")));
        let unread = (12, None);
        let exact = |_: i32, p: &Path| p == v;
        let exact: Accept = &exact;
        // No location: every process counts, as before.
        assert_eq!(
            verified_pids(&[ours.clone(), other.clone()], None),
            Some(vec![10, 11])
        );
        assert_eq!(
            verified_pids(std::slice::from_ref(&unread), None),
            Some(vec![12])
        );
        // With one: only processes from it; any other copy, or an unread
        // location, and the app is not identified.
        assert_eq!(
            verified_pids(std::slice::from_ref(&ours), Some(exact)),
            Some(vec![10])
        );
        assert_eq!(
            verified_pids(&[ours.clone(), other.clone()], Some(exact)),
            None
        );
        assert_eq!(
            verified_pids(&[ours.clone(), unread.clone()], Some(exact)),
            None
        );
        assert_eq!(
            verified_pids(std::slice::from_ref(&other), Some(exact)),
            None
        );
        assert_eq!(verified_pids(&[], Some(exact)), Some(vec![]));
        // A rule that also accepts the other copy (signed by the same
        // team): both count; an unread location still does not.
        let team = |pid: i32, p: &Path| p == v || pid == 11;
        let team: Accept = &team;
        assert_eq!(
            verified_pids(&[ours.clone(), other.clone()], Some(team)),
            Some(vec![10, 11])
        );
        assert_eq!(
            verified_pids(&[other.clone(), unread.clone()], Some(team)),
            None
        );
    }

    #[test]
    fn running_is_three_valued() {
        use Truth::{False as F, True as T, Unknown as U};
        let v = Path::new("/Applications/Obsidian.app");
        let ours = (10, Some(v.to_path_buf()));
        let other = (11, Some(PathBuf::from("/tmp/Obsidian.app")));
        let unread = (12, None);
        type Case<'a> = (Option<Vec<Proc>>, Option<&'a Path>, Truth);
        let cases: Vec<Case> = vec![
            (None, None, U),
            (None, Some(v), U),
            (Some(vec![]), None, F),
            (Some(vec![other.clone()]), None, T),
            (Some(vec![]), Some(v), F),
            (Some(vec![ours.clone()]), Some(v), T),
            (Some(vec![other.clone(), ours.clone()]), Some(v), T),
            (Some(vec![other.clone()]), Some(v), F),
            (Some(vec![other.clone(), unread.clone()]), Some(v), U),
        ];
        let exact = |_: i32, p: &Path| p == v;
        for (procs, verified, want) in cases {
            let accept = verified.map(|_| &exact as Accept);
            assert_eq!(
                running_truth(procs.as_deref(), accept),
                want,
                "{procs:?} {verified:?}"
            );
        }
        // Another copy signed by the same team runs: true.
        let team = |pid: i32, p: &Path| p == v || pid == 11;
        assert_eq!(
            running_truth(Some(std::slice::from_ref(&other)), Some(&team as Accept)),
            T
        );
    }

    #[test]
    fn the_quick_path_draws_nothing_from_a_partly_read_focus() {
        use crate::fake::{el, Fake};
        let field = |fail_subrole: bool, fail_attr: bool, fail_value: bool| Fake {
            subrole: Some("AXSecureTextField"),
            fail_subrole,
            fail_attr,
            fail_value,
            value: Some("abc"),
            ..el(1, "AXTextField", vec![])
        };
        // Subrole, title or value unread: no node, so a snapshot decides.
        for f in [
            field(true, false, false),
            field(false, true, false),
            Fake {
                subrole: None,
                ..field(false, false, true)
            },
        ] {
            let read = f.read().unwrap();
            assert!(quick_node(&f, &read).is_none(), "{f:?}");
        }
        // Read in full: a known secure field (value never asked), and a
        // plain one with its value.
        let secure = field(false, false, false);
        let node = quick_node(&secure, &secure.read().unwrap()).unwrap();
        assert!(node.secure && node.focused && node.value.is_none());
        let plain = Fake {
            subrole: None,
            ..field(false, false, false)
        };
        let node = quick_node(&plain, &plain.read().unwrap()).unwrap();
        assert_eq!(node.value.as_deref(), Some("abc"));
    }

    #[test]
    fn instances_resolve_to_one_or_are_ambiguous() {
        assert_eq!(choose(&[]), Choice::None);
        assert_eq!(choose(&[(7, false)]), Choice::One(7));
        assert_eq!(choose(&[(7, false), (8, true)]), Choice::One(8));
        assert_eq!(choose(&[(7, false), (8, false)]), Choice::Ambiguous(2));
        assert_eq!(
            choose(&[(7, true), (8, true), (9, false)]),
            Choice::Ambiguous(3)
        );
    }

    #[test]
    fn quick_eval_takes_only_predicates_it_can_answer() {
        for (text, ok) in [
            ("window.title contains Maria", true),
            ("frontmost(fixture) && focused(id=message)", true),
            ("!(focused.value == x) || window.title == Fixture", true),
            ("focused(role=Button, index=1)", false),
            ("exists(id=send)", true),
            (
                "frontmost(calendar) && value(role=RadioButton, id=week-button) == \"1\"",
                true,
            ),
            ("value(role=RadioButton) == \"1\"", false),
            ("exists(id=send, index=1)", false),
            ("window.title contains Maria && list.count > 0", false),
        ] {
            let p: Predicate = text.parse().unwrap();
            assert_eq!(quick_supported(&p), ok, "{text}");
        }
    }

    #[test]
    fn roles_lose_their_prefix() {
        assert_eq!(normalize("AXTextField"), "TextField");
        assert_eq!(normalize("AXStaticText"), "StaticText");
        assert_eq!(normalize("AXCheckBox"), "CheckBox");
        assert_eq!(normalize("Row"), "Row");
    }

    #[test]
    fn notifications_map_to_kinds() {
        assert_eq!(
            kind_of("AXFocusedUIElementChanged"),
            AxEventKind::FocusChanged
        );
        assert_eq!(kind_of("AXMainWindowChanged"), AxEventKind::WindowChanged);
        assert_eq!(
            kind_of("AXSelectedRowsChanged"),
            AxEventKind::SelectionChanged
        );
        assert_eq!(
            kind_of("AXApplicationDeactivated"),
            AxEventKind::AppActivation
        );
        assert_eq!(
            kind_of("AXRowCountChanged"),
            AxEventKind::Other("AXRowCountChanged".into())
        );
    }

    #[test]
    fn values_render_as_text() {
        let one = CFNumber::new_i32(1);
        assert_eq!(value_text(&one, "CheckBox").as_deref(), Some("1"));
        let half = CFNumber::new_f64(0.5);
        assert_eq!(value_text(&half, "Slider").as_deref(), Some("0.5"));
        let whole = CFNumber::new_f64(3.0);
        assert_eq!(value_text(&whole, "Slider").as_deref(), Some("3"));
        let yes = CFBoolean::new(true);
        assert_eq!(value_text(yes, "CheckBox").as_deref(), Some("1"));
        assert_eq!(value_text(yes, "Cell").as_deref(), Some("true"));
        let s = CFString::from_static_str("hi");
        assert_eq!(value_text(&s, "TextField").as_deref(), Some("hi"));
    }

    #[test]
    fn short_names_and_bundle_ids_resolve() {
        let ax = MacAx::new();
        assert_eq!(
            ax.bundle_id(&"Fixture".into()).as_deref(),
            Some("dev.reflex.fixture")
        );
        assert_eq!(
            ax.bundle_id(&"com.example.x".into()).as_deref(),
            Some("com.example.x")
        );
        assert_eq!(ax.bundle_id(&"nosuchapp".into()), None);
        ax.register("notes", "com.apple.Notes");
        assert_eq!(ax.app_for_bundle("com.apple.notes"), AppId::from("notes"));
        assert_eq!(
            ax.app_for_bundle("com.example.x"),
            AppId::from("com.example.x")
        );
    }

    #[test]
    fn an_unknown_app_is_not_found() {
        let ax = MacAx::new();
        assert!(matches!(
            ax.pid(&"dev.reflex.does-not-exist".into()),
            Err(RxError::AppNotFound(_))
        ));
        assert!(matches!(
            ax.pid(&"nosuchapp".into()),
            Err(RxError::AppNotFound(_))
        ));
    }
}
