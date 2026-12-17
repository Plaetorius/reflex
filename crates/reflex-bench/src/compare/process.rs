//! The real [`Host`] of `compare run`: the one file of this crate that
//! starts processes (`tests/no_real_input.rs` allows it here and nowhere
//! else). It never posts input itself and never reads an accessibility
//! tree itself. It starts:
//!
//! - the agent: `reflex run --real <request>`, or the human's
//!   `--external-cmd` template with `{request}` filled;
//! - the check: the human's `--check-cmd` template with `{app}` and
//!   `{predicate}` filled; exit status 0 means the predicate holds, 1 that
//!   it does not, anything else is an error;
//! - setup and cleanup: `open -b <bundle id>` and `reflex run --real
//!   <request>`.
//!
//! Every child gets no stdin (a confirmation prompt reads end of input and
//! declines) and its output is discarded, so nothing an app shows is
//! recorded. Nothing is passed through a shell.
//!
//! Only `compare run` builds one, and only after `--i-am-at-the-keyboard`.

use super::run::{fill_template, AgentStatus, Host};
use super::tasks::Step;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long one check may take before it counts as an error.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// How long one `reflex run` setup or cleanup step may take.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// Starts the agent, the checker and the setup steps as processes.
pub struct ProcessHost {
    start: Instant,
    reflex: Vec<String>,
    agent: Vec<String>,
    checker: Vec<String>,
    ledger: Option<PathBuf>,
    child: Option<Child>,
    status: Option<bool>,
}

impl ProcessHost {
    /// `reflex` is the Reflex binary's argv prefix (the program alone);
    /// `agent` and `checker` are split templates. `ledger` is Reflex's
    /// spend ledger.
    pub fn new(
        reflex: Vec<String>,
        agent: Vec<String>,
        checker: Vec<String>,
        ledger: Option<PathBuf>,
    ) -> ProcessHost {
        ProcessHost {
            start: Instant::now(),
            reflex,
            agent,
            checker,
            ledger,
            child: None,
            status: None,
        }
    }

    fn command(argv: &[String]) -> Result<Command, String> {
        let (prog, args) = argv.split_first().ok_or("empty command")?;
        let mut c = Command::new(prog);
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok(c)
    }

    /// Runs a command to its end, killing it after `limit`. `Ok(code)`.
    fn run_to_end(argv: &[String], limit: Duration) -> Result<Option<i32>, String> {
        let name = argv
            .first()
            .map(|p| crate::log::shown_path(std::path::Path::new(p)))
            .unwrap_or_default();
        let mut child = Self::command(argv)?
            .spawn()
            .map_err(|e| format!("{name}: {e}"))?;
        let t = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return Ok(s.code()),
                Ok(None) if t.elapsed() >= limit => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{name}: no answer within {} s", limit.as_secs()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("{name}: {e}")),
            }
        }
    }
}

impl Host for ProcessHost {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn unix_ms(&self) -> u64 {
        reflex_types::now_unix_ms()
    }

    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }

    fn start_agent(&mut self, request: &str) -> Result<(), String> {
        self.stop_agent();
        let argv = fill_template(&self.agent, &[("request", request)]);
        let child = Self::command(&argv)?
            .spawn()
            .map_err(|e| format!("the agent did not start: {e}"))?;
        self.child = Some(child);
        self.status = None;
        Ok(())
    }

    fn agent_status(&mut self) -> AgentStatus {
        if let Some(ok) = self.status {
            return AgentStatus::Exited { ok };
        }
        let Some(child) = self.child.as_mut() else {
            return AgentStatus::Exited { ok: false };
        };
        match child.try_wait() {
            Ok(None) => AgentStatus::Running,
            Ok(Some(s)) => {
                self.status = Some(s.success());
                self.child = None;
                AgentStatus::Exited { ok: s.success() }
            }
            Err(_) => {
                self.status = Some(false);
                self.child = None;
                AgentStatus::Exited { ok: false }
            }
        }
    }

    fn stop_agent(&mut self) {
        if let Some(mut c) = self.child.take() {
            if let Ok(None) = c.try_wait() {
                let _ = c.kill();
            }
            let _ = c.wait();
        }
    }

    fn check(&mut self, app: &str, predicate: &str) -> Result<bool, String> {
        let argv = fill_template(&self.checker, &[("app", app), ("predicate", predicate)]);
        match Self::run_to_end(&argv, CHECK_TIMEOUT)? {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            other => Err(format!("check command exited with {other:?}")),
        }
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Open(bundle) => {
                let argv = vec!["/usr/bin/open".to_owned(), "-b".to_owned(), bundle.clone()];
                match Self::run_to_end(&argv, STEP_TIMEOUT)? {
                    Some(0) => Ok(()),
                    other => Err(format!("open -b {bundle} exited with {other:?}")),
                }
            }
            Step::Reflex(request) => {
                let mut argv = self.reflex.clone();
                argv.extend(["run".to_owned(), "--real".to_owned(), request.clone()]);
                match Self::run_to_end(&argv, STEP_TIMEOUT)? {
                    Some(0) => Ok(()),
                    other => Err(format!("reflex run {request:?} exited with {other:?}")),
                }
            }
            Step::WaitMs(ms) => {
                std::thread::sleep(Duration::from_millis(*ms));
                Ok(())
            }
            Step::Leave(_) => Ok(()),
        }
    }

    fn reflex_spend(&mut self, from_unix_ms: u64, to_unix_ms: u64) -> Result<f64, String> {
        let Some(path) = &self.ledger else {
            return Err("no spend ledger path (HOME is not set)".into());
        };
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            // No ledger yet: nothing was ever spent.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return Err("the spend ledger cannot be read".into()),
        };
        super::run::ledger_spend(&text, from_unix_ms, to_unix_ms)
    }
}

impl Drop for ProcessHost {
    fn drop(&mut self) {
        self.stop_agent();
    }
}
