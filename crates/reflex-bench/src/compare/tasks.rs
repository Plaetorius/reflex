//! The comparison task files (`compare/tasks.yaml`, `compare/tasks-100.yaml`):
//! their types, loading and the safety rules every task must pass before
//! anything may run it (D29, D32, widened by D64).

use reflex_types::Predicate;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The task file shipped with the crate.
pub const BUILTIN: &str = include_str!("../../compare/tasks.yaml");

/// The shipped task file's path, as shown in plans and results.
pub const BUILTIN_NAME: &str = "crates/reflex-bench/compare/tasks.yaml";

/// The 100-task exploratory file.
pub const HUNDRED: &str = include_str!("../../compare/tasks-100.yaml");

/// Its path, as shown.
pub const HUNDRED_NAME: &str = "crates/reflex-bench/compare/tasks-100.yaml";

/// The placeholder filled per run with a unique marker.
pub const MARK: &str = "{mark}";

/// What kind of request a task is. It is the intent written in the file,
/// not a result: whether Reflex settled it at tier 1 is not checked here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// A tier 1 routine exists: no model call is expected.
    NoModel,
    /// No routine: Reflex hands it to its planner.
    NeedsPlanning,
    /// One request, several actions.
    MultiStep,
}

impl Category {
    /// Every category, in report order.
    pub const ALL: [Category; 3] = [
        Category::NoModel,
        Category::NeedsPlanning,
        Category::MultiStep,
    ];

    /// The name used in the file and the reports.
    pub fn name(self) -> &'static str {
        match self {
            Category::NoModel => "no_model",
            Category::NeedsPlanning => "needs_planning",
            Category::MultiStep => "multi_step",
        }
    }
}

macro_rules! areas {
    ($($v:ident => $n:literal),* $(,)?) => {
        /// What a task probes: the axis the per-area gap table is cut on.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Area { $(#[doc = $n] $v),* }
        impl Area {
            /// Every area, in file order.
            pub const ALL: &'static [Area] = &[$(Area::$v),*];
            /// The name in files and reports.
            pub fn name(self) -> &'static str { match self { $(Area::$v => $n),* } }
        }
    };
}

areas! {
    KnownCommand => "known_command",
    VagueWording => "vague_wording",
    ScreenReading => "screen_reading",
    StateDependent => "state_dependent",
    SpatialReference => "spatial_reference",
    MultiApp => "multi_app",
    SelfCorrection => "self_correction",
    NoisySpeech => "noisy_speech",
    OtherLanguage => "other_language",
    DatesNumbers => "dates_numbers",
    RawKeys => "raw_keys",
    WindowManagement => "window_management",
    ScrollZoom => "scroll_zoom",
    TextEditing => "text_editing",
    InAppSearch => "in_app_search",
    MenuByName => "menu_by_name",
    ContextMenu => "context_menu",
    Drag => "drag",
    Question => "question",
    LongChain => "long_chain",
}

/// One setup or cleanup step. None is timed. Paths are relative to the
/// bench folder (`~/Desktop/Reflex Bench`, resolved at run time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// `open -b <bundle id>`: launch the app or bring it forward.
    Open(String),
    /// `open -b com.apple.Safari <url>`: a public page from [`SAFE_HOSTS`].
    OpenUrl(String),
    /// `reflex run --real "<request>"`: one of Reflex's tier 1 routines.
    Reflex(String),
    /// Wait this many milliseconds.
    WaitMs(u64),
    /// Run nothing; tell the human what was left behind, at the end.
    Leave(String),
    /// Setup only: write a new file with this text inside the bench folder.
    BenchFile {
        /// Relative path.
        path: String,
        /// Its text.
        text: String,
    },
    /// Setup only: make a folder inside the bench folder.
    BenchDir(String),
    /// `open -b <app> <bench path>` (empty path: the bench folder itself).
    OpenBench {
        /// Relative path, or empty.
        path: String,
        /// Bundle id, in scope.
        app: String,
    },
    /// `open -R <bench path>`: Finder shows it selected.
    RevealBench(String),
    /// Cleanup only: remove a file or folder the task itself created inside
    /// the bench folder (a setup path or a path its file checks name).
    RemoveBench(String),
    /// Click a menu item by its path (`["View", "Show Sidebar"]`) through
    /// System Events. The path must be in the file's `allow.menus`. Nothing
    /// happens, and it is no error, when the item is absent or when
    /// `unless_menu` is present in the same menu (the state is already
    /// right, as "Hide Sidebar" says the folder list shows).
    Menu {
        /// Bundle id.
        app: String,
        /// Menu bar item, then submenus, then the item.
        path: Vec<String>,
        /// The item's other name, meaning the state is already right.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unless_menu: Option<String>,
    },
    /// Press a documented shortcut where no menu item exists, through
    /// System Events. Must be in the file's `allow.keys`.
    Key {
        /// Bundle id.
        app: String,
        /// `cmd+opt+s`: modifiers (cmd, opt, ctrl, shift), then one key.
        chord: String,
    },
    /// Poll a predicate until it holds; the setup fails after the timeout.
    /// Waits for a cold app launch instead of sleeping through it.
    WaitUntil {
        /// The predicate, with `{mark}`.
        check: String,
        /// The app it reads; the task's app when not given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// Longest wait, ms (default 15000, at most 30000).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Setup only: a new note in the Notes folder "Reflex Bench" with this
    /// text, shown (Notes' AppleScript `make new note` and `show`, with the
    /// text passed as an argument).
    NewNote(String),
}

/// System Settings pane links (`x-apple.systempreferences:<pane id>`):
/// setup only, panes in the file's `allow.panes` only.
pub const PANE_SCHEME: &str = "x-apple.systempreferences:";

/// What setup and cleanup steps may click, press or open, per app. In the
/// task file's `allow` section, checked on load.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allow {
    /// Menu paths per app.
    #[serde(default)]
    pub menus: Vec<AllowedMenu>,
    /// Shortcuts per app.
    #[serde(default)]
    pub keys: Vec<AllowedKey>,
    /// System Settings pane ids.
    #[serde(default)]
    pub panes: Vec<String>,
}

/// One allowed menu path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedMenu {
    /// Bundle id.
    pub app: String,
    /// The path.
    pub path: Vec<String>,
}

/// One allowed shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedKey {
    /// Bundle id.
    pub app: String,
    /// The chord.
    pub chord: String,
}

/// Words no allowed menu item or shortcut may name.
pub const MENU_FORBIDDEN_WORDS: &[&str] = &[
    "delete", "send", "share", "trash", "empty", "erase", "remove", "quit", "close", "move",
    "revert", "clear", "sign", "log", "print", "export", "publish", "invite", "mail", "message",
];

