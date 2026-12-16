use crate::{AppId, AxTree, CancelToken, Predicate, StepAction};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use thiserror::Error;

/// How the executor delivers input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecMode {
    /// Log only. Nothing reaches any app. The default.
    #[default]
    DryRun,
    /// Act inside the target app. The pointer stays where it is.
    Background,
    /// Move the real pointer and press real keys.
    Drive,
}

/// How fast the executor moves. A speed mode changes pointer speed and the
/// pause between steps. It never changes a check, a timeout or the gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedMode {
    /// Slow enough to follow by eye.
    Deliberate,
    /// The default.
    #[default]
    Balanced,
    /// No pause beyond what the checks need.
    Fast,
}

/// One screen frame for the realtime tier 3 backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    /// When the frame was captured, in Unix milliseconds.
    pub captured_unix_ms: u64,
    /// Width in pixels after downscaling.
    pub width: u32,
    /// Height in pixels after downscaling.
    pub height: u32,
    /// Encoded image bytes.
    pub data: Vec<u8>,
    /// Encoding of `data`: `jpeg` or `png`.
    pub format: String,
}

/// Captures the screen. The platform end of the realtime backend.
///
/// A frame leaves the machine only inside a tier 3 session the user enabled.
pub trait FrameSource: Send + Sync {
    /// True when this process may capture the screen.
    fn permitted(&self) -> bool;

    /// Captures the app's window, or the whole screen when `app` is `None`,
    /// downscaled so the longer side is at most `max_side` pixels.
    fn capture(&self, app: Option<&AppId>, max_side: u32) -> Result<Frame, AxError>;
}

/// The accessibility layer failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AxError {
    /// The process has no accessibility permission.
    #[error("accessibility permission is not granted")]
    NotTrusted,
    /// The app is not running or not known.
    #[error("app {0} is not running")]
    AppNotFound(AppId),
    /// Several instances of the app run and none is pinned or the only one
    /// in front. Pin one process rather than guess.
    #[error("{instances} instances of {app} are running and none is pinned")]
    Ambiguous {
        /// The app.
        app: AppId,
        /// How many instances run.
        instances: usize,
    },
    /// The platform call failed.
    #[error("accessibility call failed: {0}")]
    Platform(String),
}

/// The kind of change an app reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxEventKind {
    /// Keyboard focus moved.
    FocusChanged,
    /// An element's value changed.
    ValueChanged,
    /// A title changed.
    TitleChanged,
    /// An element was created.
    Created,
    /// An element was destroyed.
    Destroyed,
    /// The focused or main window changed.
    WindowChanged,
    /// A selection or the set of selected rows changed.
    SelectionChanged,
    /// The app became frontmost or stopped being frontmost.
    AppActivation,
    /// Any other notification, by platform name.
    Other(String),
}

/// One change notification from an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxEvent {
    /// The app that reported it.
    pub app: AppId,
    /// What changed.
    pub kind: AxEventKind,
    /// When the notification arrived in this process, for measuring.
    pub at: Instant,
    /// The same moment on the wall clock, in Unix milliseconds.
    pub at_unix_ms: u64,
}

/// Reads accessibility trees and delivers change notifications.
pub trait AxSource: Send + Sync {
    /// True when this process may use the accessibility API.
    fn trusted(&self) -> bool;

    /// The frontmost app.
    fn frontmost(&self) -> Result<AppId, AxError>;

    /// A snapshot of the app's tree. Values of secure fields are never read.
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError>;

    /// Subscribes to the app's change notifications. Events arrive on the
    /// receiver until it is dropped. There is no polling behind this.
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError>;

    /// The leaf items of the app's menu bar, read from the menu bar alone
    /// (never the window tree), so it is quick and independent of how large
    /// the app's windows are. The app must be running. Sources that cannot
    /// read menus keep this default.
    fn menus(&self, _app: &AppId) -> Result<Vec<crate::MenuItem>, AxError> {
        Err(AxError::Platform("this source cannot read menus".into()))
    }

    /// Whether a process of the app is running, read from the process list
    /// and never from a tree. An error means "not known": a caller must not
    /// treat it as either answer. Sources that cannot tell keep this default.
    fn running(&self, _app: &AppId) -> Result<bool, AxError> {
        Err(AxError::Platform(
            "this source cannot tell whether an app is running".into(),
        ))
    }

