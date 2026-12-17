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

use super::baseline::BaseStep;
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

/// The hard limit on one osascript call: a fixed script never holds the
/// run longer (a save sheet or a busy app makes it wait for ever).
pub const OSA_TIMEOUT: Duration = Duration::from_secs(10);

/// Closes the bench's TextEdit documents, never saving, and counts the
/// others. argv: [`OSA_FIRST_ARG`], the bench folder's path ending in
/// `/`, the mode, then the untitled document names to keep.
/// Modes: `list` (close nothing; print `untitled<TAB>name` lines and
/// `other N`), `close` (also close untitled documents not kept), `files`
/// (close bench files only; untitled documents count as others),
/// `count-close` and `count-files` (close nothing; `pending N` is what
/// `close` or `files` would close). Goes
/// through System Events only: TextEdit itself may not answer Apple
/// events, and asking it would start it. Does not start TextEdit.
pub const TEXTEDIT_SCRIPT: &str = r#"on run argv
  set benchRoot to item 2 of argv
  set mode to item 3 of argv
  set dry to false
  if mode starts with "count-" then
    set dry to true
    set mode to text 7 thru -1 of mode
  end if
  set pending to 0
  set keepNames to {}
  if (count of argv) > 3 then set keepNames to items 4 thru -1 of argv
  set oldDelims to AppleScript's text item delimiters
  set AppleScript's text item delimiters to " "
  set parts to text items of benchRoot
  set AppleScript's text item delimiters to "%20"
  set benchUrl to "file://" & (parts as text)
  set AppleScript's text item delimiters to oldDelims
  set closed to 0
  set other to 0
  set out to ""
  tell application "System Events"
    set ps to (processes whose bundle identifier is "com.apple.TextEdit")
    if (count of ps) is 0 then return "closed 0" & linefeed & "other 0"
    tell item 1 of ps
      repeat with i from (count of windows) to 1 by -1
        set w to window i
        set u to missing value
        try
          set u to value of attribute "AXDocument" of w
        end try
        set n to name of w
        set shut to false
        if u is missing value then
          if mode is "list" then
            set out to out & "untitled" & tab & n & linefeed
          else if mode is "close" and keepNames does not contain n then
            set shut to true
          else
            set other to other + 1
          end if
        else if u starts with benchUrl then
          if mode is not "list" then set shut to true
        else
          set other to other + 1
        end if
        if shut and dry then
          set pending to pending + 1
        else if shut then
          click (first button of w whose subrole is "AXCloseButton")
          delay 0.4
          try
            if exists sheet 1 of w then
              tell sheet 1 of w
                if exists button "Delete" then
                  click button "Delete"
                else
                  click (first button whose name starts with "Don")
                end if
              end tell
              delay 0.3
            end if
          end try
          set closed to closed + 1
        end if
      end repeat
    end tell
  end tell
  return out & "closed " & closed & linefeed & "other " & other & linefeed & "pending " & pending
end run"#;

/// Takes the full-screen windows of apps that run out of full screen.
/// argv: [`OSA_FIRST_ARG`], bundle ids (constants of this file).
pub const FULL_SCREEN_SCRIPT: &str = r#"on run argv
  tell application "System Events"
    repeat with i from 2 to count of argv
      set bid to item i of argv
      repeat with p in (processes whose bundle identifier is bid)
        repeat with w in windows of p
          try
            if value of attribute "AXFullScreen" of w is true then set value of attribute "AXFullScreen" of w to false
          end try
        end repeat
      end repeat
    end repeat
  end tell
end run"#;

/// Empties Notes' search field (its cancel button, else its value), in
/// every Notes window. Does not start Notes. argv: [`OSA_FIRST_ARG`].
pub const NOTES_SEARCH_SCRIPT: &str = r#"on run argv
  tell application "System Events"
    repeat with p in (processes whose bundle identifier is "com.apple.Notes")
      repeat with w in windows of p
        try
          repeat with e in (entire contents of toolbar 1 of w)
            try
              if subrole of e is "AXSearchField" and value of e is not "" then
                try
                  click (first button of e whose description is "cancel")
                on error
                  set value of e to ""
                end try
              end if
            end try
          end repeat
        end try
      end repeat
    end repeat
  end tell
end run"#;

