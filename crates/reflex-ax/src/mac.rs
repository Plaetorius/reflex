//! `MacAx`: [`AxSource`] over the macOS Accessibility API.
//!
//! # Thread safety
//!
//! `MacAx` itself holds no accessibility object: only configuration and the
//! short-name registry, behind a mutex. Every `AXUIElement` a snapshot uses
//! is created, read and released on the calling thread, inside that call.
//! Every subscription gets its own thread, which creates its own
//! `AXObserver` and application element, runs a `CFRunLoop` with only that
//! observer's source, and releases everything before it ends. No
//! accessibility object crosses a thread boundary; only [`AxEvent`]s do,
//! through a channel.
//!
//! # Secure fields
//!
//! The walk reads each element's role and subrole before anything else. For
//! a secure text field (`AXSecureTextField` as role or subrole) `AXValue` is
//! never requested. The tree is still passed through
//! [`AxNode::scrub_secure`] before it is returned.

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted, AXObserver, AXUIElement,
};
use objc2_core_foundation::{
    kCFRunLoopDefaultMode, CFArray, CFBoolean, CFNumber, CFRetained, CFRunLoop, CFString, CFType,
};
use objc2_foundation::NSString;
use reflex_types::{
    now_unix_ms, AppId, AxError as RxError, AxEvent, AxEventKind, AxNode, AxSource, AxTree,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};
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
}