    /// Whether the app is hidden, read from the app itself and never from
    /// a tree. Answers `hidden(app)`. An error means "not known" (the read
    /// failed, the app does not report it, the app is not running): a
    /// caller must not treat it as either answer. Sources that cannot tell
    /// keep this default.
    fn hidden(&self, _app: &AppId) -> Result<bool, AxError> {
        Err(AxError::Platform(
            "this source cannot tell whether an app is hidden".into(),
        ))
    }

    /// The flags of the app's front window: its focused window, else its
    /// main window, else the first window of its window list (a minimized
    /// window included, so a window just minimized still answers). Answers
    /// `window.minimized` and `window.full_screen`.
    ///
    /// `Ok(None)` when the app has no window at all, read as such. An error
    /// means "not known". With several windows, minimizing the front one
    /// moves focus to the next, which is then the one read: a step that
    /// must follow one window uses a direct window action instead. Sources
    /// that cannot tell keep this default.
    fn window_flags(&self, _app: &AppId) -> Result<Option<WindowFlags>, AxError> {
        Err(AxError::Platform(
            "this source cannot read window flags".into(),
        ))
    }
}

/// The state flags of one window, as [`AxSource::window_flags`] reads them.
/// No position and no size. `None` in a flag: the window does not report
/// it or the read failed, which is unknown, never false.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowFlags {
    /// The window is minimized to the Dock.
    #[serde(default)]
    pub minimized: Option<bool>,
    /// The window is in full screen.
    #[serde(default)]
    pub full_screen: Option<bool>,
}

/// The executor could not perform an action.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ActError {
    /// This sink has no way to perform the action, so the next route applies.
    #[error("no route for this action: {0}")]
    Unsupported(String),
    /// The element the action addresses is not in the tree.
    #[error("element not found: {0}")]
    NotFound(String),
    /// The action is malformed, for example a bad key chord.
    #[error("invalid action: {0}")]
    Invalid(String),
    /// The kill switch fired or the user took over.
    #[error("stopped by the user")]
    Stopped,
    /// The safety gate asked for a confirmation and it was not given.
    #[error("not confirmed: {0}")]
    NotConfirmed(String),
    /// Live input was asked for and the stop key cannot be monitored.
    #[error("refusing to act live: the stop key cannot be monitored")]
    NoKillSwitch,
    /// The platform call failed.
    #[error("platform error: {0}")]
    Platform(String),
}

/// Delivers one rendered action to an app. The platform end of the executor.
///
/// A sink never decides anything: gating, modes, the ladder and the kill
/// switch are the executor's job. A sink is never called in dry-run mode.
pub trait InputSink: Send + Sync {
    /// Performs the action. `app` is the target app when it is known.
    /// `background` is true when the pointer and the frontmost app must stay
    /// as they are.
    ///
    /// Returns [`ActError::Unsupported`] when this sink has no means for the
    /// action, so the executor can try the next route.
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError>;
}

/// The result of waiting for a postcondition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// The predicate became true.
    Passed {
        /// Time from the start of the wait to the app event that made it
        /// true. Zero when it was already true. This is app response time.
        app_response: Duration,
        /// Time from that event to the verdict. This is the check cost.
        feedback: Duration,
    },
    /// The predicate was still false at the timeout.
    TimedOut,
    /// The wait was cancelled.
    Cancelled,
    /// The tree could not be read.
    Error(AxError),
}

impl CheckOutcome {
    /// True when the predicate became true.
    pub fn passed(&self) -> bool {
        matches!(self, CheckOutcome::Passed { .. })
    }
}

/// Waits for a postcondition. No model, no polling, no screenshot.
pub trait Checker: Send + Sync {
    /// Evaluates the predicate now, then again each time the app reports a
    /// change, until it is true, the timeout passes or the token is cancelled.
    fn wait_for(
        &self,
        app: &AppId,
        predicate: &Predicate,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> CheckOutcome;
}

/// Watches for the user's stop key and for user input.
pub trait KillSwitch: Send + Sync {
    /// True when the stop key (Esc twice) can be monitored. The executor
    /// refuses to act live when this is false.
    fn can_monitor(&self) -> bool;

    /// True once the user has pressed the stop key. Stays true until
    /// [`KillSwitch::reset`].
    fn stop_requested(&self) -> bool;

    /// True when the user touched the keyboard or pointer within `window`.
    /// In drive mode this pauses the agent.
    fn user_active_within(&self, window: Duration) -> bool;

    /// Clears a stop request, before a new run.
    fn reset(&self);
}
