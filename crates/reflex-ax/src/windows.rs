//! Direct window and app actions through accessibility (plan v2, 9.4:
//! "accessibility window actions ... keys only when no direct route
//! exists").
//!
//! [`WindowControl`] is the platform trait: find the window an action is
//! for, act on it, and read the state that tells whether it took effect.
//! `MacAx` implements it (macOS); [`FakeWindows`] is the in-memory one for
//! tests. [`perform`] is the one sequence every caller uses: skip when the
//! goal already holds, act, then wait for the post-state on the app's
//! change notifications (no polling).
//!
//! Every failure is a typed [`WindowError`]. [`WindowError::keys_may_help`]
//! says when the caller should fall back to the keyboard shortcut (the
//! attribute is missing or not settable, or the app refused the call).
//!
//! Nothing here reads a value: only window flags (`AXMinimized`,
//! `AXFullScreen`, `AXMain`), the close button and the app's `AXHidden`.

use crate::checker::DEFAULT_REREADS;
use crate::eval::Truth;
use reflex_types::{AppId, AxError as RxError, AxEvent, AxSource, AxTree, MenuItem, WindowFlags};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An action on one window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowAction {
    /// Minimize to the Dock (`AXMinimized = true`).
    Minimize,
    /// Bring a minimized window back (`AXMinimized = false`). It acts on the
    /// app's first minimized window.
    Restore,
    /// Enter full screen (`AXFullScreen = true`).
    EnterFullScreen,
    /// Leave full screen (`AXFullScreen = false`).
    ExitFullScreen,
    /// Close, by pressing the window's close button (`AXCloseButton`,
    /// `AXPress`). The app may answer with a "save changes?" sheet; the
    /// window then still exists and the post-state says so.
    Close,
    /// Bring the window to the front of its app (`AXRaise`). It does not
    /// activate the app.
    Raise,
}

impl WindowAction {
    /// The accessibility attribute or action the direct route uses.
    pub fn attribute(self) -> &'static str {
        match self {
            WindowAction::Minimize | WindowAction::Restore => "AXMinimized",
            WindowAction::EnterFullScreen | WindowAction::ExitFullScreen => "AXFullScreen",
            WindowAction::Close => "AXCloseButton",
            WindowAction::Raise => "AXRaise",
        }
    }

    /// Whether the action's goal holds in `state`: the post-state a checker
    /// reads. Unknown when the flag it needs could not be read.
    ///
    /// - minimize / restore: `minimized` is true / false;
    /// - enter / exit full screen: `full_screen` is true / false;
    /// - close: the window no longer exists;
    /// - raise: the window is its app's main window.
    ///
    /// A window that no longer exists satisfies only `Close`.
    pub fn done(self, state: &WindowState) -> Truth {
        let flag = |v: Option<bool>, want: bool| match v {
            Some(b) => Truth::of(b == want),
            None => Truth::Unknown,
        };
        if !state.exists {
            return Truth::of(self == WindowAction::Close);
        }
        match self {
            WindowAction::Minimize => flag(state.minimized, true),
            WindowAction::Restore => flag(state.minimized, false),
            WindowAction::EnterFullScreen => flag(state.full_screen, true),
            WindowAction::ExitFullScreen => flag(state.full_screen, false),
            WindowAction::Close => Truth::False,
            WindowAction::Raise => flag(state.main, true),
        }
    }
}

/// The flags of one window, read live. `None`: the app does not report it
/// or the read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    /// False once the window is gone (closed).
    pub exists: bool,
    /// `AXMinimized`.
    pub minimized: Option<bool>,
    /// `AXFullScreen`.
    pub full_screen: Option<bool>,
    /// `AXMain`: the app's main window.
    pub main: Option<bool>,
}

impl WindowState {
    /// The state of a window that no longer exists.
    pub const GONE: WindowState = WindowState {
        exists: false,
        minimized: None,
        full_screen: None,
        main: None,
    };
}