impl Default for MacAxConfig {
    fn default() -> Self {
        MacAxConfig {
            max_depth: 40,
            max_nodes: 3000,
            messaging_timeout: Duration::from_millis(250),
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
    live: Arc<AtomicUsize>,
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
            live: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The limits in use.
    pub fn config(&self) -> MacAxConfig {
        self.config
    }

    /// Maps a short app name (compared without regard to case) to a bundle
    /// identifier. A later call for the same name replaces the earlier one.
    pub fn register(&self, app_id: impl Into<AppId>, bundle_id: &str) {
        let key = app_id.into().as_str().to_lowercase();
        self.lock().insert(key, bundle_id.to_owned());
    }

    /// Number of subscription threads still running. A subscription's
    /// thread ends at the first notification after its receiver is dropped,
    /// or when the app quits.
    pub fn active_subscriptions(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The bundle identifier an app id stands for, if it can stand for one.
    fn bundle_id(&self, app: &AppId) -> Option<String> {
        let key = app.as_str().trim().to_lowercase();
        if let Some(bid) = self.lock().get(&key) {
            return Some(bid.clone());
        }
        // A bundle identifier is reverse-DNS: it always holds a dot.
        app.as_str()
            .contains('.')
            .then(|| app.as_str().trim().to_owned())
    }

    /// The process of a running app.
    fn pid(&self, app: &AppId) -> Result<libc::pid_t, RxError> {
        let not_found = || RxError::AppNotFound(app.clone());
        let bid = self.bundle_id(app).ok_or_else(not_found)?;
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(&bid),
        );
        running
            .iter()
            .filter(|a| !a.isTerminated())
            .map(|a| a.processIdentifier())
            .find(|pid| *pid > 0)
            .ok_or_else(not_found)
    }

    /// The app id for a bundle identifier: the registered short name if
    /// there is one, else the bundle identifier.
    fn app_for_bundle(&self, bid: &str) -> AppId {
        let reg = self.lock();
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

    fn timeout_secs(&self) -> f32 {
        self.config.messaging_timeout.as_secs_f32().max(0.001)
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
        // When trusted, ask the accessibility server which app has focus:
        // NSWorkspace only updates its notion of the frontmost app through
        // the main run loop, which a library cannot count on. Only the
        // app's identity is read, never its tree.
        let mut pid = None;
        if self.trusted() {
            // SAFETY: the system-wide element is created under the Create
            // rule and released by `CFRetained` on this thread.
            let system = unsafe { AXUIElement::new_system_wide() };
            set_timeout(&system, self.timeout_secs());
            if let Ok(Some(v)) =
                copy_attr(&system, &CFString::from_static_str("AXFocusedApplication"))
            {
                if let Ok(app) = v.downcast::<AXUIElement>() {
                    pid = element_pid(&app);
                }
            }
        }
        let running = match pid {
            Some(pid) => NSRunningApplication::runningApplicationWithProcessIdentifier(pid),
            None => NSWorkspace::sharedWorkspace().frontmostApplication(),
        };
        let bid = running
            .and_then(|a| a.bundleIdentifier())
            .map(|s| s.to_string())
            .ok_or_else(|| RxError::Platform("no frontmost app with a bundle identifier".into()))?;
        Ok(self.app_for_bundle(&bid))
    }

    fn snapshot(&self, app: &AppId) -> Result<AxTree, RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        let names = Names::new();
        // SAFETY: `AXUIElementCreateApplication` returns a new element under
        // the Create rule; `CFRetained` releases it when this call ends. Any
        // pid is accepted; a dead one only makes later calls fail.
        let root_el = unsafe { AXUIElement::new_application(pid) };
        let timeout = self.timeout_secs();
        set_timeout(&root_el, timeout);

        let focused = copy_attr(&root_el, &names.focused_element)
            .map_err(|e| platform(app, e))?
            .and_then(|v| v.downcast::<AXUIElement>().ok());
        let frontmost = copy_attr(&root_el, &names.frontmost)
            .map_err(|e| platform(app, e))?
            .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
            .unwrap_or(false);
        let window_title = [&names.focused_window, &names.main_window]
            .into_iter()
            .find_map(|attr| {
                let win = copy_attr(&root_el, attr)
                    .ok()??
                    .downcast::<AXUIElement>()
                    .ok()?;
                set_timeout(&win, timeout);
                let title = copy_attr(&win, &names.title).ok()??;
                title.downcast_ref::<CFString>().map(|s| s.to_string())
            });

        let mut walk = Walk {
            names: &names,
            focused,
            left: self.config.max_nodes,
            max_depth: self.config.max_depth,
            timeout,
        };
        let mut root = walk.node(&root_el, 0).map_err(|e| platform(app, e))?;
        root.scrub_secure();
        Ok(AxTree {
            app: app.clone(),
            captured_unix_ms: now_unix_ms(),
            frontmost,
            window_title,
            root,
        })
    }

    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, RxError> {
        if !self.trusted() {
            return Err(RxError::NotTrusted);
        }
        let pid = self.pid(app)?;
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let job = Observe {
            pid,
            app: app.clone(),
            tx,
            timeout: self.timeout_secs(),
            live: Arc::clone(&self.live),
        };
        thread::Builder::new()
            .name(format!("reflex-ax-observer-{app}"))
            .spawn(move || job.run(&ready_tx))
            .map_err(|e| RxError::Platform(format!("cannot start the observer thread: {e}")))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(rx),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(RxError::Platform(format!(
                "the observer for {app} did not start"
            ))),
        }
    }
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

fn set_timeout(el: &AXUIElement, secs: f32) {
    // SAFETY: `el` is a valid element borrowed for the call. The call only
    // stores a per-element timeout in this process and sends nothing.
    unsafe {
        el.set_messaging_timeout(secs);
    }
}

fn element_pid(el: &AXUIElement) -> Option<libc::pid_t> {
    let mut pid: libc::pid_t = 0;
    // SAFETY: `pid` is a live local the call writes one pid_t into.
    let err = unsafe { el.pid(NonNull::from(&mut pid)) };
    (err == AXError::Success && pid > 0).then_some(pid)
}

/// One attribute of an element. `Ok(None)` when the element has no such
/// attribute or no value for it.
fn copy_attr(el: &AXUIElement, name: &CFString) -> Result<Option<CFRetained<CFType>>, AXError> {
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
fn copy_attrs(el: &AXUIElement, names: &CFArray) -> Result<Vec<CFRetained<CFType>>, AXError> {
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
    focused_element: CFRetained<CFString>,
    focused_window: CFRetained<CFString>,
    main_window: CFRetained<CFString>,
    frontmost: CFRetained<CFString>,
}

const A_ROLE: usize = 0;
const A_SUBROLE: usize = 1;
const A_TITLE: usize = 2;
const A_DESCRIPTION: usize = 3;
const A_IDENTIFIER: usize = 4;
const A_ENABLED: usize = 5;
const A_SELECTED: usize = 6;
const A_CHILDREN: usize = 7;
/// `AXValue` is deliberately not here: it is requested separately, and only
/// once the element is known not to be secure.
const COMMON: [&str; 8] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXIdentifier",
    "AXEnabled",
    "AXSelected",
    "AXChildren",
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
            focused_element: CFString::from_static_str("AXFocusedUIElement"),
            focused_window: CFString::from_static_str("AXFocusedWindow"),
            main_window: CFString::from_static_str("AXMainWindow"),
            frontmost: CFString::from_static_str("AXFrontmost"),
        }
    }
}