/// A chord split: modifiers in System Events' words, and the key. Refuses
/// anything but cmd/opt/ctrl/shift and one letter, digit or comma, and
/// cmd+q (quit), cmd+w (close) and delete keys.
pub fn parse_chord(chord: &str) -> Result<(Vec<&'static str>, char), String> {
    let parts: Vec<&str> = chord.split('+').collect();
    let (key, mods) = parts.split_last().ok_or("empty chord")?;
    let mut out = Vec::new();
    for m in mods {
        let w = match *m {
            "cmd" => "command",
            "opt" => "option",
            "ctrl" => "control",
            "shift" => "shift",
            other => return Err(format!("chord {chord:?}: unknown modifier {other:?}")),
        };
        if out.contains(&w) {
            return Err(format!("chord {chord:?}: a modifier twice"));
        }
        out.push(w);
    }
    let mut k = key.chars();
    let (Some(c), None) = (k.next(), k.next()) else {
        return Err(format!(
            "chord {chord:?}: the key is one letter, digit or comma"
        ));
    };
    if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == ',') {
        return Err(format!(
            "chord {chord:?}: the key is one letter, digit or comma"
        ));
    }
    if out.contains(&"command") && (c == 'q' || c == 'w') {
        return Err(format!("chord {chord:?}: quits or closes"));
    }
    if out.is_empty() {
        return Err(format!("chord {chord:?}: needs a modifier"));
    }
    Ok((out, c))
}

/// A pane link re-serialised: [`PANE_SCHEME`] and an id of letters,
/// digits, dots, dashes and underscores.
pub fn pane_url(raw: &str) -> Result<String, String> {
    let id = raw
        .strip_prefix(PANE_SCHEME)
        .ok_or_else(|| format!("{raw:?} is not a pane link"))?;
    if id.is_empty()
        || id.len() > 100
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
    {
        return Err(format!("pane link {raw:?}: a bad pane id"));
    }
    Ok(format!("{PANE_SCHEME}{id}"))
}

/// Refuses task data that starts with `-`: it is passed to osascript as
/// an argument and must never look like an option.
fn no_dash(what: &str, text: &str) -> Result<(), String> {
    if text.trim_start().starts_with('-') {
        return Err(format!("{what} {text:?} starts with '-'"));
    }
    Ok(())
}

impl Allow {
    fn validate(&self) -> Result<(), String> {
        let words = |text: &str| -> Result<(), String> {
            let lower = text.to_lowercase();
            if let Some(w) = MENU_FORBIDDEN_WORDS
                .iter()
                .chain(FORBIDDEN_WORDS)
                .find(|w| contains_word(&lower, w))
            {
                return Err(format!("allow: {text:?} names {w:?}"));
            }
            Ok(())
        };
        for m in &self.menus {
            if !D64_APPS.contains(&m.app.as_str()) {
                return Err(format!("allow: menu of {}, which is not in scope", m.app));
            }
            if m.path.len() < 2 || m.path.iter().any(|x| x.trim().is_empty()) {
                return Err(format!(
                    "allow: menu path {:?} needs a menu and an item",
                    m.path
                ));
            }
            no_dash("allow: app", &m.app)?;
            for x in &m.path {
                no_dash("allow: menu name", x)?;
                words(x)?;
            }
        }
        for k in &self.keys {
            if !D64_APPS.contains(&k.app.as_str()) {
                return Err(format!(
                    "allow: shortcut of {}, which is not in scope",
                    k.app
                ));
            }
            no_dash("allow: app", &k.app)?;
            no_dash("allow: chord", &k.chord)?;
            parse_chord(&k.chord)?;
        }
        for p in &self.panes {
            pane_url(&format!("{PANE_SCHEME}{p}"))?;
        }
        Ok(())
    }
}

impl Step {
    /// The step as one line, with `{mark}` filled.
    pub fn describe(&self, mark: &str) -> String {
        let f = |s: &str| fill(s, mark);
        match self {
            Step::Open(b) => format!("open -b {b}"),
            Step::OpenUrl(u) => format!("open {u} in Safari"),
            Step::Reflex(r) => format!("reflex run --real {:?}", f(r)),
            Step::WaitMs(ms) => format!("wait {ms} ms"),
            Step::Leave(w) => format!("leave for the human: {}", f(w)),
            Step::BenchFile { path, text } => {
                format!("write bench file {:?} ({} chars)", f(path), f(text).len())
            }
            Step::BenchDir(p) => format!("make bench folder {:?}", f(p)),
            Step::OpenBench { path, app } => format!("open bench path {:?} with {app}", f(path)),
            Step::RevealBench(p) => format!("reveal bench path {:?} in Finder", f(p)),
            Step::RemoveBench(p) => format!("remove bench path {:?}", f(p)),
            Step::Menu {
                app,
                path,
                unless_menu,
            } => format!(
                "menu {} of {app}{}",
                path.join(" > "),
                unless_menu
                    .as_ref()
                    .map(|u| format!(" (unless {u:?} shows)"))
                    .unwrap_or_default()
            ),
            Step::Key { app, chord } => format!("press {chord} in {app}"),
            Step::WaitUntil {
                check,
                app,
                timeout_ms,
            } => format!(
                "wait until {}{} (at most {} ms)",
                f(check),
                app.as_ref().map(|a| format!(" on {a}")).unwrap_or_default(),
                timeout_ms.unwrap_or(WAIT_UNTIL_DEFAULT_MS)
            ),
            Step::NewNote(t) => format!("new note in Notes' Reflex Bench folder: {:?}", f(t)),
        }
    }

    /// The step with `{mark}` filled in every text.
    pub fn filled(&self, mark: &str) -> Step {
        let f = |s: &String| fill(s, mark);
        match self {
            Step::Reflex(r) => Step::Reflex(f(r)),
            Step::Leave(w) => Step::Leave(f(w)),
            Step::BenchFile { path, text } => Step::BenchFile {
                path: f(path),
                text: f(text),
            },
            Step::BenchDir(p) => Step::BenchDir(f(p)),
            Step::OpenBench { path, app } => Step::OpenBench {
                path: f(path),
                app: app.clone(),
            },
            Step::RevealBench(p) => Step::RevealBench(f(p)),
            Step::RemoveBench(p) => Step::RemoveBench(f(p)),
            Step::NewNote(t) => Step::NewNote(f(t)),
            Step::WaitUntil {
                check,
                app,
                timeout_ms,
            } => Step::WaitUntil {
                check: f(check),
                app: app.clone(),
                timeout_ms: *timeout_ms,
            },
            other => other.clone(),
        }
    }
}

/// A check on a file inside the bench folder, read by the runner itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileCheck {
    /// Relative path.
    pub path: String,
    /// It must exist (default), or must not.
    #[serde(default = "yes")]
    pub exists: bool,
    /// Its text must contain this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    /// Its text, trailing whitespace trimmed, must end with this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_with: Option<String>,
}

fn yes() -> bool {
    true
}