/// Why a direct window or app action was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowError {
    /// The app could not be reached: no permission, not running, several
    /// instances (see `MacAx::resolve_pid`).
    Source(RxError),
    /// The app has no window this action applies to (no focused or main
    /// window; for `Restore`, no minimized window).
    NoWindow,
    /// The window (or app) lacks the attribute, button or action.
    Unsupported(&'static str),
    /// The attribute exists but is not settable.
    NotSettable(&'static str),
    /// The close button exists but is disabled.
    Disabled(&'static str),
    /// The app answered the call with an accessibility error, or did not
    /// answer in time (`code` is the `AXError`; 0 when the call only
    /// returned false).
    Refused {
        /// The attribute or action.
        what: &'static str,
        /// The platform error code.
        code: i32,
    },
    /// The window went away before the action.
    Gone,
    /// The action was made but its goal did not hold before the timeout.
    NotReached {
        /// The last state read, when one was.
        last: Option<WindowState>,
    },
}

impl WindowError {
    /// True when the direct route does not exist or did not work here and
    /// the keyboard shortcut may: the attribute or action is missing or
    /// not settable, or the app refused the call. False when keys would
    /// meet the same wall (no window, disabled button, unreachable app) or
    /// when the action was made and only its effect is late
    /// (`NotReached`: never act twice).
    pub fn keys_may_help(&self) -> bool {
        matches!(
            self,
            WindowError::Unsupported(_) | WindowError::NotSettable(_) | WindowError::Refused { .. }
        )
    }
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WindowError::Source(e) => write!(f, "{e}"),
            WindowError::NoWindow => write!(f, "the app has no window for this action"),
            WindowError::Unsupported(a) => write!(f, "{a} is not supported here"),
            WindowError::NotSettable(a) => write!(f, "{a} cannot be set here"),
            WindowError::Disabled(a) => write!(f, "{a} is disabled"),
            WindowError::Refused { what, code } => {
                write!(f, "the app refused {what} (error {code})")
            }
            WindowError::Gone => write!(f, "the window went away"),
            WindowError::NotReached { .. } => {
                write!(f, "the action was made but its effect was not seen in time")
            }
        }
    }
}

impl std::error::Error for WindowError {}

/// The platform's direct window and app actions.
pub trait WindowControl {
    /// A live handle to one window. On macOS it is bound to the thread
    /// that created it.
    type Window;

    /// The window `action` is for: the app's focused window, else its main
    /// window; for [`WindowAction::Restore`], its first minimized window.
    fn target_window(&self, app: &AppId, action: WindowAction)
        -> Result<Self::Window, WindowError>;

    /// Performs `action` on `window`. It checks first that the attribute,
    /// button or action exists and can be used, and returns the typed
    /// error otherwise, having done nothing.
    fn act(&self, window: &Self::Window, action: WindowAction) -> Result<(), WindowError>;

    /// The window's flags, read now. A window that is gone reads as
    /// [`WindowState::GONE`], not as an error.
    fn window_state(&self, window: &Self::Window) -> Result<WindowState, WindowError>;

    /// Hides (`true`) or shows (`false`) the app.
    fn set_hidden(&self, app: &AppId, hidden: bool) -> Result<(), WindowError>;

    /// Whether the app is hidden, read now.
    fn is_hidden(&self, app: &AppId) -> Result<bool, WindowError>;
}

/// What [`perform`] or [`perform_hide`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Performed<S> {
    /// The goal already held; nothing was done.
    AlreadyDone(S),
    /// The action was made and its goal was then read as holding.
    Done(S),
}

impl<S> Performed<S> {
    /// The post-state read.
    pub fn state(&self) -> &S {
        match self {
            Performed::AlreadyDone(s) | Performed::Done(s) => s,
        }
    }
}

/// Finds the window, skips the action when its goal already holds, acts,
/// then waits up to `timeout` for the goal.
///
/// `events` must be subscribed to the app's notifications **before** this
/// call, so a change that happens during the action is not missed. The
/// state is read at the start, after each notification, and at 150 ms,
/// 400 ms and 1 s even without one (as `EventChecker` does): three reads,
/// not a poll. A read that fails keeps it waiting.
pub fn perform<C: WindowControl>(
    control: &C,
    app: &AppId,
    action: WindowAction,
    events: &Receiver<AxEvent>,
    timeout: Duration,
) -> Result<Performed<WindowState>, WindowError> {
    let window = control.target_window(app, action)?;
    let before = control.window_state(&window)?;
    if action.done(&before) == Truth::True {
        return Ok(Performed::AlreadyDone(before));
    }
    control.act(&window, action)?;
    match settle(
        || control.window_state(&window),
        |s| action.done(s) == Truth::True,
        events,
        timeout,
    ) {
        (true, Some(s)) => Ok(Performed::Done(s)),
        (_, last) => Err(WindowError::NotReached { last }),
    }
}

