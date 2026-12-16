//! The macOS side: permissions, which apps run, the hidden launch used by
//! phase 1, quitting what the trial launched, and the real executor.
//!
//! Launching hidden and quitting go through `reflex-act`'s `AppControl`
//! (the PREPARE path of amendment 2): no window comes forward and no input
//! is posted. Every visible action goes through [`Executor`] built here
//! with the real `WordGate`, `EventChecker` and `MacKillSwitch`.

use crate::confirm::TrialConfirmer;
use reflex_act::mac::{accessibility_trusted, input_monitoring_permitted, MacInput, MacKillSwitch};
use reflex_act::{AppControl, Executor, MemoryRecorder};
use reflex_ax::{EventChecker, MacAx};
use reflex_gate::WordGate;
use reflex_types::{AppId, AxSource, AxTree, ExecMode, SpeedMode};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Permissions this process holds. Read only, never prompted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    /// Accessibility (`AXIsProcessTrusted`).
    pub accessibility: bool,
    /// Input Monitoring (`CGPreflightListenEventAccess`).
    pub input_monitoring: bool,
}

/// Reads the permissions.
pub fn permissions() -> Permissions {
    Permissions {
        accessibility: accessibility_trusted(),
        input_monitoring: input_monitoring_permitted(),
    }
}

/// The real parts: accessibility reader, input sink and app control, kill
/// switch.
pub struct Host {
    /// The accessibility reader, shared with the checker.
    pub ax: Arc<MacAx>,
    /// The input sink and app control.
    pub input: Arc<MacInput>,
    /// Esc twice stops; started lazily for the executor.
    kill: Option<Arc<MacKillSwitch>>,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// Default `MacAx` limits on both the reader and the sink, so paths
    /// match.
    pub fn new() -> Self {
        Self::with_config(reflex_ax::MacAxConfig::default())
    }

    /// The same parts with other tree limits, on the reader and the sink.
    pub fn with_config(config: reflex_ax::MacAxConfig) -> Self {
        let ax = Arc::new(MacAx::with_config(config));
        let input = Arc::new(MacInput::new().with_ax_config(ax.config()));
        Host {
            ax,
            input,
            kill: None,
        }
    }

    /// Ties the fixture to this crate's own copy (rule 11 of the plan):
    /// launches, quits and keyboard input reach only that bundle. Call
    /// [`Host::pin_fixture_pid`] once it runs, so the reader reads only it.
    pub fn pin_fixture(&self, bundle_path: &std::path::Path) {
        self.input.pin_bundle("dev.reflex.fixture", bundle_path);
    }

    /// Pins the reader and the sink to the running copy of the pinned
    /// fixture bundle. Returns its pid.
    pub fn pin_fixture_pid(&self) -> Option<i32> {
        let pid = self.input.pid("dev.reflex.fixture").ok()?;
        self.input.pin_process("dev.reflex.fixture", pid);
        self.ax.pin_process("dev.reflex.fixture", pid);
        Some(pid)
    }

    /// True when an instance of the app runs.
    pub fn is_running(&self, bundle_id: &str) -> bool {
        self.input
            .is_running(&AppId::from(bundle_id))
            .unwrap_or(false)
    }

    /// The frontmost app's bundle id (or registered short name).
    pub fn frontmost(&self) -> Option<AppId> {
        self.ax.frontmost().ok()
    }

    /// Starts the app hidden, without activating it (amendment 2 PREPARE
    /// path), then waits until a snapshot shows a window. Returns the time
    /// to that snapshot, or `None` when it did not come within `timeout`.
    pub fn launch_hidden(
        &self,
        bundle_id: &str,
        timeout: Duration,
    ) -> Result<Option<Duration>, String> {
        let app = AppId::from(bundle_id);
        let t0 = Instant::now();
        self.input
            .launch_hidden(&app)
            .map_err(|e| format!("hidden launch refused: {}", act_error_kind(&e)))?;
        Ok(self.wait_window(&app, t0, timeout))
    }

    /// Waits until a snapshot of `app` holds a window, polling every 100
    /// ms. This harness polls; Reflex's checker does not.
    pub fn wait_window(&self, app: &AppId, t0: Instant, timeout: Duration) -> Option<Duration> {
        while t0.elapsed() < timeout {
            if app.as_str() == "dev.reflex.fixture" {
                // Read only this crate's own copy (rule 11).
                self.pin_fixture_pid();
            }
            if let Ok(tree) = self.ax.snapshot(app) {
                if has_window(&tree) {
                    return Some(t0.elapsed());
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        None
    }

    /// Asks the app to quit normally (never forced) and waits up to
    /// `timeout` for it to go. Only ever called for an app this trial
    /// launched. True when it is gone.
    pub fn quit_and_wait(&self, bundle_id: &str, timeout: Duration) -> bool {
        let app = AppId::from(bundle_id);
        if self.input.quit(&app).is_err() {
            return false;
        }
        let t0 = Instant::now();
        while t0.elapsed() < timeout {
            if !self.is_running(bundle_id) {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// The real executor in `mode`, with the real gate, checker and kill
    /// switch, the given confirmer, and a memory recorder.
    pub fn executor(
        &mut self,
        mode: ExecMode,
        confirmer: Arc<TrialConfirmer>,
        recorder: Arc<MemoryRecorder>,
    ) -> Executor {
        let kill = self
            .kill
            .get_or_insert_with(|| Arc::new(MacKillSwitch::start()))
            .clone();
        let source: Arc<dyn AxSource> = self.ax.clone();
        Executor::builder(
            self.input.clone(),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            Arc::new(WordGate::new()),
            confirmer,
            kill,
        )
        .mode(mode)
        .speed(SpeedMode::Balanced)
        .recorder(recorder)
        .apps(self.input.clone())
        .build()
    }
}

/// True when the tree holds a window.
pub fn has_window(tree: &AxTree) -> bool {
    tree.root
        .find(&reflex_types::Selector::role("Window"))
        .is_some()
}

/// An [`reflex_types::ActError`] as a kind word, never its message.
pub fn act_error_kind(e: &reflex_types::ActError) -> &'static str {
    use reflex_types::ActError as E;
    match e {
        E::Unsupported(_) => "unsupported",
        E::NotFound(_) => "not_found",
        E::Invalid(_) => "invalid",
        E::Stopped => "stopped",
        E::NotConfirmed(_) => "not_confirmed",
        E::NoKillSwitch => "no_kill_switch",
        E::Platform(_) => "platform",
    }
}