struct Walk<'a> {
    names: &'a Names,
    focused: Option<CFRetained<AXUIElement>>,
    left: usize,
    max_depth: usize,
    timeout: f32,
}

fn text(v: Option<&CFRetained<CFType>>) -> Option<String> {
    v.and_then(|v| v.downcast_ref::<CFString>())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn flag(v: Option<&CFRetained<CFType>>) -> Option<bool> {
    let v = v?;
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool());
    }
    v.downcast_ref::<CFNumber>()
        .and_then(CFNumber::as_i64)
        .map(|n| n != 0)
}

/// Drops the platform prefix: `AXTextField` becomes `TextField`.
fn normalize(role: &str) -> String {
    role.strip_prefix("AX").unwrap_or(role).to_owned()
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

impl Walk<'_> {
    fn node(&mut self, el: &AXUIElement, depth: usize) -> Result<AxNode, AXError> {
        self.left = self.left.saturating_sub(1);
        set_timeout(el, self.timeout);
        let attrs = copy_attrs(el, &self.names.common)?;
        let get = |i: usize| attrs.get(i);

        let raw_role = text(get(A_ROLE)).unwrap_or_else(|| "AXUnknown".into());
        let raw_subrole = text(get(A_SUBROLE));
        let secure =
            raw_role == "AXSecureTextField" || raw_subrole.as_deref() == Some("AXSecureTextField");
        let role = if raw_role == "AXSecureTextField" {
            "TextField".to_owned()
        } else {
            normalize(&raw_role)
        };
        let subrole = match (secure, raw_subrole) {
            (true, None) => Some("SecureTextField".to_owned()),
            (_, s) => s.map(|s| normalize(&s)),
        };
        let description = text(get(A_DESCRIPTION));
        // Title falls back to the description (the accessibility label):
        // many controls, image buttons for instance, have no AXTitle.
        let title = text(get(A_TITLE)).or_else(|| description.clone());

        let mut node = AxNode::new(&role);
        node.subrole = subrole;
        node.title = title;
        node.description = description;
        node.identifier = text(get(A_IDENTIFIER));
        node.enabled = flag(get(A_ENABLED)).unwrap_or(true);
        node.selected = flag(get(A_SELECTED)).unwrap_or(false);
        node.secure = secure;
        node.focused = self.focused.as_deref().is_some_and(|f| f == el);
        if !secure {
            // Never reached for a secure field: its value is not requested.
            if let Ok(Some(v)) = copy_attr(el, &self.names.value) {
                node.value = value_text(&v, &role);
            }
        }

        if depth < self.max_depth {
            let children = get(A_CHILDREN)
                .and_then(|v| v.downcast_ref::<CFArray>())
                .map(|arr| {
                    // SAFETY: AXChildren is an array of AXUIElements, which
                    // are CF objects; each is still checked by `downcast`.
                    let arr: &CFArray<CFType> = unsafe { &*(arr as *const CFArray).cast() };
                    arr.to_vec()
                })
                .unwrap_or_default();
            for child in children {
                if self.left == 0 {
                    break;
                }
                let Ok(child) = child.downcast::<AXUIElement>() else {
                    continue;
                };
                // A child that vanished or did not answer is left out; the
                // rest of the tree is still useful.
                if let Ok(n) = self.node(&child, depth + 1) {
                    node.children.push(n);
                }
            }
        }
        Ok(node)
    }
}