/// Hides (`hidden == true`) or shows the app, as [`perform`] does for a
/// window: skipped when already so, then waited for on `events`.
pub fn perform_hide<C: WindowControl>(
    control: &C,
    app: &AppId,
    hidden: bool,
    events: &Receiver<AxEvent>,
    timeout: Duration,
) -> Result<Performed<bool>, WindowError> {
    if control.is_hidden(app)? == hidden {
        return Ok(Performed::AlreadyDone(hidden));
    }
    control.set_hidden(app, hidden)?;
    match settle(|| control.is_hidden(app), |h| *h == hidden, events, timeout) {
        (true, Some(h)) => Ok(Performed::Done(h)),
        _ => Err(WindowError::NotReached { last: None }),
    }
}

/// Reads until `done` holds or `timeout` passes: once now, after each
/// event, and at the [`DEFAULT_REREADS`] marks. Returns whether it held and
/// the last value read.
fn settle<T, E>(
    read: impl FnMut() -> Result<T, E>,
    done: impl Fn(&T) -> bool,
    events: &Receiver<AxEvent>,
    timeout: Duration,
) -> (bool, Option<T>) {
    settle_at(read, done, events, timeout, &DEFAULT_REREADS)
}

/// [`settle`] with the re-read marks given.
fn settle_at<T, E>(
    mut read: impl FnMut() -> Result<T, E>,
    done: impl Fn(&T) -> bool,
    events: &Receiver<AxEvent>,
    timeout: Duration,
    rereads: &[Duration],
) -> (bool, Option<T>) {
    let start = Instant::now();
    let deadline = start + timeout;
    let mut marks = rereads.iter().map(|d| start + *d).peekable();
    let mut last = None;
    let mut closed = false;
    loop {
        if let Ok(v) = read() {
            let ok = done(&v);
            last = Some(v);
            if ok {
                return (true, last);
            }
        }
        let now = Instant::now();
        while marks.peek().is_some_and(|m| *m <= now) {
            marks.next();
        }
        let wake = marks.peek().copied().map_or(deadline, |m| m.min(deadline));
        if now >= deadline {
            return (false, last);
        }
        if closed {
            std::thread::sleep(wake.saturating_duration_since(now));
            continue;
        }
        match events.recv_timeout(wake.saturating_duration_since(now)) {
            // Drain a burst: one read for all of it.
            Ok(_) => while events.try_recv().is_ok() {},
            Err(RecvTimeoutError::Timeout) => {}
            // The app quit or the subscription ended: only the timed
            // re-reads are left.
            Err(RecvTimeoutError::Disconnected) => closed = true,
        }
    }
}

/// One window of [`FakeWindows`]. `None` in a flag means the window does
/// not have that attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeWindow {
    /// `AXMinimized`.
    pub minimized: Option<bool>,
    /// Whether `AXMinimized` is settable.
    pub minimizable: bool,
    /// `AXFullScreen`.
    pub full_screen: Option<bool>,
    /// Whether `AXFullScreen` is settable.
    pub full_screen_settable: bool,
    /// The close button: `Some(enabled)`, or `None` when there is none.
    pub close_button: Option<bool>,
    /// Whether it has the `AXRaise` action.
    pub raisable: bool,
    /// `AXMain`.
    pub main: bool,
    /// False once closed.
    pub exists: bool,
    /// When true, pressing close leaves the window open (a "save changes?"
    /// sheet).
    pub asks_to_save: bool,
}

impl Default for FakeWindow {
    /// A standard document window: every attribute present and settable,
    /// main, not minimized, not full screen.
    fn default() -> Self {
        FakeWindow {
            minimized: Some(false),
            minimizable: true,
            full_screen: Some(false),
            full_screen_settable: true,
            close_button: Some(true),
            raisable: true,
            main: true,
            exists: true,
            asks_to_save: false,
        }
    }
}

