//! The real [`Host`] of `compare run`: the one file of this crate that
//! starts processes (`tests/no_real_input.rs` allows it here and nowhere
//! else). It never posts input itself and never reads an accessibility
//! tree itself. It starts:
//!
//! - the agent: `reflex run --real <request>`, or the human's
//!   `--external-cmd` template with `{request}` filled;
//! - the check: the human's `--check-cmd` template with `{app}` and
//!   `{predicate}` filled; exit status 0 means the predicate holds, 1 that
//!   it does not, 3 that it cannot be told (unknown), anything else is an
//!   error;
//! - the snapshot, when asked: `--snapshot-cmd` with `{app}` filled;
//! - setup and cleanup: `open -b <bundle id> [path or url]`, `open
//!   x-apple.systempreferences:<pane>`, `open -R <bench path>`, and
//!   `/usr/bin/osascript` with one of three fixed scripts ([`MENU_SCRIPT`],
//!   [`KEY_SCRIPT`], [`NOTE_SCRIPT`]) whose names and text come in as
//!   arguments, never as script text. (`reflex run --real` setup steps are
//!   refused on load: setup must not depend on an agent.)
//!
//! It also writes, reads and removes files inside the bench folder
//! (`super::bench`, which refuses any path outside it).
//!
//! Every child gets no stdin (a confirmation prompt reads end of input and
//! declines). The agent's and the check's output go to scratch files in the
//! system temp folder, read back for `expect_output` and the run
//! directory's artifacts. Nothing is passed through a shell.
//!
//! Only `compare run` builds one, and only after `--i-am-at-the-keyboard`.

use super::run::{fill_template, AgentOutput, AgentStatus, Host};
use super::tasks::{FileCheck, Step, SAFARI_APP};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// How long one check may take before it counts as an error, unless
/// `--check-timeout-s` says otherwise. Above `reflex-trials check`'s own
/// read budget (10 s) plus its targeted read and process start.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long one `reflex run` setup or cleanup step may take.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// The first argument after the script, always this literal: osascript
/// stops reading options at the first argument that is not one, so no
/// task text after it can be taken for an option. Every script skips it.
pub const OSA_FIRST_ARG: &str = "reflex-bench";

/// Clicks a menu item by path. argv: [`OSA_FIRST_ARG`], bundle id, the
/// "unless" name (empty for none), then the path. No error when the item is absent or the
/// "unless" item is present (the state is already right).
pub const MENU_SCRIPT: &str = r#"on run argv
  set bid to item 2 of argv
  set unlessName to item 3 of argv
  set itemPath to items 4 thru -1 of argv
  set n to count of itemPath
  tell application "System Events"
    set p to first application process whose bundle identifier is bid
    set frontmost of p to true
    delay 0.2
    if not (exists menu bar item (item 1 of itemPath) of menu bar 1 of p) then return "absent"
    set m to menu 1 of menu bar item (item 1 of itemPath) of menu bar 1 of p
    repeat with i from 2 to n - 1
      if not (exists menu item (item i of itemPath) of m) then return "absent"
      set m to menu 1 of menu item (item i of itemPath) of m
    end repeat
    if unlessName is not "" then
      if exists menu item unlessName of m then return "already"
    end if
    if not (exists menu item (item n of itemPath) of m) then return "absent"
    click menu item (item n of itemPath) of m
    return "clicked"
  end tell
end run"#;

/// Presses a shortcut. argv: [`OSA_FIRST_ARG`], bundle id, the key, then
/// modifiers in System
/// Events' words (command, option, control, shift).
pub const KEY_SCRIPT: &str = r#"on run argv
  set bid to item 2 of argv
  set k to item 3 of argv
  set mods to {}
  repeat with i from 4 to count of argv
    set w to item i of argv
    if w is "command" then set end of mods to command down
    if w is "option" then set end of mods to option down
    if w is "control" then set end of mods to control down
    if w is "shift" then set end of mods to shift down
  end repeat
  tell application "System Events"
    set p to first application process whose bundle identifier is bid
    set frontmost of p to true
    delay 0.2
    keystroke k using mods
  end tell
end run"#;

/// Makes a note in the Notes folder "Reflex Bench" and shows it. argv:
/// [`OSA_FIRST_ARG`], the text.
pub const NOTE_SCRIPT: &str = r#"on run argv
  tell application id "com.apple.Notes"
    set n to make new note at folder "Reflex Bench" with properties {body:item 2 of argv}
    show n
  end tell
end run"#;

