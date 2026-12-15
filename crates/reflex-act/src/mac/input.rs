//! [`MacInput`]: the macOS [`InputSink`].

use super::ax::{self, Element, Mirror};
use super::ffi;
use super::keys;
use crate::resolve;
use crate::AppControl;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_foundation::NSString;
use reflex_ax::MacAxConfig;
use reflex_types::{ActError, AppId, Direction, InputSink, KeyChord, Selector, StepAction};
use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::sync::{Arc, RwLock};

/// Value Reflex writes into the `kCGEventSourceUserData` field of every
/// event it posts, so [`super::MacKillSwitch`] can tell them from the
/// user's own input. ASCII "REFLEX".
pub const REFLEX_EVENT_TAG: i64 = 0x5245_464C_4558;

/// Most UTF-16 units in one Unicode keyboard event; longer text is split.
const UNICODE_CHUNK: usize = 20;

/// Carries out a `call` action: a direct API, MCP tool, AppleScript or App
/// Intent. This is where an API registry plugs into [`MacInput`]; there is
/// none yet, so without a handler every call is
/// [`ActError::Unsupported`] and the executor falls through to the next
/// route.
pub trait CallHandler: Send + Sync {
    /// Performs the call, or answers `Unsupported` when it has no such call.
    fn call(&self, name: &str, args: &BTreeMap<String, String>) -> Result<(), ActError>;
}