/// An in-memory [`WindowControl`] for tests. Windows are listed front to
/// back per app; the target of an action is the first window that exists
/// and is not minimized (for `Restore`, the first minimized one). Every
/// call made is recorded in [`FakeWindows::calls`].
#[derive(Debug, Default)]
pub struct FakeWindows {
    state: Mutex<FakeWindowsState>,
}

#[derive(Debug, Default)]
struct FakeWindowsState {
    apps: HashMap<AppId, FakeApp>,
    calls: Vec<String>,
}

#[derive(Debug, Default)]
struct FakeApp {
    windows: Vec<FakeWindow>,
    /// `None`: the app does not report `AXHidden`.
    hidden: Option<bool>,
}

/// A handle to a window of [`FakeWindows`]: the app and the window's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeWindowRef {
    /// The app.
    pub app: AppId,
    /// Index in the app's window list.
    pub index: usize,
}

impl FakeWindows {
    /// No app.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `app` with `windows` (front to back), shown.
    pub fn with_app(self, app: impl Into<AppId>, windows: Vec<FakeWindow>) -> Self {
        lock(&self.state).apps.insert(
            app.into(),
            FakeApp {
                windows,
                hidden: Some(false),
            },
        );
        self
    }

    /// A window as it is now.
    pub fn window(&self, app: &AppId, index: usize) -> Option<FakeWindow> {
        lock(&self.state).apps.get(app)?.windows.get(index).cloned()
    }

    /// Every action made, in order (`"<app> <action>"`).
    pub fn calls(&self) -> Vec<String> {
        lock(&self.state).calls.clone()
    }

    /// The flags of `app`'s front window, by the rule of
    /// [`AxSource::window_flags`]: the first window that exists and is not
    /// minimized (the fake's focused window), else the first that exists.
    /// `Ok(None)` when the app has no window.
    pub fn front_window_flags(&self, app: &AppId) -> Result<Option<WindowFlags>, RxError> {
        let st = lock(&self.state);
        let a = st
            .apps
            .get(app)
            .ok_or_else(|| RxError::AppNotFound(app.clone()))?;
        let live = || a.windows.iter().filter(|w| w.exists);
        Ok(live()
            .find(|w| w.minimized != Some(true))
            .or_else(|| live().next())
            .map(|w| WindowFlags {
                minimized: w.minimized,
                full_screen: w.full_screen,
            }))
    }

    /// Sets whether `app` reports `AXHidden`: `None` makes the read fail.
    pub fn set_hidden_flag(&self, app: &AppId, hidden: Option<bool>) {
        if let Some(a) = lock(&self.state).apps.get_mut(app) {
            a.hidden = hidden;
        }
    }

    fn with_window<T>(
        &self,
        w: &FakeWindowRef,
        f: impl FnOnce(&mut FakeWindow) -> Result<T, WindowError>,
    ) -> Result<T, WindowError> {
        let mut st = lock(&self.state);
        let app = st
            .apps
            .get_mut(&w.app)
            .ok_or_else(|| WindowError::Source(RxError::AppNotFound(w.app.clone())))?;
        let win = app.windows.get_mut(w.index).ok_or(WindowError::Gone)?;
        f(win)
    }
}

impl WindowControl for FakeWindows {
    type Window = FakeWindowRef;

    fn target_window(
        &self,
        app: &AppId,
        action: WindowAction,
    ) -> Result<FakeWindowRef, WindowError> {
        let st = lock(&self.state);
        let a = st
            .apps
            .get(app)
            .ok_or_else(|| WindowError::Source(RxError::AppNotFound(app.clone())))?;
        let want_minimized = action == WindowAction::Restore;
        a.windows
            .iter()
            .position(|w| w.exists && (w.minimized == Some(true)) == want_minimized)
            .map(|index| FakeWindowRef {
                app: app.clone(),
                index,
            })
            .ok_or(WindowError::NoWindow)
    }