/// The full osascript argv of a menu, key or new-note step:
/// `/usr/bin/osascript -e <fixed script> reflex-bench <task data…>`.
/// None for any other step.
pub fn osascript_argv(step: &Step) -> Result<Option<Vec<String>>, String> {
    let (script, data): (&str, Vec<String>) = match step {
        Step::Menu {
            app,
            path,
            unless_menu,
        } => {
            let mut a = vec![app.clone(), unless_menu.clone().unwrap_or_default()];
            a.extend(path.iter().cloned());
            (MENU_SCRIPT, a)
        }
        Step::Key { app, chord } => {
            let (mods, key) = super::tasks::parse_chord(chord)?;
            let mut a = vec![app.clone(), key.to_string()];
            a.extend(mods.iter().map(|m| (*m).to_owned()));
            (KEY_SCRIPT, a)
        }
        Step::NewNote(text) => (NOTE_SCRIPT, vec![text.clone()]),
        _ => return Ok(None),
    };
    let mut argv = vec![
        "/usr/bin/osascript".to_owned(),
        "-e".to_owned(),
        script.to_owned(),
        OSA_FIRST_ARG.to_owned(),
    ];
    argv.extend(data);
    Ok(Some(argv))
}

/// `obsidian://open?path=<the absolute path, percent-encoded>`.
pub fn obsidian_link(p: &Path) -> String {
    let mut enc = String::new();
    for b in p.display().to_string().bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("obsidian://open?path={enc}")
}

/// Optional extras of a real host.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    /// `--snapshot-cmd`, split, with `{app}`.
    pub snapshot: Option<Vec<String>>,
    /// `--reflex-log-dir`.
    pub reflex_log_dir: Option<PathBuf>,
    /// `--external-log-glob`: a folder and a file-name pattern (`*`, `?`).
    pub external_log_glob: Option<String>,
    /// The bench folder.
    pub bench_root: Option<PathBuf>,
    /// `--reflex-args`: added to every `reflex run` of setup and cleanup
    /// (the agent's own command has them already).
    pub reflex_args: Vec<String>,
    /// `--check-timeout-s`; [`CHECK_TIMEOUT`] when not given.
    pub check_timeout: Option<Duration>,
}