/// Closes the settings windows (named Settings or Preferences, or
/// dialogs) of apps that run, through their close buttons; never quits.
/// argv: [`OSA_FIRST_ARG`], bundle ids (constants of this file).
pub const SETTINGS_CLOSE_SCRIPT: &str = r#"on run argv
  tell application "System Events"
    repeat with i from 2 to count of argv
      set bid to item i of argv
      repeat with p in (processes whose bundle identifier is bid)
        repeat with w in (windows of p whose name contains "Settings" or name contains "Preferences" or subrole is "AXDialog")
          try
            click (first button of w whose subrole is "AXCloseButton")
          end try
        end repeat
      end repeat
    end repeat
  end tell
end run"#;

/// Quits an app if it runs. argv: [`OSA_FIRST_ARG`], its bundle id (a
/// constant of this file: Safari or System Settings).
pub const QUIT_SCRIPT: &str = r#"on run argv
  set bid to item 2 of argv
  tell application "System Events"
    if (count of (processes whose bundle identifier is bid)) is 0 then return "absent"
  end tell
  tell application id bid to quit
  return "quit"
end run"#;

/// Closes every Finder window.
pub const FINDER_CLOSE_SCRIPT: &str = r#"on run argv
  tell application id "com.apple.finder" to close every window
end run"#;

/// Brings Finder to the front without opening a window.
pub const FINDER_FRONT_SCRIPT: &str = r#"on run argv
  tell application id "com.apple.finder" to activate
end run"#;

/// Hides apps if they run. argv: [`OSA_FIRST_ARG`], bundle ids
/// (constants of this file: Notes and Calendar).
pub const HIDE_SCRIPT: &str = r#"on run argv
  tell application "System Events"
    repeat with i from 2 to count of argv
      set bid to item i of argv
      repeat with p in (processes whose bundle identifier is bid)
        set visible of p to false
      end repeat
    end repeat
  end tell
end run"#;

/// The front app and the window count of each running bench app. argv:
/// [`OSA_FIRST_ARG`], then bundle ids. Prints `front<TAB>id` and
/// `win<TAB>id<TAB>n` lines.
pub const FINGERPRINT_SCRIPT: &str = r#"on run argv
  set out to ""
  tell application "System Events"
    try
      set out to "front" & tab & (bundle identifier of first process whose frontmost is true) & linefeed
    end try
    repeat with i from 2 to count of argv
      set bid to item i of argv
      set ps to (processes whose bundle identifier is bid)
      if (count of ps) > 0 then
        set p to item 1 of ps
        set out to out & "win" & tab & bid & tab & (count of windows of p) & linefeed
        try
          if visible of p is false then set out to out & "hidden" & tab & bid & linefeed
        end try
        set full to 0
        repeat with w in windows of p
          try
            if value of attribute "AXFullScreen" of w is true then set full to full + 1
          end try
        end repeat
        if full > 0 then set out to out & "full" & tab & bid & tab & full & linefeed
        if bid is "com.apple.Notes" then
          repeat with w in windows of p
            try
              repeat with e in (entire contents of toolbar 1 of w)
                try
                  if subrole of e is "AXSearchField" and value of e is not "" then set out to out & "search" & tab & bid & linefeed
                end try
              end repeat
            end try
          end repeat
        end if
        if bid is in {"com.apple.Notes", "com.apple.iCal", "com.apple.TextEdit"} then
          try
            set n to count of (windows of p whose name contains "Settings" or name contains "Preferences" or subrole is "AXDialog")
            if n > 0 then set out to out & "set" & tab & bid & tab & n & linefeed
          end try
        end if
      end if
    end repeat
  end tell
  return out
end run"#;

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

/// Untitled names and the count of other documents, from
/// [`TEXTEDIT_SCRIPT`]'s output.
pub fn parse_textedit(out: &str) -> (Vec<String>, usize) {
    let mut names = Vec::new();
    let mut others = 0;
    for line in out.lines() {
        if let Some(n) = line.strip_prefix("untitled\t") {
            names.push(n.to_owned());
        } else if let Some(n) = line.strip_prefix("other ") {
            others = n.trim().parse().unwrap_or(0);
        }
    }
    (names, others)
}