    fn act(&self, w: &FakeWindowRef, action: WindowAction) -> Result<(), WindowError> {
        self.with_window(w, |win| {
            if !win.exists {
                return Err(WindowError::Gone);
            }
            let attr = action.attribute();
            match action {
                WindowAction::Minimize | WindowAction::Restore => {
                    win.minimized.ok_or(WindowError::Unsupported(attr))?;
                    if !win.minimizable {
                        return Err(WindowError::NotSettable(attr));
                    }
                    win.minimized = Some(action == WindowAction::Minimize);
                }
                WindowAction::EnterFullScreen | WindowAction::ExitFullScreen => {
                    win.full_screen.ok_or(WindowError::Unsupported(attr))?;
                    if !win.full_screen_settable {
                        return Err(WindowError::NotSettable(attr));
                    }
                    win.full_screen = Some(action == WindowAction::EnterFullScreen);
                }
                WindowAction::Close => match win.close_button {
                    None => return Err(WindowError::Unsupported(attr)),
                    Some(false) => return Err(WindowError::Disabled(attr)),
                    Some(true) => win.exists = win.asks_to_save,
                },
                WindowAction::Raise => {
                    if !win.raisable {
                        return Err(WindowError::Unsupported(attr));
                    }
                    win.main = true;
                }
            }
            Ok(())
        })?;
        lock(&self.state)
            .calls
            .push(format!("{} {action:?}", w.app));
        Ok(())
    }

    fn window_state(&self, w: &FakeWindowRef) -> Result<WindowState, WindowError> {
        self.with_window(w, |win| {
            Ok(if win.exists {
                WindowState {
                    exists: true,
                    minimized: win.minimized,
                    full_screen: win.full_screen,
                    main: Some(win.main),
                }
            } else {
                WindowState::GONE
            })
        })
    }

    fn set_hidden(&self, app: &AppId, hidden: bool) -> Result<(), WindowError> {
        let mut st = lock(&self.state);
        let a = st
            .apps
            .get_mut(app)
            .ok_or_else(|| WindowError::Source(RxError::AppNotFound(app.clone())))?;
        a.hidden.ok_or(WindowError::Unsupported("AXHidden"))?;
        a.hidden = Some(hidden);
        st.calls
            .push(format!("{app} {}", if hidden { "Hide" } else { "Unhide" }));
        Ok(())
    }

    fn is_hidden(&self, app: &AppId) -> Result<bool, WindowError> {
        lock(&self.state)
            .apps
            .get(app)
            .ok_or_else(|| WindowError::Source(RxError::AppNotFound(app.clone())))?
            .hidden
            .ok_or(WindowError::Unsupported("AXHidden"))
    }
}

/// An [`AxSource`] for tests: trees, events, menus and the process list
/// from `inner`, and `hidden(..)` and the window flags from a
/// [`FakeWindows`], so `hidden(app)`, `window.minimized` and
/// `window.full_screen` can be checked against a fake world.
#[derive(Debug)]
pub struct WithWindows<S: ?Sized> {
    /// Windows and hidden flags.
    pub windows: Arc<FakeWindows>,
    /// Everything else.
    pub inner: Arc<S>,
}

impl<S: AxSource + ?Sized> WithWindows<S> {
    /// `inner`, with windows and hidden flags from `windows`.
    pub fn new(inner: Arc<S>, windows: Arc<FakeWindows>) -> Self {
        WithWindows { windows, inner }
    }
}

impl<S: AxSource + ?Sized> AxSource for WithWindows<S> {
    fn trusted(&self) -> bool {
        self.inner.trusted()
    }

    fn frontmost(&self) -> Result<AppId, RxError> {
        self.inner.frontmost()
    }

    fn snapshot(&self, app: &AppId) -> Result<AxTree, RxError> {
        self.inner.snapshot(app)
    }

    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, RxError> {
        self.inner.subscribe(app)
    }

    fn menus(&self, app: &AppId) -> Result<Vec<MenuItem>, RxError> {
        self.inner.menus(app)
    }

    fn running(&self, app: &AppId) -> Result<bool, RxError> {
        self.inner.running(app)
    }