/// Notifications every subscription registers on the application element.
const NOTIFICATIONS: [&str; 13] = [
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
];

/// Maps a notification name to an event kind.
fn kind_of(name: &str) -> AxEventKind {
    match name {
        "AXFocusedUIElementChanged" => AxEventKind::FocusChanged,
        "AXValueChanged" => AxEventKind::ValueChanged,
        "AXTitleChanged" => AxEventKind::TitleChanged,
        "AXCreated" | "AXWindowCreated" => AxEventKind::Created,
        "AXUIElementDestroyed" => AxEventKind::Destroyed,
        "AXFocusedWindowChanged" | "AXMainWindowChanged" => AxEventKind::WindowChanged,
        "AXSelectedChildrenChanged" | "AXSelectedRowsChanged" => AxEventKind::SelectionChanged,
        "AXApplicationActivated" | "AXApplicationDeactivated" => AxEventKind::AppActivation,
        other => AxEventKind::Other(other.to_owned()),
    }
}

/// What a subscription thread needs.
struct Observe {
    pid: libc::pid_t,
    app: AppId,
    tx: Sender<AxEvent>,
    timeout: f32,
    live: Arc<AtomicUsize>,
}

/// State the observer callback reaches through `refcon`. Lives on the
/// subscription thread's stack, which outlives the observer.
struct Ctx {
    app: AppId,
    tx: Sender<AxEvent>,
    closed: Cell<bool>,
}

unsafe extern "C-unwind" fn on_notification(
    _observer: NonNull<AXObserver>,
    _element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let at = Instant::now();
    let at_unix_ms = now_unix_ms();
    // SAFETY: `refcon` is the `Ctx` the subscription thread registered with
    // every notification. That thread is the only one running this
    // observer's run loop source, so the callback runs on it, and it
    // removes the notifications and drops the observer before the `Ctx`.
    let Some(ctx) = (unsafe { refcon.cast::<Ctx>().as_ref() }) else {
        return;
    };
    // SAFETY: the notification name is a CFString valid for the duration of
    // the callback.
    let name = unsafe { name.as_ref() }.to_string();
    let event = AxEvent {
        app: ctx.app.clone(),
        kind: kind_of(&name),
        at,
        at_unix_ms,
    };
    if ctx.tx.send(event).is_err() {
        // The receiver is gone: end the run loop so the thread cleans up.
        ctx.closed.set(true);
        if let Some(rl) = CFRunLoop::current() {
            rl.stop();
        }
    }
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 sends nothing; it only checks that the process
    // exists. EPERM means it exists under another user.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

impl Observe {
    fn run(self, ready: &mpsc::SyncSender<Result<(), RxError>>) {
        let ctx = Ctx {
            app: self.app.clone(),
            tx: self.tx,
            closed: Cell::new(false),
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
        self.live.fetch_add(1, Ordering::SeqCst);
        let _ = ready.send(Ok(()));

        // Wait for notifications. The quarter-second slices only look at
        // whether the receiver went away or the app quit; they never read
        // the app's tree.
        while !ctx.closed.get() && alive(self.pid) {
            CFRunLoop::run_in_mode(mode, 0.25, false);
        }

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
        drop(ctx);
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
