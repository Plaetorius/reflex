//! Tunable durations of the executor.

use reflex_types::SpeedMode;
use std::time::Duration;

/// Check timeout used when a step gives no `timeout_ms`: 2000 ms.
pub const DEFAULT_CHECK_TIMEOUT: Duration = Duration::from_millis(2000);

/// Check timeout for a `launch` or `open` step without `timeout_ms`, and
/// for the routine's goal after one was delivered: long enough for an app
/// to start cold (the same 15 s the Mac input waits for LaunchServices to
/// report a launch). A check that passes sooner ends sooner.
pub const DEFAULT_LAUNCH_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// In drive mode, the user counts as active when they touched the keyboard
/// or pointer within this window: 500 ms.
pub const DEFAULT_USER_IDLE_WINDOW: Duration = Duration::from_millis(500);

/// How often a pause re-checks the stop key, the cancel token and user
/// activity: 20 ms.
pub const DEFAULT_POLL: Duration = Duration::from_millis(20);

/// Most times the gate runs again when the state keeps changing between the
/// gate and delivery, before the step gives up as stopped: 3.
pub const DEFAULT_MAX_REGATES: u32 = 3;

/// Pause after a step in [`SpeedMode::Balanced`]: 150 ms.
pub const DEFAULT_BALANCED_PAUSE: Duration = Duration::from_millis(150);

/// Pause after a step in [`SpeedMode::Deliberate`]: 600 ms.
pub const DEFAULT_DELIBERATE_PAUSE: Duration = Duration::from_millis(600);

/// The pause between two steps for each speed mode.
///
/// A pause is added after a step's check has finished. It never replaces,
/// shortens or lengthens a check or its timeout, and it is skipped in dry
/// run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pauses {
    /// [`SpeedMode::Fast`]. Zero by default.
    pub fast: Duration,
    /// [`SpeedMode::Balanced`]. [`DEFAULT_BALANCED_PAUSE`] by default.
    pub balanced: Duration,
    /// [`SpeedMode::Deliberate`]. [`DEFAULT_DELIBERATE_PAUSE`] by default.
    pub deliberate: Duration,
}

impl Default for Pauses {
    fn default() -> Self {
        Pauses {
            fast: Duration::ZERO,
            balanced: DEFAULT_BALANCED_PAUSE,
            deliberate: DEFAULT_DELIBERATE_PAUSE,
        }
    }
}

impl Pauses {
    /// The pause for a speed mode.
    pub fn for_speed(&self, speed: SpeedMode) -> Duration {
        match speed {
            SpeedMode::Fast => self.fast,
            SpeedMode::Balanced => self.balanced,
            SpeedMode::Deliberate => self.deliberate,
        }
    }
}

/// Durations the executor uses. None of them depends on the speed mode
/// except [`ExecConfig::pauses`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecConfig {
    /// Check timeout for a step without `timeout_ms`.
    pub check_timeout: Duration,
    /// Check timeout for a `launch` or `open` step without `timeout_ms`,
    /// and for the goal of a run that delivered one (a cold app start).
    /// Never shorter than `check_timeout`.
    pub launch_check_timeout: Duration,
    /// Drive mode pauses while the user was active within this window.
    pub user_idle_window: Duration,
    /// Re-check interval while paused for user activity or between steps.
    pub poll: Duration,
    /// Pause between steps per speed mode.
    pub pauses: Pauses,
    /// Most re-gates per step when the state changes between the gate and
    /// delivery. One more change and the step is stopped.
    pub max_regates: u32,
    /// Whether `click` steps (pixel clicks) may run. Off by default (the
    /// MVP configuration, D30): a `click` step is then refused before the
    /// gate with [`crate::ExecError::ClickDisabled`] and nothing moves the
    /// pointer.
    pub allow_click: bool,
}

impl Default for ExecConfig {
    fn default() -> Self {
        ExecConfig {
            check_timeout: DEFAULT_CHECK_TIMEOUT,
            launch_check_timeout: DEFAULT_LAUNCH_CHECK_TIMEOUT,
            user_idle_window: DEFAULT_USER_IDLE_WINDOW,
            poll: DEFAULT_POLL,
            pauses: Pauses::default(),
            max_regates: DEFAULT_MAX_REGATES,
            allow_click: false,
        }
    }
}