    /// From the fake: an app it does not know, or that does not report
    /// `AXHidden`, is an error (unknown).
    fn hidden(&self, app: &AppId) -> Result<bool, RxError> {
        self.windows.is_hidden(app).map_err(|e| match e {
            WindowError::Source(e) => e,
            other => RxError::Platform(other.to_string()),
        })
    }

    /// [`FakeWindows::front_window_flags`].
    fn window_flags(&self, app: &AppId) -> Result<Option<WindowFlags>, RxError> {
        self.windows.front_window_flags(app)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::{now_unix_ms, AxEventKind};
    use std::cell::Cell;
    use std::sync::mpsc;

    fn quiet() -> (mpsc::Sender<AxEvent>, Receiver<AxEvent>) {
        mpsc::channel()
    }

    #[test]
    fn minimize_then_restore_reads_the_post_state() {
        let app = AppId::from("notes");
        let f = FakeWindows::new().with_app("notes", vec![FakeWindow::default()]);
        let (_tx, rx) = quiet();
        let t = Duration::from_millis(50);
        let r = perform(&f, &app, WindowAction::Minimize, &rx, t).unwrap();
        assert!(matches!(r, Performed::Done(s) if s.minimized == Some(true)));
        // The minimized window is no longer a target, except for Restore.
        assert_eq!(
            f.target_window(&app, WindowAction::Minimize),
            Err(WindowError::NoWindow)
        );
        let r = perform(&f, &app, WindowAction::Restore, &rx, t).unwrap();
        assert_eq!(r.state().minimized, Some(false));
        assert_eq!(f.calls(), vec!["notes Minimize", "notes Restore"]);
    }

    #[test]
    fn a_goal_that_holds_is_not_acted_on() {
        let app = AppId::from("a");
        let win = FakeWindow {
            full_screen: Some(true),
            ..FakeWindow::default()
        };
        let f = FakeWindows::new().with_app("a", vec![win]);
        let (_tx, rx) = quiet();
        let r = perform(&f, &app, WindowAction::EnterFullScreen, &rx, Duration::ZERO).unwrap();
        assert!(matches!(r, Performed::AlreadyDone(_)));
        assert!(f.calls().is_empty());
    }

    #[test]
    fn missing_or_fixed_attributes_say_to_use_keys() {
        let app = AppId::from("a");
        let (_tx, rx) = quiet();
        let t = Duration::ZERO;
        let f = FakeWindows::new().with_app(
            "a",
            vec![FakeWindow {
                full_screen: None,
                minimizable: false,
                raisable: false,
                main: false,
                ..FakeWindow::default()
            }],
        );
        let e = perform(&f, &app, WindowAction::EnterFullScreen, &rx, t).unwrap_err();
        assert_eq!(e, WindowError::Unsupported("AXFullScreen"));
        assert!(e.keys_may_help());
        let e = perform(&f, &app, WindowAction::Minimize, &rx, t).unwrap_err();
        assert_eq!(e, WindowError::NotSettable("AXMinimized"));
        assert!(e.keys_may_help());
        let e = perform(&f, &app, WindowAction::Raise, &rx, t).unwrap_err();
        assert!(e.keys_may_help());
        assert!(f.calls().is_empty());
        // No window at all: keys would not help either.
        let f = FakeWindows::new().with_app("a", vec![]);
        let e = perform(&f, &app, WindowAction::Close, &rx, t).unwrap_err();
        assert_eq!(e, WindowError::NoWindow);
        assert!(!e.keys_may_help());
    }

    #[test]
    fn close_is_done_only_when_the_window_is_gone() {
        let app = AppId::from("a");
        let (_tx, rx) = quiet();
        let f = FakeWindows::new().with_app("a", vec![FakeWindow::default()]);
        let r = perform(&f, &app, WindowAction::Close, &rx, Duration::ZERO).unwrap();
        assert_eq!(*r.state(), WindowState::GONE);

        let saving = FakeWindow {
            asks_to_save: true,
            ..FakeWindow::default()
        };
        let f = FakeWindows::new().with_app("a", vec![saving]);
        let e = perform(
            &f,
            &app,
            WindowAction::Close,
            &rx,
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(matches!(e, WindowError::NotReached { last: Some(s) } if s.exists));
        assert!(
            !e.keys_may_help(),
            "never act twice once the action was made"
        );

        let disabled = FakeWindow {
            close_button: Some(false),
            ..FakeWindow::default()
        };
        let f = FakeWindows::new().with_app("a", vec![disabled]);
        let e = perform(&f, &app, WindowAction::Close, &rx, Duration::ZERO).unwrap_err();
        assert_eq!(e, WindowError::Disabled("AXCloseButton"));
    }

    #[test]
    fn hide_and_show_the_app() {
        let app = AppId::from("a");
        let (_tx, rx) = quiet();
        let f = FakeWindows::new().with_app("a", vec![FakeWindow::default()]);
        let t = Duration::ZERO;
        assert_eq!(
            perform_hide(&f, &app, true, &rx, t),
            Ok(Performed::Done(true))
        );
        assert_eq!(
            perform_hide(&f, &app, true, &rx, t),
            Ok(Performed::AlreadyDone(true))
        );
        assert_eq!(
            perform_hide(&f, &app, false, &rx, t),
            Ok(Performed::Done(false))
        );
        let unknown = AppId::from("b");
        assert!(matches!(
            perform_hide(&f, &unknown, true, &rx, t),
            Err(WindowError::Source(RxError::AppNotFound(_)))
        ));
    }

    #[test]
    fn done_is_unknown_without_the_flag() {
        let s = WindowState {
            exists: true,
            minimized: None,
            full_screen: Some(true),
            main: None,
        };
        assert_eq!(WindowAction::Minimize.done(&s), Truth::Unknown);
        assert_eq!(WindowAction::EnterFullScreen.done(&s), Truth::True);
        assert_eq!(WindowAction::ExitFullScreen.done(&s), Truth::False);
        assert_eq!(WindowAction::Raise.done(&s), Truth::Unknown);
        assert_eq!(
            WindowAction::Minimize.done(&WindowState::GONE),
            Truth::False
        );
        assert_eq!(WindowAction::Close.done(&WindowState::GONE), Truth::True);
    }

    #[test]
    fn settle_reads_again_on_an_event_not_by_polling() {
        let (tx, rx) = quiet();
        let reads = Cell::new(0);
        // No re-read marks, so the only ways to a second read are an event
        // or the deadline, and the deadline is reached only once `timeout`
        // has passed. The burst is queued during the first read, so it is
        // there however slowly this thread runs.
        let timeout = Duration::from_secs(60);
        let start = Instant::now();
        let (ok, last) = settle_at(
            || {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    for _ in 0..5 {
                        tx.send(AxEvent {
                            app: AppId::from("a"),
                            kind: AxEventKind::WindowChanged,
                            at: Instant::now(),
                            at_unix_ms: now_unix_ms(),
                        })
                        .unwrap();
                    }
                }
                Ok::<_, ()>(reads.get())
            },
            |n| *n >= 2,
            &rx,
            timeout,
            &[],
        );
        assert!(ok);
        assert_eq!(last, Some(2), "one read at the start, one for the burst");
        assert!(rx.try_recv().is_err(), "the whole burst was drained");
        // A read at the deadline would come at `timeout` or later.
        assert!(start.elapsed() < timeout, "woken by the event");
    }

    #[test]
    fn settle_without_events_reads_at_the_marks_only() {
        let (_tx, rx) = quiet();
        let reads = std::cell::RefCell::new(Vec::new());
        let start = Instant::now();
        let timeout = Duration::from_millis(500);
        let (ok, _) = settle(
            || {
                reads.borrow_mut().push(start.elapsed());
                Ok::<_, ()>(())
            },
            |_| false,
            &rx,
            timeout,
        );
        assert!(!ok);
        // At most the start, 150 ms, 400 ms and the deadline. A stalled
        // thread may wake once for marks already passed, so fewer is
        // possible; no read comes before its mark, and the last is at the
        // deadline.
        let reads = reads.into_inner();
        assert!((2..=4).contains(&reads.len()), "{reads:?}");
        assert!(*reads.last().unwrap() >= timeout, "{reads:?}");
        for (at, mark) in reads[1..].iter().zip(DEFAULT_REREADS) {
            assert!(*at >= mark.min(timeout), "{reads:?}");
        }
    }
}