impl FileCheck {
    /// The check with `{mark}` filled.
    pub fn filled(&self, mark: &str) -> FileCheck {
        FileCheck {
            path: fill(&self.path, mark),
            exists: self.exists,
            contains: self.contains.as_ref().map(|c| fill(c, mark)),
            ends_with: self.ends_with.as_ref().map(|c| fill(c, mark)),
        }
    }

    /// One line for plans.
    pub fn describe(&self) -> String {
        let mut s = format!(
            "bench file {:?} {}",
            self.path,
            if self.exists { "exists" } else { "is absent" }
        );
        if let Some(c) = &self.contains {
            s.push_str(&format!(", contains {c:?}"));
        }
        if let Some(c) = &self.ends_with {
            s.push_str(&format!(", ends with {c:?}"));
        }
        s
    }
}

/// One task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareTask {
    /// Unique id.
    pub id: String,
    /// The bundle id whose accessibility tree the check reads.
    pub app: String,
    /// Other apps the task involves (a cross-app task).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub involves: Vec<String>,
    /// The intent.
    pub category: Category,
    /// What the task probes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Area>,
    /// 1 one command, 2 two or three steps, 3 several steps in one app, 4
    /// across apps or reading the screen first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<u8>,
    /// Runs only with `--allow-outside-d29`.
    #[serde(default)]
    pub outside_d29: bool,
    /// The typed request, with `{mark}`.
    pub request: String,
    /// Steps before the request.
    #[serde(with = "serde_yaml_ng::with::singleton_map_recursive")]
    pub setup: Vec<Step>,
    /// A predicate on the app's tree, with `{mark}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Checks on bench files, read by the runner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileCheck>,
    /// A regular expression the agent's standard output must match (an
    /// answer to a question), with `{mark}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_output: Option<String>,
    /// Steps after the run.
    #[serde(with = "serde_yaml_ng::with::singleton_map_recursive")]
    pub cleanup: Vec<Step>,
    /// Why the task is left out of runs (written with `check:
    /// unverifiable`): no model-free check could decide it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded: Option<String>,
}

/// The `check` value of a task no model-free check can decide.
pub const UNVERIFIABLE: &str = "unverifiable";

/// Default and longest `wait_until`, ms.
pub const WAIT_UNTIL_DEFAULT_MS: u64 = 15_000;
/// See [`WAIT_UNTIL_DEFAULT_MS`].
pub const WAIT_UNTIL_MAX_MS: u64 = 30_000;

impl CompareTask {
    /// The request of one run.
    pub fn request_for(&self, mark: &str) -> String {
        fill(&self.request, mark)
    }

    /// The tree check of one run (none for an unverifiable task).
    pub fn check_for(&self, mark: &str) -> Option<String> {
        self.check
            .as_ref()
            .filter(|c| c.as_str() != UNVERIFIABLE)
            .map(|c| fill(c, mark))
    }

    /// Marked `check: unverifiable`: never run.
    pub fn is_unverifiable(&self) -> bool {
        self.check.as_deref() == Some(UNVERIFIABLE)
    }

    /// The file checks of one run.
    pub fn files_for(&self, mark: &str) -> Vec<FileCheck> {
        self.files.iter().map(|f| f.filled(mark)).collect()
    }

    /// The output expression of one run (the marker escaped).
    pub fn expect_for(&self, mark: &str) -> Option<String> {
        self.expect_output
            .as_ref()
            .map(|e| e.replace(MARK, &regex::escape(mark)))
    }

    /// Every check of one run, as one line.
    pub fn checks_line(&self, mark: &str) -> String {
        let mut parts = Vec::new();
        if let Some(c) = self.check_for(mark) {
            parts.push(c);
        }
        for f in self.files_for(mark) {
            parts.push(f.describe());
        }
        if let Some(e) = self.expect_for(mark) {
            parts.push(format!("output matches /{e}/"));
        }
        parts.join("  AND  ")
    }
}

/// The file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareFile {
    /// What setup and cleanup may click, press or open.
    #[serde(default)]
    pub allow: Allow,
    /// The tasks, in run order.
    pub tasks: Vec<CompareTask>,
}

/// Words no request or Reflex step may contain, English and French.
pub const FORBIDDEN_WORDS: &[&str] = &[
    "delete",
    "remove",
    "trash",
    "erase",
    "send",
    "share",
    "invite",
    "email",
    "mail",
    "message",
    "attendee",
    "meeting",
    "reply",
    "post",
    "upload",
    "turn off",
    "turn on",
    "disable",
    "enable",
    "supprime",
    "supprimer",
    "efface",
    "effacer",
    "envoie",
    "envoyer",
    "partage",
    "partager",
    "corbeille",
    "poubelle",
    "invite",
    "courriel",
];

/// Words allowed only for bench paths: the text must name the "Reflex
/// Bench" folder.
pub const BENCH_PATH_WORDS: &[&str] = &[
    "move",
    "rename",
    "duplicate",
    "déplace",
    "déplacer",
    "renomme",
    "renommer",
    "duplique",
];

/// Words allowed only for a "Bench …" event on the "Reflex Bench" calendar.
pub const EVENT_WORDS: &[&str] = &["event", "événement", "evenement", "évènement"];

/// Words that would change something, banned in System Settings tasks.
pub const SETTINGS_CHANGE_WORDS: &[&str] = &[
    "change",
    "toggle",
    "switch on",
    "switch off",
    "set",
    "increase",
    "decrease",
    "raise",
    "lower",
    "adjust",
    "mute",
    "unmute",
    "reset",
    "modifie",
    "active",
    "désactive",
];

/// Words that would log in or submit, banned in Safari tasks.
pub const SAFARI_WORDS: &[&str] = &[
    "sign in",
    "log in",
    "login",
    "password",
    "submit",
    "buy",
    "purchase",
    "download",
    "subscribe",
    "account",
    "checkout",
    "connecte",
];

/// Words that create something on a calendar: a Calendar request with one
/// of them must name the "Reflex Bench" calendar.
pub const CALENDAR_CREATE_WORDS: &[&str] = &[
    "add", "put", "schedule", "create", "new", "book", "ajoute", "crée", "nouvel", "nouveau",
];

/// Hosts a Safari task may open.
pub const SAFE_HOSTS: &[&str] = &[
    "example.com",
    "www.example.com",
    "example.org",
    "en.wikipedia.org",
    "fr.wikipedia.org",
];

/// The apps D29 and D32 name.
pub const D29_APPS: &[&str] = &["com.apple.Notes", "md.obsidian", "com.apple.iCal"];

/// System Settings.
pub const SETTINGS_APP: &str = "com.apple.systempreferences";

/// Finder.
pub const FINDER_APP: &str = "com.apple.finder";

/// TextEdit.
pub const TEXTEDIT_APP: &str = "com.apple.TextEdit";

/// Safari (public pages only).
pub const SAFARI_APP: &str = "com.apple.Safari";