/// Delivers actions to macOS apps through Accessibility, Quartz events,
/// LaunchServices (`/usr/bin/open`) and `NSRunningApplication`.
///
/// - `call`: through the [`CallHandler`], `Unsupported` without one.
/// - `open`: `/usr/bin/open -u <url>` (with `-g` in background, so the app
///   is not brought forward), run with an argument vector, never a shell.
///   An unknown scheme is `Unsupported`.
/// - `launch` and `quit`: by bundle id, resolved from the short name through
///   a small registry (`fixture` is `dev.reflex.fixture`; a name containing
///   a dot is taken as a bundle id). Unknown names are `Unsupported`.
///   Launch is a direct LaunchServices launch by bundle id; an app that is
///   already running is brought forward instead. Quit asks the app to
///   terminate normally and never forces it.
/// - `ax_press`, `ax_focus`, `ax_set`, `choose`: on the element found in a
///   mirror of the tree `reflex_ax::MacAx` builds (same root, walk order,
///   limits and role normalization), with [`reflex_types::AxNode::find_path`]
///   for a selector, so the sink acts on the node the gate judged. Right
///   before acting, the element's role, title, identifier and secure state
///   are read again and the action is refused if they no longer match the
///   node that was resolved. Work in background.
/// - `press` and `type`: keyboard events. In background they go to the
///   target process only (`CGEventPostToPid`); in drive mode to the HID
///   level, and only after checking, right before each event, that the
///   focused application's pid is the target's; otherwise nothing more is
///   posted. Text is sent as Unicode strings, not guessed key codes.
/// - Text with a control character is refused before anything is sent:
///   always for `type`, and for `ax_set` except a newline into a
///   multi-line text area (`AXTextArea`).
/// - `scroll`: scroll-wheel events in lines.
/// - `click`: `Unsupported` (pixel clicks need the vision backend).
///
/// Every posted event carries [`REFLEX_EVENT_TAG`].
pub struct MacInput {
    bundles: RwLock<HashMap<String, String>>,
    calls: Option<Arc<dyn CallHandler>>,
    ax: MacAxConfig,
}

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
            calls: None,
            ax: MacAxConfig::default(),
        }
    }

    /// Uses the same tree limits and timeout as the `MacAx` that feeds the
    /// gate. They must match, or paths would point at different nodes.
    pub fn with_ax_config(mut self, config: MacAxConfig) -> Self {
        self.ax = config;
        self
    }

    /// Plugs in the handler for `call` actions.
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

    /// The process id of the app's first running instance.
    pub fn pid(&self, app: &str) -> Result<i32, ActError> {
        let bundle = self
            .bundle_id(app)
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {app:?}")))?;
        self.running(&bundle)
            .iter()
            .map(|a| a.processIdentifier())
            .find(|pid| *pid > 0)
            .ok_or_else(|| ActError::NotFound(format!("{app} is not running")))
    }

    fn mirror(&self, app: Option<&AppId>) -> Result<Mirror, ActError> {
        let app = app.ok_or_else(|| ActError::Invalid("no target app given".into()))?;
        let pid = self.pid(app.as_str())?;
        let root = Element::application(pid, self.ax.messaging_timeout.as_secs_f32())?;
        Mirror::read(root, &self.ax)
    }

    /// Resolves `path` in the mirror and re-reads the element's identity.
    /// Refuses when the element changed between the walk and now.
    fn checked<'m>(mirror: &'m Mirror, path: &[usize]) -> Result<&'m Element, ActError> {
        let node = mirror
            .root
            .at_path(path)
            .ok_or_else(|| ActError::NotFound("the resolved element is gone".into()))?;
        let element = mirror
            .element(path)
            .ok_or_else(|| ActError::NotFound("the resolved element is gone".into()))?;
        let now = element.identity()?;
        let same = now.role == node.role
            && now.title == node.title
            && now.identifier == node.identifier
            && now.secure == node.secure;
        if !same {
            return Err(ActError::NotFound(format!(
                "the {} changed after it was resolved; not acting on it",
                node.role
            )));
        }
        Ok(element)
    }

    fn by_selector(
        &self,
        app: Option<&AppId>,
        sel: &Selector,
    ) -> Result<(Mirror, Vec<usize>), ActError> {
        let mirror = self.mirror(app)?;
        let path = mirror
            .root
            .find_path(sel)
            .ok_or_else(|| ActError::NotFound(format!("{sel}")))?;
        Ok((mirror, path))
    }

    fn open(&self, url: &str, background: bool) -> Result<(), ActError> {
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
        // `-u` takes the next argument as a URL, never as a file or option.
        cmd.arg("-u").arg(url);
        run(cmd, || {
            ActError::Unsupported(format!("no app opens {scheme}: URLs"))
        })
    }

    fn running(&self, bundle: &str) -> Vec<objc2::rc::Retained<NSRunningApplication>> {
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
    fn open_app(&self, bundle: &str, activates: bool, hides: bool) -> Result<(), ActError> {
        let workspace = NSWorkspace::sharedWorkspace();
        let url = workspace
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
            .ok_or_else(|| ActError::Unsupported(format!("no app with bundle id {bundle}")))?;
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setActivates(activates);
        config.setHides(hides);
        config.setAddsToRecentItems(false);
        config.setPromptsUserIfNeeded(false);
        config.setCreatesNewApplicationInstance(false);
        // The launch is asynchronous. Without a completion handler a
        // failure is not reported here; the next snapshot shows whether the
        // app came up.
        workspace.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
        Ok(())
    }

    /// `launch`: when the app is running, brings its windows forward
    /// (`unhide`, then `activateWithOptions(ActivateAllWindows)`; in
    /// background mode only `unhide`, focus stays put). Otherwise a direct
    /// launch by bundle id, activating it unless in background mode.
    fn launch(&self, name: &str, background: bool) -> Result<(), ActError> {
        let bundle = self
            .bundle_id(name)
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {name:?}")))?;
        let running = self.running(&bundle);
        if let Some(app) = running.first() {
            app.unhide();
            if !background {
                app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
            }
            return Ok(());
        }
        self.open_app(&bundle, !background, false)
    }

    fn quit(&self, name: &str) -> Result<(), ActError> {
        let bundle = self
            .bundle_id(name)
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {name:?}")))?;
        for app in self.running(&bundle) {
            // Normal termination: the app may ask to save. Never forced.
            app.terminate();
        }
        Ok(())
    }

    fn keyboard(
        &self,
        app: Option<&AppId>,
        background: bool,
        events: &[ffi::CGEventRef],
    ) -> Result<(), ActError> {
        let app =
            app.ok_or_else(|| ActError::Invalid("keyboard input needs a target app".into()))?;
        let pid = self.pid(app.as_str())?;
        let timeout = self.ax.messaging_timeout.as_secs_f32();
        for &ev in events {
            if !background && ax::focused_app_pid(timeout) != Some(pid) {
                // Drive mode posts at the HID level, where the event goes to
                // whichever app is frontmost. Checked before every event.
                return Err(ActError::Invalid(format!(
                    "{app} is not frontmost: refusing to post input another app would receive"
                )));
            }
            // SAFETY: each event is a valid, owned CGEvent created by
            // `Events`, alive until `Events` is dropped by the caller.
            unsafe {
                if background {
                    ffi::CGEventPostToPid(pid, ev);
                } else {
                    ffi::CGEventPost(ffi::kCGHIDEventTap, ev);
                }
            }
        }
        Ok(())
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
        let code = keys::keycode(&chord.key);
        if code.is_none() && !single {
            return Err(ActError::Invalid(format!("no key code for {chord}")));
        }
        let text: Vec<u16> = if single {
            chord.key.encode_utf16().collect()
        } else {
            Vec::new()
        };
        let code = code.unwrap_or(0);
        self.key(code, true, flags, &text)?;
        self.key(code, false, flags, &text)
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
            StepAction::Call { name, args } => match &self.calls {
                Some(h) => h.call(name, args),
                None => Err(ActError::Unsupported(format!(
                    "no API connection for {name}"
                ))),
            },
            StepAction::Open(url) => self.open(url, background),
            StepAction::Launch(name) => self.launch(name, background),
            StepAction::Quit(name) => self.quit(name),
            StepAction::AxPress(sel) => {
                let (mirror, path) = self.by_selector(app, sel)?;
                Self::checked(&mirror, &path)?.perform("AXPress")
            }
            StepAction::AxFocus(sel) => {
                let (mirror, path) = self.by_selector(app, sel)?;
                Self::checked(&mirror, &path)?.focus()
            }
            StepAction::AxSet { target, value } => {
                let (mirror, path) = self.by_selector(app, target)?;
                let element = Self::checked(&mirror, &path)?;
                // Multi-line only when the platform says `AXTextArea`.
                let role = element.raw_role();
                let role = role.as_deref().map(|r| r.strip_prefix("AX").unwrap_or(r));
                if let Some(problem) = resolve::control_char_problem(action, role) {
                    return Err(ActError::Invalid(problem));
                }
                element.set_value(value)
            }
            StepAction::Choose(label) => {
                let mirror = self.mirror(app)?;
                let path = resolve::choice_path(&mirror.root, label)
                    .ok_or_else(|| ActError::NotFound(format!("no item {label:?}")))?;
                let item = Self::checked(&mirror, &path)?;
                match item.perform("AXPress") {
                    Err(ActError::Unsupported(_)) => item.select(),
                    other => other,
                }
            }
            StepAction::Press(chord) => {
                let chord: KeyChord = chord
                    .parse()
                    .map_err(|e| ActError::Invalid(format!("{e}")))?;
                let mut events = Events::new()?;
                events.chord(&chord)?;
                self.keyboard(app, background, &events.list)
            }
            StepAction::Type(text) => {
                if let Some(problem) = resolve::control_char_problem(action, None) {
                    return Err(ActError::Invalid(problem));
                }
                let mut events = Events::new()?;
                events.text(text)?;
                self.keyboard(app, background, &events.list)
            }
            StepAction::Scroll { direction, amount } => {
                let mut events = Events::new()?;
                events.scroll(*direction, *amount)?;
                self.keyboard(app, background, &events.list)
            }
            StepAction::Click(_) => Err(ActError::Unsupported(
                "pixel clicks need the vision backend".into(),
            )),
        }
    }
}

/// PREPARE on macOS. The hidden launch is
/// `NSWorkspace openApplicationAtURL:configuration:completionHandler:` with
/// an `NSWorkspaceOpenConfiguration` where `activates = NO` (the frontmost
/// app keeps focus), `hides = YES` (no window shows), `addsToRecentItems =
/// NO`, `promptsUserIfNeeded = NO` and `createsNewApplicationInstance =
/// NO`. Not verified live: this machine's test process has no
/// Accessibility permission, so no live test ran.
impl AppControl for MacInput {
    fn is_running(&self, app: &AppId) -> Result<bool, ActError> {
        let bundle = self
            .bundle_id(app.as_str())
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {app}")))?;
        Ok(!self.running(&bundle).is_empty())
    }

    fn launch_hidden(&self, app: &AppId) -> Result<(), ActError> {
        let bundle = self
            .bundle_id(app.as_str())
            .ok_or_else(|| ActError::Unsupported(format!("unknown app {app}")))?;
        self.open_app(&bundle, false, true)
    }

    fn quit(&self, app: &AppId) -> Result<(), ActError> {
        MacInput::quit(self, app.as_str())
    }
}