/// Starts the agent, the checker and the setup steps as processes.
pub struct ProcessHost {
    start: Instant,
    reflex: Vec<String>,
    agent: Vec<String>,
    checker: Vec<String>,
    ledger: Option<PathBuf>,
    extras: Extras,
    scratch: PathBuf,
    child: Option<Child>,
    status: Option<(bool, Option<i32>)>,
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
        extras: Extras,
    ) -> ProcessHost {
        let scratch =
            std::env::temp_dir().join(format!("reflex-bench-compare-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&scratch);
        ProcessHost {
            start: Instant::now(),
            reflex,
            agent,
            checker,
            ledger,
            extras,
            scratch,
            child: None,
            status: None,
        }
    }

    fn scratch(&self, name: &str) -> PathBuf {
        self.scratch.join(name)
    }

    fn command(argv: &[String], out: Option<(&Path, &Path)>) -> Result<Command, String> {
        let (prog, args) = argv.split_first().ok_or("empty command")?;
        let mut c = Command::new(prog);
        c.args(args).stdin(Stdio::null());
        match out {
            Some((o, e)) => {
                let o = File::create(o).map_err(|x| x.to_string())?;
                let e = File::create(e).map_err(|x| x.to_string())?;
                c.stdout(o).stderr(e);
            }
            None => {
                c.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        Ok(c)
    }

    /// Runs a command to its end, killing it after `limit`. `Ok(code)`.
    fn run_to_end(
        argv: &[String],
        limit: Duration,
        out: Option<(&Path, &Path)>,
    ) -> Result<Option<i32>, String> {
        let name = argv
            .first()
            .map(|p| crate::log::shown_path(Path::new(p)))
            .unwrap_or_default();
        let mut child = Self::command(argv, out)?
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

    fn open(args: Vec<String>) -> Result<(), String> {
        let mut argv = vec!["/usr/bin/open".to_owned()];
        argv.extend(args);
        match Self::run_to_end(&argv, STEP_TIMEOUT, None)? {
            Some(0) => Ok(()),
            other => Err(format!("open exited with {other:?}")),
        }
    }

    /// Runs a step's fixed script with `osascript` ([`osascript_argv`]),
    /// the names passed as arguments (`on run argv`), never put into the
    /// script text.
    fn osascript(argv: &[String]) -> Result<(), String> {
        match Self::run_to_end(argv, STEP_TIMEOUT, None)? {
            Some(0) => Ok(()),
            other => Err(format!("osascript exited with {other:?}")),
        }
    }

    fn bench(&self) -> Result<&Path, String> {
        self.extras
            .bench_root
            .as_deref()
            .ok_or_else(|| "no bench folder (HOME is not set)".to_owned())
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
        let (o, e) = (self.scratch("agent.out"), self.scratch("agent.err"));
        let child = Self::command(&argv, Some((&o, &e)))?
            .spawn()
            .map_err(|e| format!("the agent did not start: {e}"))?;
        self.child = Some(child);
        self.status = None;
        Ok(())
    }

    fn agent_status(&mut self) -> AgentStatus {
        if let Some((ok, _)) = self.status {
            return AgentStatus::Exited { ok };
        }
        let Some(child) = self.child.as_mut() else {
            return AgentStatus::Exited { ok: false };
        };
        match child.try_wait() {
            Ok(None) => AgentStatus::Running,
            Ok(Some(s)) => {
                self.status = Some((s.success(), s.code()));
                self.child = None;
                AgentStatus::Exited { ok: s.success() }
            }
            Err(_) => {
                self.status = Some((false, None));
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

    fn check(&mut self, app: &str, predicate: &str) -> Result<Option<bool>, String> {
        let argv = fill_template(&self.checker, &[("app", app), ("predicate", predicate)]);
        let (o, e) = (self.scratch("check.out"), self.scratch("check.err"));
        let limit = self.extras.check_timeout.unwrap_or(CHECK_TIMEOUT);
        match Self::run_to_end(&argv, limit, Some((&o, &e)))? {
            Some(0) => Ok(Some(true)),
            Some(1) => Ok(Some(false)),
            Some(3) => Ok(None),
            other => Err(format!("check command exited with {other:?}")),
        }
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Open(bundle) => Self::open(vec!["-b".into(), bundle.clone()]),
            Step::OpenUrl(url) if url.starts_with(super::tasks::PANE_SCHEME) => {
                // A System Settings pane, re-serialised; `open` routes it
                // by its scheme to System Settings.
                Self::open(vec![super::tasks::pane_url(url)?])
            }
            Step::OpenUrl(url) => {
                // Checked again here, and only the re-serialised form is
                // passed on.
                let url = super::tasks::safe_url(url)?;
                Self::open(vec!["-b".into(), SAFARI_APP.into(), url])
            }
            Step::Reflex(request) => {
                let mut argv = self.reflex.clone();
                argv.extend(["run".to_owned(), "--real".to_owned()]);
                argv.extend(self.extras.reflex_args.iter().cloned());
                argv.push(request.clone());
                match Self::run_to_end(&argv, STEP_TIMEOUT, None)? {
                    Some(0) => Ok(()),
                    other => Err(format!("reflex run {request:?} exited with {other:?}")),
                }
            }
            Step::WaitMs(ms) => {
                std::thread::sleep(Duration::from_millis(*ms));
                Ok(())
            }
            Step::Leave(_) => Ok(()),
            Step::BenchFile { path, text } => super::bench::write_file(self.bench()?, path, text),
            Step::BenchDir(path) => super::bench::make_dir(self.bench()?, path),
            Step::RemoveBench(path) => super::bench::remove(self.bench()?, path),
            Step::OpenBench { path, app } if app == "md.obsidian" && path.ends_with(".md") => {
                // Obsidian opens a note of an open vault from its own link
                // (`obsidian://open?path=`), more surely than from `open -b`.
                let p = super::bench::resolve(self.bench()?, path)?;
                Self::open(vec![obsidian_link(&p)])
            }
            Step::OpenBench { path, app } => {
                let p = super::bench::open_path(self.bench()?, path)?;
                Self::open(vec!["-b".into(), app.clone(), p.display().to_string()])
            }
            Step::RevealBench(path) => {
                let p = super::bench::resolve(self.bench()?, path)?;
                Self::open(vec!["-R".into(), p.display().to_string()])
            }
            Step::Menu { .. } | Step::Key { .. } | Step::NewNote(_) => {
                let argv = osascript_argv(step)?.ok_or("not an osascript step")?;
                Self::osascript(&argv)
            }
            Step::WaitUntil { .. } => Err("wait_until is run by the runner, not the host".into()),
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

    fn files(&mut self, checks: &[FileCheck]) -> Result<bool, String> {
        super::bench::files_hold(self.bench()?, checks)
    }

    fn output_so_far(&mut self) -> String {
        String::from_utf8_lossy(&std::fs::read(self.scratch("agent.out")).unwrap_or_default())
            .into_owned()
    }

    fn take_output(&mut self) -> AgentOutput {
        let out = AgentOutput {
            stdout: std::fs::read(self.scratch("agent.out")).unwrap_or_default(),
            stderr: std::fs::read(self.scratch("agent.err")).unwrap_or_default(),
            exit_code: self.status.and_then(|(_, c)| c),
        };
        let _ = std::fs::remove_file(self.scratch("agent.out"));
        let _ = std::fs::remove_file(self.scratch("agent.err"));
        out
    }

    fn last_check_output(&mut self) -> String {
        let read = |n: &str| std::fs::read(self.scratch(n)).unwrap_or_default();
        let mut s = String::from_utf8_lossy(&read("check.out")).into_owned();
        let err = read("check.err");
        if !err.is_empty() {
            s.push_str("\n--- stderr ---\n");
            s.push_str(&String::from_utf8_lossy(&err));
        }
        s
    }

    fn snapshot(&mut self, app: &str) -> Option<String> {
        let argv = fill_template(self.extras.snapshot.as_ref()?, &[("app", app)]);
        let (o, e) = (self.scratch("snap.out"), self.scratch("snap.err"));
        let limit = self.extras.check_timeout.unwrap_or(CHECK_TIMEOUT);
        let code = Self::run_to_end(&argv, limit, Some((&o, &e)));
        let text = String::from_utf8_lossy(&std::fs::read(&o).unwrap_or_default()).into_owned();
        Some(match code {
            Ok(Some(0)) => text,
            other => format!("(snapshot command: {other:?})\n{text}"),
        })
    }

    fn reflex_log(&mut self, from_unix_ms: u64, to_unix_ms: u64) -> Option<String> {
        let dir = self.extras.reflex_log_dir.as_ref()?;
        let mut out = String::new();
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        entries.sort();
        for p in entries {
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let lines = super::rundir::lines_in_window(&text, from_unix_ms, to_unix_ms);
            if !lines.is_empty() {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                out.push_str(&format!("# {name}\n{lines}"));
            }
        }
        Some(out)
    }

    fn external_logs(&mut self, from_unix_ms: u64, to_unix_ms: u64) -> Vec<(String, Vec<u8>)> {
        let Some(glob) = &self.extras.external_log_glob else {
            return Vec::new();
        };
        let p = Path::new(glob);
        let (Some(dir), Some(pattern)) = (p.parent(), p.file_name()) else {
            return Vec::new();
        };
        let pattern = pattern.to_string_lossy();
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !super::rundir::glob_match(&pattern, &name) {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            if m.is_file() && (from_unix_ms..=to_unix_ms.saturating_add(2000)).contains(&mtime) {
                if let Ok(bytes) = std::fs::read(e.path()) {
                    out.push((name, bytes));
                }
            }
        }
        out
    }
}

impl Drop for ProcessHost {
    fn drop(&mut self) {
        self.stop_agent();
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osascript_task_data_comes_after_a_fixed_first_argument() {
        let steps = [
            Step::Menu {
                app: "com.apple.Notes".into(),
                path: vec!["View".into(), "Show Folders".into()],
                unless_menu: Some("Hide Folders".into()),
            },
            Step::Key {
                app: "com.apple.iCal".into(),
                chord: "cmd+shift+1".into(),
            },
            Step::NewNote("Bench seed".into()),
        ];
        let want: [&[&str]; 3] = [
            &["com.apple.Notes", "Hide Folders", "View", "Show Folders"],
            &["com.apple.iCal", "1", "command", "shift"],
            &["Bench seed"],
        ];
        for (step, data) in steps.iter().zip(want) {
            let argv = osascript_argv(step).unwrap().unwrap();
            assert_eq!(argv[0], "/usr/bin/osascript");
            assert_eq!(argv[1], "-e");
            assert!(argv[2].starts_with("on run argv"));
            assert_eq!(argv[3], OSA_FIRST_ARG);
            assert!(!OSA_FIRST_ARG.starts_with('-'));
            assert_eq!(&argv[4..], data);
        }
        assert!(osascript_argv(&Step::WaitMs(1)).unwrap().is_none());
        // Every script skips item 1, the fixed argument.
        for script in [MENU_SCRIPT, KEY_SCRIPT, NOTE_SCRIPT] {
            assert!(!script.contains("item 1 of argv"), "{script}");
            assert!(!script.contains("items 1 thru"), "{script}");
            assert!(!script.contains("from 1 to count of argv"), "{script}");
        }
        assert!(MENU_SCRIPT.contains("set bid to item 2 of argv"));
        assert!(MENU_SCRIPT.contains("items 4 thru -1 of argv"));
        assert!(KEY_SCRIPT.contains("repeat with i from 4 to count of argv"));
        assert!(NOTE_SCRIPT.contains("{body:item 2 of argv}"));
    }
}