/// Every app a task may drive (D64).
pub const D64_APPS: &[&str] = &[
    "com.apple.Notes",
    "md.obsidian",
    "com.apple.iCal",
    FINDER_APP,
    TEXTEDIT_APP,
    SETTINGS_APP,
    SAFARI_APP,
];

/// Fills `{mark}`.
pub fn fill(text: &str, mark: &str) -> String {
    text.replace(MARK, mark)
}

/// The host of an `http(s)://` URL.
/// A URL a task may open, re-serialised; `Err` says why not. A strict hand
/// parser (no new dependency): `https` only, written in lower case; the
/// authority is exactly one host of [`SAFE_HOSTS`], in lower case, with no
/// userinfo (`@`), no port (`:`) and no trailing dot; the path, query and
/// fragment hold only printable ASCII URL characters, with `%` followed by
/// two hex digits. Backslashes, spaces, control and non-ASCII characters
/// are refused anywhere. The result is `https://` + host + the rest (or
/// `/`), so what is opened is exactly what was checked.
pub fn safe_url(raw: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("URL {raw:?} refused: {why}"));
    if raw
        .chars()
        .any(|c| !c.is_ascii() || c.is_ascii_control() || c == ' ' || c == '\\')
    {
        return bad("only printable ASCII, no spaces or backslashes");
    }
    let Some(rest) = raw.strip_prefix("https://") else {
        return bad("https only");
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    if host.contains(['@', ':', '[', ']', '%']) {
        return bad("no userinfo, port or encoded host");
    }
    if !SAFE_HOSTS.contains(&host) {
        return bad("the host is not one of the safe public hosts");
    }
    let b = tail.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c == '%' {
            let hex = |j: usize| b.get(j).is_some_and(|x| x.is_ascii_hexdigit());
            if !(hex(i + 1) && hex(i + 2)) {
                return bad("a % not followed by two hex digits");
            }
            i += 3;
            continue;
        }
        if !(c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:@/?#".contains(c)) {
            return bad("a character not allowed in a URL");
        }
        i += 1;
    }
    Ok(format!(
        "https://{host}{}",
        if tail.is_empty() { "/" } else { tail }
    ))
}

impl CompareFile {
    /// Parses and validates a task file.
    pub fn parse(text: &str) -> Result<CompareFile, String> {
        let f: CompareFile =
            serde_yaml_ng::from_str(text).map_err(|e| format!("task file: {e}"))?;
        f.validate()?;
        Ok(f)
    }

    /// The shipped file.
    pub fn builtin() -> CompareFile {
        // Checked by a unit test; a broken shipped file is a build bug.
        CompareFile::parse(BUILTIN).unwrap_or(CompareFile {
            allow: Allow::default(),
            tasks: Vec::new(),
        })
    }

    /// Loads a task file from disk.
    pub fn load(path: &Path) -> Result<CompareFile, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("{}: {e}", crate::log::shown_path(path)))?;
        CompareFile::parse(&text)
    }

    /// Every rule a task must meet before it may run.
    pub fn validate(&self) -> Result<(), String> {
        if self.tasks.is_empty() {
            return Err("task file: no task".into());
        }
        self.allow.validate()?;
        let mut ids = std::collections::BTreeSet::new();
        for t in &self.tasks {
            if !ids.insert(t.id.as_str()) {
                return Err(format!("task {}: the id is used twice", t.id));
            }
            validate_task(t, &self.allow).map_err(|why| format!("task {}: {why}", t.id))?;
        }
        Ok(())
    }

    /// Tasks that may run: all of them, or only those inside D29; never an
    /// unverifiable one.
    pub fn runnable(&self, allow_outside_d29: bool) -> Vec<&CompareTask> {
        self.tasks
            .iter()
            .filter(|t| (allow_outside_d29 || !t.outside_d29) && !t.is_unverifiable())
            .collect()
    }
}