/// `pending N` of [`TEXTEDIT_SCRIPT`]'s output (0 when absent).
pub fn parse_pending(out: &str) -> usize {
    out.lines()
        .find_map(|l| l.strip_prefix("pending "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// The fingerprint script's lines, plus the bench folder's entries.
pub fn parse_fingerprint(out: &str, bench: Vec<String>) -> super::baseline::Fingerprint {
    let mut fp = super::baseline::Fingerprint {
        bench,
        ..Default::default()
    };
    for line in out.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["front", id] => fp.front = Some((*id).to_owned()),
            ["hidden", id] => fp.hidden.push((*id).to_owned()),
            ["search", _] => fp.notes_search += 1,
            ["full", id, n] => {
                fp.full_screen
                    .insert((*id).to_owned(), n.trim().parse().unwrap_or(0));
            }
            ["set", id, n] => {
                fp.settings
                    .insert((*id).to_owned(), n.trim().parse().unwrap_or(0));
            }
            ["win", id, n] => {
                fp.windows
                    .insert((*id).to_owned(), n.trim().parse().unwrap_or(0));
            }
            _ => {}
        }
    }
    fp.bench.sort();
    fp.hidden.sort();
    fp
}

/// TextEdit's saved window state, removed after it was stopped so it
/// does not reopen the bench's documents. Only under the home folder,
/// never through a link.
fn remove_textedit_saved_state() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let p = PathBuf::from(home).join(
        "Library/Containers/com.apple.TextEdit/Data/Library/Saved Application State/com.apple.TextEdit.savedState",
    );
    if let Ok(m) = std::fs::symlink_metadata(&p) {
        if m.is_dir() && !m.file_type().is_symlink() {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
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
    /// Untitled TextEdit documents open when the run began: the baseline
    /// never closes them. `None` (as in `compare tidy`): no untitled
    /// document is closed.
    pub keep_untitled: Option<Vec<String>>,
    /// `--external-reset-cmd`, split; run (no shell) before every external
    /// task run, with the hard limit of [`OSA_TIMEOUT`].
    pub external_reset: Option<Vec<String>>,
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
    /// TextEdit documents that are not the bench's, at the last reading;
    /// `None` when unknown. TextEdit is stopped, when it hangs, only at 0.
    textedit_others: Option<usize>,
    /// Fills `{model_output}` of the agent template at the next start.
    model_output: Option<PathBuf>,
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
            textedit_others: None,
            model_output: None,
        }
    }

    /// Runs a fixed script with a hard limit and returns what it printed.
    fn osa_out(&self, script: &str, data: &[&str]) -> Result<String, String> {
        let mut argv = vec![
            "/usr/bin/osascript".to_owned(),
            "-e".to_owned(),
            script.to_owned(),
            OSA_FIRST_ARG.to_owned(),
        ];
        argv.extend(data.iter().map(|d| (*d).to_owned()));
        let (o, e) = (self.scratch("osa.out"), self.scratch("osa.err"));
        match Self::run_to_end(&argv, OSA_TIMEOUT, Some((&o, &e)))? {
            Some(0) => Ok(std::fs::read_to_string(&o).unwrap_or_default()),
            other => Err(format!(
                "osascript exited with {other:?}: {}",
                std::fs::read_to_string(&e)
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or("")
            )),
        }
    }

    /// The bench folder as TextEdit spells paths: absolute, ending in `/`.
    fn bench_prefix(&self) -> Result<String, String> {
        let mut p = self.bench()?.display().to_string();
        if !p.ends_with('/') {
            p.push('/');
        }
        Ok(p)
    }

    /// Sets [`Extras::keep_untitled`] (read once before a run).
    pub fn set_keep_untitled(&mut self, keep: Option<Vec<String>>) {
        self.extras.keep_untitled = keep;
    }

    /// The untitled TextEdit documents open now (for
    /// [`Extras::keep_untitled`], read once before a run).
    pub fn textedit_untitled(&mut self) -> Result<Vec<String>, String> {
        let root = self.bench_prefix()?;
        let out = self.osa_out(TEXTEDIT_SCRIPT, &[&root, "list"])?;
        let (names, others) = parse_textedit(&out);
        self.textedit_others = Some(others + names.len());
        Ok(names)
    }

    fn close_bench_documents(&mut self) -> Result<Vec<String>, String> {
        let data = self.textedit_data(false)?;
        let refs: Vec<&str> = data.iter().map(String::as_str).collect();
        match self.osa_out(TEXTEDIT_SCRIPT, &refs) {
            Ok(out) => {
                let (_, others) = parse_textedit(&out);
                self.textedit_others = Some(others);
                Ok(if others > 0 {
                    vec![format!(
                        "TextEdit: {others} document(s) that are not the bench's were left open"
                    )]
                } else {
                    Vec::new()
                })
            }
            // Hung (a save sheet, a busy app): stopped only when nothing
            // but the bench's documents was open at the last reading.
            Err(e) => self.stop_textedit(&format!("it did not answer ({e})")),
        }
    }

    /// The close mode of [`TEXTEDIT_SCRIPT`] and its data.
    fn textedit_data(&self, dry: bool) -> Result<Vec<String>, String> {
        let root = self.bench_prefix()?;
        let keep = self.extras.keep_untitled.clone();
        let mode = if keep.is_some() { "close" } else { "files" };
        let mode = if dry {
            format!("count-{mode}")
        } else {
            mode.to_owned()
        };
        let mut data = vec![root, mode];
        data.extend(keep.unwrap_or_default());
        Ok(data)
    }

    /// The bench's TextEdit documents still open.
    fn textedit_pending(&mut self) -> Result<usize, String> {
        let data = self.textedit_data(true)?;
        let refs: Vec<&str> = data.iter().map(String::as_str).collect();
        let out = self.osa_out(TEXTEDIT_SCRIPT, &refs)?;
        let (_, others) = parse_textedit(&out);
        self.textedit_others = Some(others);
        Ok(parse_pending(&out))
    }

    /// Stops TextEdit (hung on a sheet, busy, or not answering) and
    /// removes its saved windows, only when the last reading showed
    /// nothing but the bench's documents open.
    fn stop_textedit(&mut self, why: &str) -> Result<Vec<String>, String> {
        if self.textedit_others != Some(0) {
            return Err(format!(
                "TextEdit: {why}; left running because documents that are not the \
                 bench's may be open"
            ));
        }
        let _ = Self::run_to_end(
            &["/usr/bin/killall".into(), "-9".into(), "TextEdit".into()],
            OSA_TIMEOUT,
            None,
        );
        remove_textedit_saved_state();
        Ok(vec![format!(
            "TextEdit: {why}; it was stopped and its saved windows removed (only bench \
             documents were open)"
        )])
    }

    fn clear_bench(&self) -> Result<(), String> {
        let root = self.bench()?;
        let meta = match std::fs::symlink_metadata(root) {
            Ok(m) => m,
            Err(_) => return Ok(()),
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("the bench folder is not a real folder".into());
        }
        let real = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_name() == std::ffi::OsStr::new(super::baseline::KEEP) {
                continue;
            }
            let p = entry.path();
            // An entry of the bench folder itself, checked after resolving
            // the folder: never a path outside it.
            let parent = p.parent().and_then(|d| std::fs::canonicalize(d).ok());
            if parent.as_ref() != Some(&real) {
                return Err(format!(
                    "{:?} is not inside the bench folder",
                    entry.file_name()
                ));
            }
            let m = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
            // A link is removed itself, never followed.
            let r = if m.is_dir() && !m.file_type().is_symlink() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            r.map_err(|e| format!("{:?}: {e}", entry.file_name()))?;
        }
        Ok(())
    }

    /// The bench folder's entries, sorted; empty when it does not exist.
    /// Dot files are left out: Finder writes `.DS_Store` when it shows the
    /// folder, and no task or check looks at one.
    fn bench_entries(&self) -> Vec<String> {
        let Ok(root) = self.bench() else {
            return Vec::new();
        };
        let mut v: Vec<String> = std::fs::read_dir(root)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.'))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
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
    /// Runs a step's osascript; the error carries the first line of what
    /// it printed on stderr (AppleScript's own message).
    fn osascript(&self, argv: &[String]) -> Result<(), String> {
        let (o, e) = (self.scratch("step.out"), self.scratch("step.err"));
        match Self::run_to_end(argv, OSA_TIMEOUT, Some((&o, &e)))? {
            Some(0) => Ok(()),
            other => Err(format!(
                "osascript exited with {other:?}: {}",
                std::fs::read_to_string(&e)
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or("")
            )),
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
        let wants = self.agent.iter().any(|a| a.contains("{model_output}"));
        let mo = match (&self.model_output, wants) {
            (Some(p), true) => p.display().to_string(),
            // Never a literal `{model_output}` file in the working folder.
            (None, true) => return Err("no model output path for this run".into()),
            (_, false) => String::new(),
        };
        // `{model_output}` first: a request holding that text is left as is.
        let argv = fill_template(&self.agent, &[("model_output", &mo), ("request", request)]);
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
                self.osascript(&argv)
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

    fn base_step(&mut self, step: BaseStep) -> Result<Vec<String>, String> {
        match step {
            BaseStep::CloseBenchDocuments => return self.close_bench_documents(),
            BaseStep::QuitSafari => self.osa_out(QUIT_SCRIPT, &[SAFARI_APP]).map(drop)?,
            BaseStep::QuitSettings => self
                .osa_out(QUIT_SCRIPT, &["com.apple.systempreferences"])
                .map(drop)?,
            BaseStep::CloseFinderWindows => self.osa_out(FINDER_CLOSE_SCRIPT, &[]).map(drop)?,
            BaseStep::ClearBenchFolder => self.clear_bench()?,
            BaseStep::FrontFinder => self.osa_out(FINDER_FRONT_SCRIPT, &[]).map(drop)?,
            BaseStep::HideApps => self
                .osa_out(HIDE_SCRIPT, &super::baseline::HIDDEN_APPS)
                .map(drop)?,
            BaseStep::LeaveFullScreen => self
                .osa_out(FULL_SCREEN_SCRIPT, &super::baseline::BENCH_APPS)
                .map(drop)?,
            BaseStep::ClearNotesSearch => self.osa_out(NOTES_SEARCH_SCRIPT, &[]).map(drop)?,
            BaseStep::CloseSettingsWindows => self
                .osa_out(
                    SETTINGS_CLOSE_SCRIPT,
                    &super::baseline::SETTINGS_WINDOW_APPS,
                )
                .map(drop)?,
            BaseStep::StopTextEdit => return self.stop_textedit("it did not close or answer"),
        }
        Ok(Vec::new())
    }

    fn reset_external(&mut self) -> Option<Result<i32, String>> {
        let argv = self.extras.external_reset.clone()?;
        let (o, e) = (self.scratch("reset.out"), self.scratch("reset.err"));
        Some(match Self::run_to_end(&argv, OSA_TIMEOUT, Some((&o, &e))) {
            Ok(Some(code)) => Ok(code),
            Ok(None) => Err("ended by a signal".into()),
            Err(e) => Err(e),
        })
    }

    fn set_model_output(&mut self, path: Option<&Path>) {
        self.model_output = path.map(Path::to_path_buf);
    }

    fn reflex_tokens(&mut self, from_unix_ms: u64, to_unix_ms: u64) -> Option<super::run::Tokens> {
        let text = std::fs::read_to_string(self.ledger.as_ref()?).ok()?;
        Some(super::run::ledger_tokens(&text, from_unix_ms, to_unix_ms))
    }

    fn fingerprint(&mut self) -> Result<super::baseline::Fingerprint, String> {
        let out = self.osa_out(FINGERPRINT_SCRIPT, &super::baseline::BENCH_APPS)?;
        let mut fp = parse_fingerprint(&out, self.bench_entries());
        if fp.windows.contains_key(super::baseline::TEXTEDIT) {
            fp.textedit_pending = Some(self.textedit_pending()?);
        }
        Ok(fp)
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

    #[test]
    fn baseline_scripts_never_save_and_never_hang() {
        // TextEdit is never sent an Apple event itself (it may not answer,
        // and asking would start it): windows are closed through System
        // Events, and a sheet is answered only with its discard button,
        // never with Save.
        assert!(!TEXTEDIT_SCRIPT.contains("tell application id"));
        assert!(TEXTEDIT_SCRIPT.contains("AXCloseButton"));
        assert!(TEXTEDIT_SCRIPT.contains("button \"Delete\""));
        assert!(!TEXTEDIT_SCRIPT.contains("\"Save"));
        for script in [
            TEXTEDIT_SCRIPT,
            QUIT_SCRIPT,
            FINDER_CLOSE_SCRIPT,
            FINDER_FRONT_SCRIPT,
            HIDE_SCRIPT,
            FINGERPRINT_SCRIPT,
            SETTINGS_CLOSE_SCRIPT,
            FULL_SCREEN_SCRIPT,
            NOTES_SEARCH_SCRIPT,
        ] {
            assert!(script.starts_with("on run argv"), "{script}");
            assert!(!script.contains("item 1 of argv"), "{script}");
            for word in ["delete", "trash", "empty", "do shell script", "keystroke"] {
                assert!(!script.contains(word), "{word} in {script}");
            }
        }
        // TextEdit is never started by the baseline, and only Safari and
        // System Settings are ever quit (the bundle ids are constants).
        assert!(TEXTEDIT_SCRIPT.contains("if (count of ps) is 0 then return"));
        assert!(OSA_TIMEOUT <= Duration::from_secs(10));
        // Settings windows are closed, their apps never quit; the count
        // modes close nothing.
        assert!(!SETTINGS_CLOSE_SCRIPT.contains("quit"));
        for script in [FULL_SCREEN_SCRIPT, NOTES_SEARCH_SCRIPT, HIDE_SCRIPT] {
            assert!(!script.contains("quit"), "{script}");
            assert!(!script.contains("tell application id"), "{script}");
        }
        // The fingerprint says a search holds text, never what text.
        assert!(!FINGERPRINT_SCRIPT.contains("& (value of e)"));
        assert!(!SETTINGS_CLOSE_SCRIPT.contains("tell application id"));
        assert!(TEXTEDIT_SCRIPT.contains("if shut and dry then"));
    }

    #[test]
    fn script_output_is_parsed() {
        let (names, others) =
            parse_textedit("untitled\tUntitled\nuntitled\tUntitled 2\nclosed 0\nother 1\n");
        assert_eq!(names, ["Untitled", "Untitled 2"]);
        assert_eq!(others, 1);
        assert_eq!(parse_textedit("closed 3\nother 0").1, 0);
        assert_eq!(parse_pending("closed 0\nother 0\npending 2"), 2);
        assert_eq!(parse_pending("closed 0\nother 0"), 0);
        let fp = parse_fingerprint(
            "front\tcom.apple.finder\nwin\tcom.apple.finder\t0\nwin\tcom.apple.Notes\t2\nset\tcom.apple.Notes\t1\nhidden\tmd.obsidian\nhidden\tcom.apple.iCal\nfull\tcom.apple.Notes\t1\nsearch\tcom.apple.Notes\njunk\n",
            vec!["b".into(), "Bench vault".into()],
        );
        assert_eq!(fp.front.as_deref(), Some("com.apple.finder"));
        assert_eq!(fp.windows.get("com.apple.Notes"), Some(&2));
        assert_eq!(fp.settings.get("com.apple.Notes"), Some(&1));
        assert_eq!(fp.hidden, ["com.apple.iCal", "md.obsidian"]);
        assert_eq!(fp.full_screen.get("com.apple.Notes"), Some(&1));
        assert_eq!(fp.notes_search, 1);
        assert!(fp.baseline_holds().is_some());
        assert_eq!(fp.bench, ["Bench vault", "b"]);
    }

    #[test]
    fn the_bench_folder_is_emptied_but_its_vault_and_nothing_outside() {
        let tmp = tempfile::tempdir().unwrap();
        let bench = tmp.path().join("Reflex Bench");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(bench.join("Bench vault")).unwrap();
        std::fs::write(bench.join("Bench vault/Bench welcome.md"), "x").unwrap();
        std::fs::create_dir_all(bench.join("Bench box R1/inner")).unwrap();
        std::fs::write(bench.join("Bench a R1.txt"), "x").unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, bench.join("Bench link")).unwrap();
        let host = ProcessHost::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Extras {
                bench_root: Some(bench.clone()),
                ..Extras::default()
            },
        );
        host.clear_bench().unwrap();
        assert_eq!(host.bench_entries(), ["Bench vault"]);
        assert!(bench.join("Bench vault/Bench welcome.md").exists());
        assert!(
            outside.join("keep.txt").exists(),
            "a link is removed, not followed"
        );
        // A bench folder that is itself a link is refused.
        let link = tmp.path().join("linked bench");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let host = ProcessHost::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Extras {
                bench_root: Some(link),
                ..Extras::default()
            },
        );
        assert!(host.clear_bench().is_err());
        assert!(outside.join("keep.txt").exists());
    }

    #[test]
    fn an_agent_template_with_model_output_needs_a_path_and_starts_nothing_without() {
        use super::super::run::Host;
        let mut host = ProcessHost::new(
            Vec::new(),
            [
                "no-such-reflex",
                "run",
                "--model-output-file",
                "{model_output}",
                "{request}",
            ]
            .map(str::to_owned)
            .to_vec(),
            Vec::new(),
            None,
            Extras::default(),
        );
        let e = host.start_agent("open notes").unwrap_err();
        assert!(e.contains("no model output path"), "{e}");
        assert!(host.child.is_none());
    }
}