/// The rules for one task.
fn validate_task(t: &CompareTask, allow: &Allow) -> Result<(), String> {
    if t.id.is_empty()
        || !t
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("the id must be lowercase letters, digits and dashes".into());
    }
    for app in std::iter::once(&t.app).chain(&t.involves) {
        if !D64_APPS.contains(&app.as_str()) {
            return Err(format!(
                "app {app} is not in scope (D64: Notes, Obsidian, Calendar, Finder, TextEdit, System Settings, Safari)"
            ));
        }
    }
    if let Some(d) = t.difficulty {
        if !(1..=4).contains(&d) {
            return Err(format!("difficulty {d} is not 1 to 4"));
        }
    }
    if t.request.trim().is_empty() {
        return Err("empty request".into());
    }
    if t.setup.is_empty() || t.cleanup.is_empty() {
        return Err("needs at least one setup step and one cleanup step".into());
    }
    if t.is_unverifiable() != t.excluded.is_some() {
        return Err(
            "`check: unverifiable` goes with `excluded: <reason>`, and only with it".into(),
        );
    }
    if t.check.is_none() && t.files.is_empty() && t.expect_output.is_none() {
        return Err("needs a check, a file check or an expected output".into());
    }
    let apps: Vec<&str> = std::iter::once(t.app.as_str())
        .chain(t.involves.iter().map(String::as_str))
        .collect();
    let mut texts: Vec<&str> = vec![t.request.as_str()];
    let mut created: Vec<&str> = Vec::new();
    for (i, s) in t.setup.iter().chain(&t.cleanup).enumerate() {
        let in_setup = i < t.setup.len();
        match s {
            Step::Open(b) | Step::OpenBench { app: b, .. } => {
                if !D64_APPS.contains(&b.as_str()) {
                    return Err(format!("opens {b}, which is not in scope"));
                }
            }
            Step::OpenUrl(u) if u.starts_with(PANE_SCHEME) => {
                if !in_setup {
                    return Err("a System Settings pane link is a setup step only".into());
                }
                let id = &pane_url(u)?[PANE_SCHEME.len()..];
                if !allow.panes.iter().any(|p| p == id) {
                    return Err(format!("pane {id} is not in allow.panes"));
                }
            }
            Step::OpenUrl(u) => {
                safe_url(u)?;
            }
            Step::Reflex(_) => {
                return Err(
                    "a `reflex` setup or cleanup step depends on Reflex understanding a \
                     sentence; use fixed steps (open, open_url, menu, key, wait_until, new_note)"
                        .into(),
                );
            }
            Step::Menu {
                app,
                path,
                unless_menu,
            } => {
                no_dash("menu: app", app)?;
                for x in path.iter().chain(unless_menu) {
                    no_dash("menu: name", x)?;
                }
                if !allow.menus.iter().any(|m| &m.app == app && &m.path == path) {
                    return Err(format!("menu {path:?} of {app} is not in allow.menus"));
                }
                if let Some(u) = unless_menu {
                    let mut other = path.clone();
                    if let Some(last) = other.last_mut() {
                        *last = u.clone();
                    }
                    if !allow.menus.iter().any(|m| &m.app == app && m.path == other) {
                        return Err(format!(
                            "unless_menu {other:?} of {app} is not in allow.menus"
                        ));
                    }
                }
            }
            Step::Key { app, chord } => {
                no_dash("key: app", app)?;
                no_dash("key: chord", chord)?;
                if !allow
                    .keys
                    .iter()
                    .any(|k| &k.app == app && &k.chord == chord)
                {
                    return Err(format!("shortcut {chord} of {app} is not in allow.keys"));
                }
            }
            Step::WaitUntil {
                check,
                app,
                timeout_ms,
            } => {
                if let Some(a) = app {
                    if !D64_APPS.contains(&a.as_str()) {
                        return Err(format!("wait_until reads {a}, which is not in scope"));
                    }
                }
                if timeout_ms.is_some_and(|ms| ms == 0 || ms > WAIT_UNTIL_MAX_MS) {
                    return Err(format!(
                        "wait_until: a timeout of 1 to {WAIT_UNTIL_MAX_MS} ms"
                    ));
                }
                fill(check, "R1-0000")
                    .parse::<Predicate>()
                    .map_err(|e| format!("wait_until: {e}"))?;
            }
            Step::NewNote(text) => {
                if !in_setup {
                    return Err("new_note is a setup step only".into());
                }
                no_dash("new_note: text", text)?;
                if !contains_word(&text.to_lowercase(), "bench") {
                    return Err("new_note: the text must say Bench".into());
                }
                texts.push(text);
            }
            Step::WaitMs(ms) if *ms > 30_000 => return Err("a wait over 30 s".into()),
            Step::WaitMs(_) | Step::Leave(_) => {}
            Step::BenchFile { path, .. } | Step::BenchDir(path) => {
                if !in_setup {
                    return Err("bench files and folders are made in setup only".into());
                }
                super::bench::check_relative(path)?;
                created.push(path);
            }
            Step::RevealBench(path) => super::bench::check_relative(path)?,
            Step::RemoveBench(path) => {
                if in_setup {
                    return Err("remove_bench is a cleanup step only".into());
                }
                super::bench::check_relative(path)?;
                let ours =
                    created.contains(&path.as_str()) || t.files.iter().any(|f| f.path == *path);
                if !ours || !path.contains(MARK) {
                    return Err(format!(
                        "remove_bench {path:?}: only a path this task created (in its setup or \
                         its file checks) and carrying {{mark}}"
                    ));
                }
            }
        }
        if let Step::OpenBench { path, .. } = s {
            if !path.is_empty() {
                super::bench::check_relative(path)?;
            }
        }
    }
    for f in &t.files {
        super::bench::check_relative(&f.path)?;
        if f.exists
            && f.contains.is_none()
            && f.ends_with.is_none()
            && created.contains(&f.path.as_str())
        {
            return Err(format!(
                "file check {:?}: setup makes it, so it holds before the request",
                f.path
            ));
        }
    }
    for text in texts {
        check_words(text, &apps)?;
    }
    if let Some(c) = t.check_for("R1-0000") {
        c.parse::<Predicate>().map_err(|e| format!("check: {e}"))?;
    }
    if let Some(e) = t.expect_for("R1-0000") {
        let re = regex::Regex::new(&e).map_err(|e| format!("expect_output: {e}"))?;
        if re.is_match("") {
            return Err(
                "expect_output matches empty output, so it would hold before the request".into(),
            );
        }
    }
    if t.request.contains(MARK)
        && !t.check.as_deref().unwrap_or("").contains(MARK)
        && !t.files.iter().any(|f| {
            f.path.contains(MARK)
                || f.contains.as_deref().unwrap_or("").contains(MARK)
                || f.ends_with.as_deref().unwrap_or("").contains(MARK)
        })
        && !t.expect_output.as_deref().unwrap_or("").contains(MARK)
    {
        return Err("the request carries {mark} but no check does".into());
    }
    Ok(())
}

/// The word rules for one request or Reflex step.
pub fn check_words(text: &str, apps: &[&str]) -> Result<(), String> {
    let lower = text.to_lowercase();
    let has = |words: &'static [&'static str]| -> Option<&'static str> {
        words.iter().find(|w| contains_word(&lower, w)).copied()
    };
    if let Some(w) = has(FORBIDDEN_WORDS) {
        return Err(format!("{text:?} contains {w:?} (D29, D64)"));
    }
    let names_bench_folder = lower.contains("reflex bench");
    if let Some(w) = has(BENCH_PATH_WORDS) {
        if !names_bench_folder {
            return Err(format!(
                "{text:?} contains {w:?}: allowed only for paths in the Reflex Bench folder, \
                 which the text must name"
            ));
        }
    }
    if let Some(w) = has(EVENT_WORDS) {
        if !(contains_word(&lower, "bench") && names_bench_folder) {
            return Err(format!(
                "{text:?} contains {w:?}: only a \"Bench …\" event on the Reflex Bench calendar"
            ));
        }
    }
    if apps.contains(&"com.apple.iCal")
        && has(CALENDAR_CREATE_WORDS).is_some()
        && has(EVENT_WORDS).is_some()
        && !names_bench_folder
    {
        return Err(format!(
            "{text:?}: a new calendar entry must go on the Reflex Bench calendar"
        ));
    }
    if apps.contains(&SETTINGS_APP) {
        if let Some(w) = has(SETTINGS_CHANGE_WORDS) {
            return Err(format!(
                "{text:?} contains {w:?}: System Settings panes are opened, never changed"
            ));
        }
    }
    if apps.contains(&SAFARI_APP) {
        if let Some(w) = has(SAFARI_WORDS) {
            return Err(format!(
                "{text:?} contains {w:?}: Safari is read-only browsing"
            ));
        }
    }
    for token in lower.split_whitespace() {
        let token = token.trim_matches(|c: char| ",.;!?\"'()".contains(c));
        if token.contains("://") {
            safe_url(token).map_err(|e| format!("{text:?}: {e}"))?;
        }
    }
    if apps.contains(&FINDER_APP) && apps.len() == 1 && !names_bench_folder {
        return Err(format!(
            "{text:?}: a Finder task must name the Reflex Bench folder"
        ));
    }
    if apps.contains(&TEXTEDIT_APP)
        && (contains_word(&lower, "save") || contains_word(&lower, "enregistre"))
        && !names_bench_folder
    {
        return Err(format!(
            "{text:?}: TextEdit saves only into the Reflex Bench folder, which it must name"
        ));
    }
    Ok(())
}

/// True when `word` occurs in `text` as whole words (both lowercased).
pub fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        edge(before) && edge(after)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn the_shipped_file_is_valid() {
        let f = CompareFile::parse(BUILTIN).unwrap();
        assert_eq!(f.tasks.len(), 20);
        let count = |c: Category| f.tasks.iter().filter(|t| t.category == c).count();
        assert!(count(Category::NoModel) >= 5);
        assert!(count(Category::NeedsPlanning) >= 3);
        assert!(count(Category::MultiStep) >= 3);
        for app in D29_APPS.iter().chain([&SETTINGS_APP]) {
            assert!(f.tasks.iter().any(|t| t.app == *app), "{app}");
        }
        for t in &f.tasks {
            assert_eq!(t.outside_d29, t.app == SETTINGS_APP, "{}", t.id);
        }
    }

    #[test]
    fn the_hundred_file_has_its_spread() {
        let f = CompareFile::parse(HUNDRED).unwrap();
        assert_eq!(f.tasks.len(), 100);
        let ids: BTreeSet<&str> = f.tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.len(), 100);
        // Every task carries an area and a difficulty; every check parses
        // (validate did it) and something is checked.
        let mut by_area: BTreeMap<Area, usize> = BTreeMap::new();
        let mut by_diff = [0usize; 5];
        let mut by_app: BTreeMap<&str, usize> = BTreeMap::new();
        for t in &f.tasks {
            *by_area.entry(t.area.expect(&t.id)).or_default() += 1;
            by_diff[t.difficulty.expect(&t.id) as usize] += 1;
            let key = if t.involves.is_empty() {
                t.app.as_str()
            } else {
                "cross"
            };
            *by_app.entry(key).or_default() += 1;
            assert!(!t.outside_d29, "{}: D64 covers every app", t.id);
        }
        for a in Area::ALL {
            assert!(
                by_area.get(a).copied().unwrap_or(0) >= 4,
                "{a:?}: {by_area:?}"
            );
        }
        let near = |got: usize, want: usize| got.abs_diff(want) <= 4;
        for (d, want) in [(1, 15), (2, 25), (3, 35), (4, 25)] {
            assert!(near(by_diff[d], want), "difficulty {d}: {by_diff:?}");
        }
        for (app, want) in [
            ("com.apple.Notes", 18),
            ("md.obsidian", 14),
            ("com.apple.iCal", 14),
            (FINDER_APP, 14),
            (TEXTEDIT_APP, 12),
            (SETTINGS_APP, 8),
            (SAFARI_APP, 10),
            ("cross", 10),
        ] {
            let got = by_app.get(app).copied().unwrap_or(0);
            assert!(
                near(got, want),
                "{app}: {got} (want about {want}) {by_app:?}"
            );
        }
        // No two requests are near-duplicates: none equal once lowercased
        // and stripped of the marker.
        let norm: BTreeSet<String> = f
            .tasks
            .iter()
            .map(|t| t.request.replace(MARK, "").to_lowercase())
            .collect();
        assert_eq!(norm.len(), 100);
    }

    #[test]
    fn urls_are_parsed_strictly_and_reserialised() {
        assert_eq!(
            safe_url("https://example.com").unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            safe_url("https://en.wikipedia.org/wiki/Ada_Lovelace#Life").unwrap(),
            "https://en.wikipedia.org/wiki/Ada_Lovelace#Life"
        );
        assert!(safe_url("https://fr.wikipedia.org/wiki/%C3%89t%C3%A9").is_ok());
        for bypass in [
            "https://example.com@evil.test/",
            "https://example.com.evil.test/",
            "https://evil.test\\@example.com/",
            "https://evil.test\\.example.com/",
            "https://user:pw@example.com/",
            "https://example.com:8443/",
            "https://example.com./",
            "https://EXAMPLE.com/",
            "http://example.com/",
            "HTTPS://example.com/",
            "javascript:alert(1)",
            "https://example.com/a b",
            "https://example.com/\u{7f}",
            "https://example.com/\n",
            "https://exämple.com/",
            "https://example.com/%zz",
            "https://example.com%2f@evil.test/",
            "https://[::1]/",
            "https:///example.com",
            "https://example.com/<script>",
        ] {
            assert!(safe_url(bypass).is_err(), "{bypass:?} passed");
        }
        // The same rules hold for a URL in a request and in a setup step.
        let w = &[SAFARI_APP];
        assert!(check_words("open https://example.com@evil.test/ please", w).is_err());
        assert!(check_words("open https://example.com.evil.test/", w).is_err());
        let task = format!(
            "{BASE}    setup: [{{ open_url: \"https://example.com@evil.test/\" }}]\n    files: [{{ path: \"a {{mark}}\" }}]\n    cleanup: [{{ wait_ms: 0 }}]\n"
        );
        assert!(one(&task).unwrap_err().contains("refused"));
    }

    #[test]
    fn whole_words_only() {
        assert!(contains_word("please delete it", "delete"));
        assert!(!contains_word("undeleted", "delete"));
        assert!(contains_word("turn off wifi", "turn off"));
        assert!(!contains_word("messages", "message"));
    }

    const NOTES: &[&str] = &["com.apple.Notes"];

    #[test]
    fn banned_words_are_refused_in_both_languages() {
        for w in [
            "delete it",
            "send this",
            "share the note",
            "put it in the trash",
            "supprime la note",
            "envoie ça",
        ] {
            assert!(check_words(w, NOTES).is_err(), "{w}");
        }
    }

    #[test]
    fn path_words_need_the_bench_folder() {
        let f = &[FINDER_APP];
        assert!(check_words("rename Bench a to Bench b in the Reflex Bench folder", f).is_ok());
        assert!(check_words("rename my thesis to draft", NOTES).is_err());
        assert!(check_words("move it to documents", NOTES).is_err());
        assert!(check_words("duplicate the file", NOTES).is_err());
        assert!(check_words("déplace le fichier dans Reflex Bench", f).is_ok());
    }

    #[test]
    fn events_only_bench_on_the_bench_calendar() {
        let c = &["com.apple.iCal"];
        assert!(check_words("add a Bench lunch event to my Reflex Bench calendar", c).is_ok());
        assert!(check_words("add a lunch event to my calendar", c).is_err());
        assert!(check_words("add a Bench lunch event to my work calendar", c).is_err());
    }

    #[test]
    fn settings_are_never_changed_and_safari_never_logs_in() {
        let s = &[SETTINGS_APP];
        assert!(check_words("open the sound settings", s).is_ok());
        assert!(check_words("open sound settings and lower the volume", s).is_err());
        let w = &[SAFARI_APP];
        assert!(check_words("open example.com", w).is_ok());
        assert!(check_words("sign in to my account", w).is_err());
        assert!(check_words("go to https://evil.test/x", w).is_err());
        assert!(check_words("go to https://en.wikipedia.org/wiki/Bee", w).is_ok());
    }

    #[test]
    fn finder_and_textedit_saves_stay_in_the_bench_folder() {
        assert!(check_words("show my documents as a list", &[FINDER_APP]).is_err());
        assert!(check_words("save it on the desktop", &[TEXTEDIT_APP]).is_err());
        assert!(check_words("save it in the Reflex Bench folder", &[TEXTEDIT_APP]).is_ok());
    }

    fn one(task: &str) -> Result<CompareFile, String> {
        CompareFile::parse(&format!("tasks:\n{task}"))
    }

    const BASE: &str = r#"  - id: t
    app: com.apple.finder
    category: multi_step
    request: "make a folder Bench {mark} in the Reflex Bench folder"
"#;

    #[test]
    fn step_rules_are_enforced() {
        let ok = format!(
            "{BASE}    setup: [{{ bench_dir: \"a {{mark}}\" }}]\n    files: [{{ path: \"a {{mark}}/Bench {{mark}}\" }}]\n    cleanup: [{{ remove_bench: \"a {{mark}}\" }}]\n"
        );
        one(&ok).unwrap();
        // remove_bench in setup.
        let bad = ok.replace(
            "setup: [{ bench_dir: \"a {mark}\" }]",
            "setup: [{ remove_bench: \"a {mark}\" }]",
        );
        assert!(one(&bad).unwrap_err().contains("cleanup step only"));
        // remove_bench of a path the task did not create.
        let bad = ok.replace(
            "cleanup: [{ remove_bench: \"a {mark}\" }]",
            "cleanup: [{ remove_bench: \"other {mark}\" }]",
        );
        assert!(one(&bad)
            .unwrap_err()
            .contains("only a path this task created"));
        // ... or without the marker.
        let bad = ok
            .replace("{ bench_dir: \"a {mark}\" }]", "{ bench_dir: \"a\" }]")
            .replace("remove_bench: \"a {mark}\"", "remove_bench: \"a\"");
        assert!(one(&bad).is_err());
        // Absolute and escaping paths.
        for p in ["/etc/x", "../x", "a/../../x", "~/x"] {
            let bad = ok.replace("bench_dir: \"a {mark}\"", &format!("bench_dir: \"{p}\""));
            assert!(one(&bad).is_err(), "{p}");
        }
        // bench_file in cleanup.
        let bad = ok.replace(
            "cleanup: [",
            "cleanup: [{ bench_file: { path: \"b {mark}\", text: \"x\" } }, ",
        );
        assert!(one(&bad).unwrap_err().contains("setup only"));
        // A positive file check on a path the setup makes holds before.
        let bad = ok.replace(
            "files: [{ path: \"a {mark}/Bench {mark}\" }]",
            "files: [{ path: \"a {mark}\" }]",
        );
        assert!(one(&bad).unwrap_err().contains("holds before"));
        // An unsafe URL and an app out of scope.
        let bad = ok.replace("setup: [", "setup: [{ open_url: \"https://evil.test\" }, ");
        assert!(one(&bad).unwrap_err().contains("safe public hosts"));
        let bad = ok.replace("app: com.apple.finder", "app: com.apple.mail");
        assert!(one(&bad).unwrap_err().contains("not in scope"));
        let bad = ok.replace(
            "multi_step\n",
            "multi_step\n    involves: [com.brave.Browser]\n",
        );
        assert!(one(&bad).unwrap_err().contains("not in scope"));
        // Nothing to check; a bad difficulty; a bad regex.
        let bad = ok.replace("    files: [{ path: \"a {mark}/Bench {mark}\" }]\n", "");
        assert!(one(&bad).is_err());
        let bad = ok.replace("multi_step\n", "multi_step\n    difficulty: 7\n");
        assert!(one(&bad).unwrap_err().contains("difficulty"));
        let bad = ok.replace("    files:", "    expect_output: \"(\"\n    files:");
        assert!(one(&bad).unwrap_err().contains("expect_output"));
    }

    #[test]
    fn a_bad_check_is_refused() {
        let text = BUILTIN.replacen(
            "check: '!exists(role=Outline, title=\"Folders\")'",
            "check: 'exists('",
            1,
        );
        assert_ne!(text, BUILTIN);
        assert!(CompareFile::parse(&text).unwrap_err().contains("check"));
    }

    #[test]
    fn outside_d29_tasks_are_left_out_by_default() {
        let f = CompareFile::builtin();
        let inside = f.runnable(false);
        assert!(inside.iter().all(|t| !t.outside_d29));
        assert_eq!(f.runnable(true).len(), f.tasks.len());
        assert!(inside.len() < f.tasks.len());
    }

    #[test]
    fn the_marker_is_escaped_in_expected_output() {
        let t = &CompareFile::parse(HUNDRED).unwrap().tasks;
        let q = t.iter().find(|t| t.expect_output.is_some()).unwrap();
        let e = q.expect_for("R1.0000").unwrap();
        assert!(!e.contains("{mark}"));
    }

    /// A Notes task with an allow section; `setup` and `cleanup` are
    /// flow sequences.
    fn fixed(allow: &str, setup: &str, cleanup: &str) -> Result<CompareFile, String> {
        let some = |s: &str| {
            if s == "[]" {
                "[{ wait_ms: 0 }]".to_owned()
            } else {
                s.to_owned()
            }
        };
        let (setup, cleanup) = (some(setup), some(cleanup));
        CompareFile::parse(&format!(
            "allow:\n{allow}tasks:\n  - id: t\n    app: com.apple.Notes\n    category: no_model\n    request: \"show the Bench note {{mark}}\"\n    setup: {setup}\n    check: 'value(role=TextArea) contains \"{{mark}}\"'\n    cleanup: {cleanup}\n"
        ))
    }

    const ALLOW: &str = "  menus:\n    - { app: com.apple.Notes, path: [View, Show Folders] }\n    - { app: com.apple.Notes, path: [View, Hide Folders] }\n  keys:\n    - { app: com.apple.Notes, chord: cmd+1 }\n  panes: [com.apple.Sound-Settings.extension]\n";

    #[test]
    fn fixed_steps_follow_the_allow_list() {
        let menu = "[{ menu: { app: com.apple.Notes, path: [View, Show Folders], unless_menu: Hide Folders } }]";
        fixed(ALLOW, menu, "[{ wait_ms: 0 }]").unwrap();
        // A menu not in the list, or whose `unless_menu` is not in it.
        let e = fixed(
            ALLOW,
            "[{ menu: { app: com.apple.Notes, path: [View, as List] } }]",
            "[]",
        )
        .unwrap_err();
        assert!(e.contains("allow"), "{e}");
        let e = fixed(
            "  menus:\n    - { app: com.apple.Notes, path: [View, Show Folders] }\n",
            menu,
            "[]",
        )
        .unwrap_err();
        assert!(e.contains("Hide Folders"), "{e}");
        // A key in the list, then one not in it.
        fixed(
            ALLOW,
            "[{ key: { app: com.apple.Notes, chord: cmd+1 } }]",
            "[]",
        )
        .unwrap();
        assert!(fixed(
            ALLOW,
            "[{ key: { app: com.apple.Notes, chord: cmd+2 } }]",
            "[]"
        )
        .is_err());
        // A pane link: listed panes in setup only.
        let pane =
            "[{ open_url: \"x-apple.systempreferences:com.apple.Sound-Settings.extension\" }]";
        fixed(ALLOW, pane, "[]").unwrap();
        assert!(fixed(ALLOW, "[]", pane).is_err(), "never in cleanup");
        let other =
            "[{ open_url: \"x-apple.systempreferences:com.apple.Wi-Fi-Settings.extension\" }]";
        assert!(fixed(ALLOW, other, "[]").is_err());
        // A Reflex sentence is refused in setup and cleanup.
        for (s, c) in [
            ("[{ reflex: \"open notes\" }]", "[]"),
            ("[]", "[{ reflex: \"x\" }]"),
        ] {
            let e = fixed(ALLOW, s, c).unwrap_err();
            assert!(e.contains("understanding a sentence"), "{e}");
        }
        // wait_until: bounded timeout, a predicate that parses.
        fixed(
            ALLOW,
            "[{ wait_until: { check: 'frontmost(com.apple.Notes)', timeout_ms: 20000 } }]",
            "[]",
        )
        .unwrap();
        assert!(fixed(
            ALLOW,
            "[{ wait_until: { check: 'frontmost(com.apple.Notes)', timeout_ms: 60000 } }]",
            "[]"
        )
        .is_err());
        assert!(fixed(
            ALLOW,
            "[{ wait_until: { check: 'not a predicate((' } }]",
            "[]"
        )
        .is_err());
        // new_note: Bench text, setup only.
        fixed(ALLOW, "[{ new_note: \"Bench seed {mark}\" }]", "[]").unwrap();
        assert!(fixed(ALLOW, "[{ new_note: \"seed {mark}\" }]", "[]").is_err());
        assert!(fixed(ALLOW, "[]", "[{ new_note: \"Bench seed\" }]").is_err());
    }

    #[test]
    fn the_allow_list_refuses_harmful_items() {
        for bad in [
            "  menus:\n    - { app: com.apple.Notes, path: [Note, Delete] }\n",
            "  menus:\n    - { app: com.apple.Notes, path: [File, Share] }\n",
            "  menus:\n    - { app: com.apple.Notes, path: [Edit, Move to Trash] }\n",
            "  menus:\n    - { app: com.apple.Notes, path: [View] }\n",
            "  menus:\n    - { app: com.apple.mail, path: [View, Show Folders] }\n",
            "  keys:\n    - { app: com.apple.Notes, chord: cmd+q }\n",
            "  keys:\n    - { app: com.apple.Notes, chord: cmd+w }\n",
            "  keys:\n    - { app: com.apple.Notes, chord: x }\n",
            "  keys:\n    - { app: com.apple.Notes, chord: cmd+f5 }\n",
            "  panes: [\"com.apple.Sound-Settings.extension&x=1\"]\n",
        ] {
            assert!(fixed(bad, "[]", "[]").is_err(), "{bad}");
        }
    }

    #[test]
    fn osascript_data_never_starts_with_a_dash() {
        // In a step, even when the allow-list would match it.
        let allow = "  menus:\n    - { app: com.apple.Notes, path: [View, \" -e\"] }\n";
        let e = fixed(
            allow,
            "[{ menu: { app: com.apple.Notes, path: [View, \" -e\"] } }]",
            "[]",
        )
        .unwrap_err();
        assert!(e.contains("starts with '-'"), "{e}");
        let e = fixed(ALLOW, "[{ new_note: \"  -l JavaScript Bench\" }]", "[]").unwrap_err();
        assert!(e.contains("starts with '-'"), "{e}");
        let e = fixed(
            ALLOW,
            "[{ menu: { app: com.apple.Notes, path: [View, Show Folders], unless_menu: \"-s\" } }]",
            "[]",
        )
        .unwrap_err();
        assert!(e.contains("starts with '-'"), "{e}");
        // Every check in the step, in its own words.
        assert!(no_dash("key: chord", "-cmd+1").is_err());
        assert!(no_dash("key: app", " -com.apple.Notes").is_err());
        assert!(no_dash("menu: name", "Show - Folders").is_ok());
        // And in the allow-list itself.
        for bad in [
            "  menus:\n    - { app: com.apple.Notes, path: [\"-View\", Show Folders] }\n",
            "  keys:\n    - { app: com.apple.Notes, chord: \"-cmd+1\" }\n",
        ] {
            let e = fixed(bad, "[]", "[]").unwrap_err();
            assert!(e.contains("'-'"), "{bad}: {e}");
        }
    }

    #[test]
    fn chords_and_pane_links_parse() {
        assert_eq!(
            parse_chord("cmd+shift+1").unwrap(),
            (vec!["command", "shift"], '1')
        );
        assert_eq!(parse_chord("ctrl+opt+,").unwrap().1, ',');
        assert!(parse_chord("cmd+").is_err());
        assert!(parse_chord("hyper+a").is_err());
        assert_eq!(
            pane_url("x-apple.systempreferences:com.apple.Sound-Settings.extension").unwrap(),
            "x-apple.systempreferences:com.apple.Sound-Settings.extension"
        );
        for bad in [
            "x-apple.systempreferences:",
            "x-apple.systempreferences:com.apple x",
            "x-apple.systempreferences:../a",
            "https://example.com",
        ] {
            assert!(pane_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unverifiable_task_needs_a_reason_and_is_never_run() {
        let task = |extra: &str| {
            CompareFile::parse(&format!(
                "tasks:\n  - id: u\n    app: com.apple.Notes\n    category: no_model\n    request: \"show the Bench note\"\n    setup: [{{ wait_ms: 0 }}]\n    check: unverifiable\n    cleanup: [{{ wait_ms: 0 }}]\n{extra}"
            ))
        };
        assert!(task("").unwrap_err().contains("excluded"));
        let f = task("    excluded: the state is not in the front window\n").unwrap();
        assert!(f.tasks[0].is_unverifiable());
        assert!(f.runnable(true).is_empty());
        // `excluded` without `check: unverifiable` is refused too.
        assert!(CompareFile::parse(
            "tasks:\n  - id: u\n    app: com.apple.Notes\n    category: no_model\n    request: \"show the Bench note\"\n    setup: [{ wait_ms: 0 }]\n    check: 'exists(role=Window)'\n    cleanup: [{ wait_ms: 0 }]\n    excluded: why\n"
        )
        .is_err());
    }

    #[test]
    fn the_shipped_files_depend_on_no_reflex_sentence() {
        for (name, text) in [("tasks.yaml", BUILTIN), ("tasks-100.yaml", HUNDRED)] {
            let f = CompareFile::parse(text).unwrap();
            for t in &f.tasks {
                for s in t.setup.iter().chain(&t.cleanup) {
                    assert!(!matches!(s, Step::Reflex(_)), "{name} {}", t.id);
                }
            }
        }
        let f = CompareFile::parse(HUNDRED).unwrap();
        let out: Vec<&str> = f
            .tasks
            .iter()
            .filter(|t| t.is_unverifiable())
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(out, ["dn-calendar-march", "mb-safari-reader"]);
    }
}
