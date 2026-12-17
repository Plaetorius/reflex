//! Preferences stated in words (CAPABILITIES row 28): "remember that …",
//! "forget that …" and "what do you remember", handled on this Mac with no
//! model.
//!
//! Two kinds act locally:
//!
//! - an app nickname ("call Calendar cal", "when I say cal I mean
//!   Calendar"): the nickname stands for that app in later requests;
//! - a default app for a category ("always open links in Safari", "when I
//!   say music I mean Spotify"; categories browser, music, mail, notes):
//!   a request that names the category means that app.
//!
//! Both act only where a request names an app: after a word that takes one
//! ("open", "switch to", "in", …, see [`APP_INTRODUCERS`]), so the words of
//! a message are left alone. The app must be installed.
//!
//! Anything else is kept as free text and only ever passed to the planner,
//! with the custom instructions (D59 rules: it can choose among ways of
//! doing something, never change a risk, a check or a confirmation).
//!
//! Kept in `preferences.yaml` in the support folder, written whole (to a
//! temporary file, then renamed); listed in `get_settings`; never sent over
//! the engine socket, and a request from it can neither change nor list
//! them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file in the support folder.
pub const PREFERENCES_FILE: &str = "preferences.yaml";

/// The most free-text preferences kept.
pub const MAX_NOTES: usize = 20;

/// The longest free-text preference, in bytes.
pub const MAX_NOTE_BYTES: usize = 200;

/// The most nicknames kept.
pub const MAX_NICKNAMES: usize = 50;

/// What the user asked Reflex to remember.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    /// Nickname (lowercase words) → bundle id.
    pub nicknames: BTreeMap<String, String>,
    /// Category (`browser`, `music`, `mail`, `notes`) → bundle id.
    pub defaults: BTreeMap<String, String>,
    /// Anything else, as said, for the planner only.
    pub notes: Vec<String>,
}

/// A category of app a request may name instead of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// "browser", "links", "the web".
    Browser,
    /// "music".
    Music,
    /// "mail", "email".
    Mail,
    /// "notes".
    Notes,
}

impl Category {
    /// Every category.
    pub const ALL: [Category; 4] = [
        Category::Browser,
        Category::Music,
        Category::Mail,
        Category::Notes,
    ];

    /// Its key in [`Preferences::defaults`].
    pub fn key(self) -> &'static str {
        match self {
            Category::Browser => "browser",
            Category::Music => "music",
            Category::Mail => "mail",
            Category::Notes => "notes",
        }
    }

    /// The words that name it in a request, longest first.
    fn words(self) -> &'static [&'static str] {
        match self {
            Category::Browser => &[
                "web browser",
                "browser",
                "the web",
                "websites",
                "links",
                "web",
            ],
            Category::Music => &["music app", "music"],
            Category::Mail => &["email app", "mail app", "e-mail", "email", "emails", "mail"],
            Category::Notes => &["notes app", "note taking", "notes"],
        }
    }

    /// The words that name it where a request names an app, longest first:
    /// fewer than [`Category::words`] ("on the web" stays a web search).
    fn request_words(self) -> &'static [&'static str] {
        match self {
            Category::Browser => &["web browser", "browser"],
            Category::Music => &["music app", "music"],
            Category::Mail => &["email app", "mail app", "email", "mail"],
            Category::Notes => &["notes app", "notes"],
        }
    }

    /// The category `words` name, when they name one exactly.
    fn of(words: &str) -> Option<Category> {
        let w = words
            .trim()
            .trim_start_matches("my ")
            .trim_start_matches("the ");
        Category::ALL
            .into_iter()
            .find(|c| c.words().contains(&w) || c.key() == w)
    }

    fn from_key(key: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.key() == key)
    }
}

/// A preference as said, before its app is looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Statement {
    /// A nickname for an app (the app's words as said).
    Nickname {
        /// The nickname, lowercase words.
        nickname: String,
        /// The app as said.
        app: String,
    },
    /// The app for a category.
    Default {
        /// The category.
        category: Category,
        /// The app as said.
        app: String,
    },
    /// Anything else, as said.
    Note(String),
}

/// A preference command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// "remember that …": what follows.
    Remember(String),
    /// "forget that …": what follows.
    Forget(String),
    /// "forget everything you remember".
    ForgetAll,
    /// "what do you remember".
    List,
}

/// Lowercase words, punctuation dropped except inside a word ("e-mail").
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// The command `text` is, if any. The rest keeps its words as said
/// (outer punctuation and quotes dropped).
pub fn command(text: &str) -> Option<Command> {
    let w = words(text);
    let mut w: &[String] = &w;
    for polite in [
        &["please"][..],
        &["reflex"],
        &["hey", "reflex"],
        &["can", "you"],
    ] {
        if w.len() > polite.len() && w.iter().zip(polite).all(|(a, b)| a == b) {
            w = &w[polite.len()..];
        }
    }
    let joined = w.join(" ");
    let listing = [
        "what do you remember",
        "what do you remember about me",
        "what have you remembered",
        "what are my preferences",
        "list my preferences",
    ];
    if listing.contains(&joined.as_str()) {
        return Some(Command::List);
    }
    let all = [
        "forget everything you remember",
        "forget all my preferences",
        "forget my preferences",
    ];
    if all.contains(&joined.as_str()) {
        return Some(Command::ForgetAll);
    }
    // The rest as said: from the original text, after the command words.
    let rest = |n: usize| -> Option<String> {
        let original: Vec<&str> = text.split_whitespace().collect();
        let skip = original.len().checked_sub(w.len())? + n;
        let r = original.get(skip..)?.join(" ");
        let r = r
            .trim()
            .trim_end_matches(['.', '!', '?'])
            .trim_matches(['"', '\'', '\u{201c}', '\u{201d}'])
            .trim()
            .to_owned();
        (!r.is_empty()).then_some(r)
    };
    match w {
        [a, b, ..] if a == "remember" && b == "that" => rest(2).map(Command::Remember),
        [a, b, ..] if a == "forget" && b == "that" => rest(2).map(Command::Forget),
        _ => None,
    }
}

/// Drops quotes round a nickname or an app.
fn unquote(s: &str) -> String {
    s.trim()
        .trim_matches(['"', '\'', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}'])
        .trim()
        .to_owned()
}

/// What a preference says. See the module documentation for the forms.
pub fn statement(text: &str) -> Statement {
    let w = words(text);
    let joined = w.join(" ");
    let split = |at: &str| -> Option<(String, String)> {
        let i = joined.find(at)?;
        let (a, b) = (joined[..i].trim(), joined[i + at.len()..].trim());
        (!a.is_empty() && !b.is_empty()).then(|| (a.to_owned(), b.to_owned()))
    };
    let named = |said: String, app: String| match Category::of(&said) {
        Some(category) => Statement::Default { category, app },
        None => Statement::Nickname {
            nickname: unquote(&said),
            app,
        },
    };
    // "when I say X I mean Y", "by X I mean Y".
    for (open, mid) in [("when i say ", " i mean "), ("by ", " i mean ")] {
        if let Some(rest) = joined.strip_prefix(open) {
            if let Some(i) = rest.find(mid) {
                let (x, y) = (&rest[..i], &rest[i + mid.len()..]);
                if !x.trim().is_empty() && !y.trim().is_empty() {
                    return named(x.trim().to_owned(), y.trim().to_owned());
                }
            }
        }
    }
    // "always open links in Safari", "open links in Safari".
    for open in ["always open links in ", "open links in ", "always use "] {
        if let Some(app) = joined.strip_prefix(open) {
            if open == "always use " {
                if let Some((app, cat)) = app.split_once(" for ") {
                    if let Some(category) = Category::of(cat) {
                        return Statement::Default {
                            category,
                            app: app.to_owned(),
                        };
                    }
                }
                continue;
            }
            return Statement::Default {
                category: Category::Browser,
                app: app.to_owned(),
            };
        }
    }
    // "use Spotify for music", "use Safari as my browser".
    if let Some(rest) = joined.strip_prefix("use ") {
        for mid in [" for ", " as my ", " as the ", " as "] {
            if let Some((app, cat)) = rest.split_once(mid) {
                if let Some(category) = Category::of(cat) {
                    return Statement::Default {
                        category,
                        app: app.to_owned(),
                    };
                }
            }
        }
    }
    // "my browser is Safari", "my music app is Spotify".
    if let Some(rest) = joined.strip_prefix("my ") {
        if let Some((cat, app)) = rest.split_once(" is ") {
            if let Some(category) = Category::of(cat) {
                return Statement::Default {
                    category,
                    app: app.to_owned(),
                };
            }
        }
    }
    // "call Calendar 'cal'": the quoted words, else the last word.
    if joined.starts_with("call ") {
        let after = text
            .split_whitespace()
            .skip_while(|x| !x.eq_ignore_ascii_case("call"))
            .skip(1)
            .collect::<Vec<_>>()
            .join(" ");
        let quoted = after
            .find(['"', '\'', '\u{2018}', '\u{201c}'])
            .map(|i| (after[..i].trim().to_owned(), unquote(&after[i..])));
        let (app, nick) = match quoted {
            Some((app, nick)) if !app.is_empty() && !nick.is_empty() => (app, nick),
            _ => match w[1..].split_last() {
                Some((nick, app)) if !app.is_empty() => (app.join(" "), nick.clone()),
                _ => return Statement::Note(text.trim().to_owned()),
            },
        };
        return Statement::Nickname {
            nickname: words(&nick).join(" "),
            app: words(&app).join(" "),
        };
    }
    // "cal means Calendar", "cal is Calendar" (a short nickname only).
    for mid in [" means ", " is short for ", " is "] {
        if let Some((x, y)) = split(mid) {
            if Category::of(&x).is_some() || x.split_whitespace().count() <= 2 {
                return named(x, y);
            }
        }
    }
    Statement::Note(text.trim().to_owned())
}

/// Words after which a request names an app.
pub const APP_INTRODUCERS: &[&[&str]] = &[
    &["open"],
    &["launch"],
    &["start"],
    &["switch", "to"],
    &["go", "to"],
    &["bring", "up"],
    &["show"],
    &["quit"],
    &["close"],
    &["in"],
    &["on"],
    &["into"],
    &["using"],
    &["with"],
    &["from"],
    &["to"],
];

/// Articles between an introducer and the app, dropped with the
/// replacement ("open my browser" is "open Safari").
const ARTICLES: &[&str] = &["my", "the", "a"];

impl Preferences {
    /// True when nothing is kept.
    pub fn is_empty(&self) -> bool {
        self.nicknames.is_empty() && self.defaults.is_empty() && self.notes.is_empty()
    }

    /// The bundle id `words` stand for: a nickname, or a category with a
    /// default.
    fn app_for(&self, words: &str) -> Option<&str> {
        if let Some(b) = self.nicknames.get(words) {
            return Some(b);
        }
        let c = Category::ALL
            .into_iter()
            .find(|c| c.request_words().contains(&words))?;
        self.defaults.get(c.key()).map(String::as_str)
    }

    /// `text` with each nickname and category word that names an app
    /// (right after an [`APP_INTRODUCERS`] word, articles skipped) replaced
    /// by that app's name (`name_of` a bundle id). `None` when nothing was
    /// replaced.
    pub fn rewrite(&self, text: &str, name_of: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        if self.nicknames.is_empty() && self.defaults.is_empty() {
            return None;
        }
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let lower: Vec<String> = tokens
            .iter()
            .map(|t| {
                t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
                    .to_lowercase()
            })
            .collect();
        let longest = self
            .nicknames
            .keys()
            .map(|n| n.split_whitespace().count())
            .chain(Category::ALL.iter().flat_map(|c| {
                c.request_words()
                    .iter()
                    .map(|w| w.split_whitespace().count())
            }))
            .max()
            .unwrap_or(1);
        let mut out: Vec<String> = Vec::new();
        let mut changed = false;
        let mut i = 0;
        let mut after_intro = false;
        while i < tokens.len() {
            if after_intro {
                // Articles, then the longest run that stands for an app.
                let mut j = i;
                while j < tokens.len() && ARTICLES.contains(&lower[j].as_str()) {
                    j += 1;
                }
                let hit = (1..=longest.min(tokens.len().saturating_sub(j)))
                    .rev()
                    .find_map(|n| {
                        let said = lower[j..j + n].join(" ");
                        let bundle = self.app_for(&said)?;
                        Some((n, name_of(bundle)?))
                    });
                if let Some((n, name)) = hit {
                    // Keep the punctuation that ended the last word.
                    let last = tokens[j + n - 1];
                    let tail: String = last
                        .chars()
                        .rev()
                        .take_while(|c| !c.is_alphanumeric())
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    out.push(format!("{name}{tail}"));
                    changed = true;
                    i = j + n;
                    after_intro = false;
                    continue;
                }
            }
            let intro = APP_INTRODUCERS.iter().find(|p| {
                i + p.len() <= tokens.len()
                    && lower[i..i + p.len()]
                        .iter()
                        .zip(p.iter())
                        .all(|(a, b)| a == b)
            });
            match intro {
                Some(p) => {
                    out.extend(tokens[i..i + p.len()].iter().map(|t| t.to_string()));
                    i += p.len();
                    after_intro = true;
                }
                None => {
                    out.push(tokens[i].to_owned());
                    i += 1;
                    after_intro = false;
                }
            }
        }
        changed.then(|| out.join(" "))
    }

    /// One line per preference, for "what do you remember" (`name_of` a
    /// bundle id).
    pub fn listing(&self, name_of: &dyn Fn(&str) -> String) -> String {
        if self.is_empty() {
            return "I don't remember anything yet. Say \u{201c}remember that \u{2026}\u{201d}."
                .into();
        }
        let mut parts: Vec<String> = Vec::new();
        for (nick, bundle) in &self.nicknames {
            parts.push(format!("\u{201c}{nick}\u{201d} means {}", name_of(bundle)));
        }
        for (cat, bundle) in &self.defaults {
            parts.push(format!("your {cat} app is {}", name_of(bundle)));
        }
        for n in &self.notes {
            parts.push(format!("\u{201c}{n}\u{201d}"));
        }
        format!("I remember: {}.", parts.join("; "))
    }

    /// The free-text preferences as one block for the planner's custom
    /// instructions; empty when there are none.
    pub fn planner_text(&self) -> String {
        if self.notes.is_empty() {
            return String::new();
        }
        let mut t = String::from("Preferences the user stated:");
        for n in &self.notes {
            t.push_str("\n- ");
            t.push_str(n);
        }
        t
    }

    /// Adds a nickname. False when the store is full.
    pub fn set_nickname(&mut self, nickname: &str, bundle: &str) -> bool {
        let key = words(nickname).join(" ");
        if key.is_empty()
            || (!self.nicknames.contains_key(&key) && self.nicknames.len() >= MAX_NICKNAMES)
        {
            return false;
        }
        self.nicknames.insert(key, bundle.to_owned());
        true
    }

    /// Sets a category's app.
    pub fn set_default(&mut self, category: Category, bundle: &str) {
        self.defaults
            .insert(category.key().to_owned(), bundle.to_owned());
    }

    /// Adds a free-text preference, cut to [`MAX_NOTE_BYTES`]. False when
    /// [`MAX_NOTES`] are kept already; true (nothing added) when the same
    /// is kept.
    pub fn add_note(&mut self, note: &str) -> bool {
        let mut n = note.trim().replace(['\n', '\r'], " ");
        if n.len() > MAX_NOTE_BYTES {
            let mut end = MAX_NOTE_BYTES;
            while !n.is_char_boundary(end) {
                end -= 1;
            }
            n.truncate(end);
        }
        let key = words(&n);
        if self.notes.iter().any(|x| words(x) == key) {
            return true;
        }
        if self.notes.len() >= MAX_NOTES {
            return false;
        }
        self.notes.push(n);
        true
    }

    /// Forgets what `statement` says, with its app looked up by `bundle_of`
    /// when it names one. True when something was forgotten.
    pub fn forget(&mut self, said: &str, bundle_of: &dyn Fn(&str) -> Option<String>) -> bool {
        match statement(said) {
            Statement::Nickname { nickname, .. } => {
                self.nicknames.remove(&words(&nickname).join(" ")).is_some()
            }
            Statement::Default { category, app } => {
                let kept = self.defaults.get(category.key()).cloned();
                match (kept, bundle_of(&app)) {
                    (Some(k), Some(b)) if !k.eq_ignore_ascii_case(&b) => false,
                    (Some(_), _) => {
                        self.defaults.remove(category.key());
                        true
                    }
                    (None, _) => false,
                }
            }
            Statement::Note(n) => {
                let key = words(&n);
                let before = self.notes.len();
                self.notes.retain(|x| words(x) != key);
                // "forget that cal" names a nickname alone.
                let nick = self.nicknames.remove(&key.join(" ")).is_some();
                let cat = Category::of(&key.join(" "))
                    .and_then(|c| self.defaults.remove(c.key()))
                    .is_some();
                self.notes.len() != before || nick || cat
            }
        }
    }

    /// Drops entries whose key is not usable (a hand-edited file).
    fn cleaned(mut self) -> Self {
        self.defaults.retain(|k, _| Category::from_key(k).is_some());
        self.nicknames
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
        self.notes.retain(|n| !n.trim().is_empty());
        self.notes.truncate(MAX_NOTES);
        self
    }

    /// Reads the file; a missing file is no preferences.
    pub fn load(path: &Path) -> Result<Preferences, String> {
        match std::fs::read_to_string(path) {
            Ok(t) if t.trim().is_empty() => Ok(Preferences::default()),
            Ok(t) => serde_yaml_ng::from_str::<Preferences>(&t)
                .map(Preferences::cleaned)
                .map_err(|e| format!("{}: {e}", PREFERENCES_FILE)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
            Err(e) => Err(format!("{}: {e}", PREFERENCES_FILE)),
        }
    }

    /// Writes the file whole: a temporary file beside it, mode 0600, then
    /// renamed over it.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let text = format!(
            "# What you asked Reflex to remember (\"remember that ...\").\n\
             # \"forget that ...\" removes one; this file may be edited.\n{}",
            serde_yaml_ng::to_string(self).map_err(|e| e.to_string())?
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("yaml.tmp");
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }
}

/// Where the session keeps the preferences.
#[derive(Debug, Clone, Default)]
pub struct PreferenceParts {
    /// The file (`preferences.yaml` in the support folder). `None`: kept in
    /// memory only (tests, the fixture target).
    pub path: Option<PathBuf>,
    /// What was read at start.
    pub loaded: Preferences,
}

impl PreferenceParts {
    /// The parts for the support folder `dir`, read now. An unreadable file
    /// is none, with its error, and is never written over: what is
    /// remembered then is kept in memory only.
    pub fn in_dir(dir: &Path) -> (PreferenceParts, Option<String>) {
        let path = dir.join(PREFERENCES_FILE);
        match Preferences::load(&path) {
            Ok(loaded) => (
                PreferenceParts {
                    path: Some(path),
                    loaded,
                },
                None,
            ),
            Err(e) => (PreferenceParts::default(), Some(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_read_with_no_model() {
        assert_eq!(
            command("Remember that always open links in Safari."),
            Some(Command::Remember("always open links in Safari".into()))
        );
        assert_eq!(
            command("please forget that cal means Calendar"),
            Some(Command::Forget("cal means Calendar".into()))
        );
        assert_eq!(command("What do you remember?"), Some(Command::List));
        assert_eq!(
            command("forget everything you remember"),
            Some(Command::ForgetAll)
        );
        assert_eq!(command("remember"), None);
        assert_eq!(command("open notes"), None);
        assert_eq!(command("remember the milk in notes"), None);
    }

    #[test]
    fn statements_say_a_nickname_a_default_or_a_note() {
        use Statement::*;
        let nick = |n: &str, a: &str| Nickname {
            nickname: n.into(),
            app: a.into(),
        };
        let def = |c: Category, a: &str| Default {
            category: c,
            app: a.into(),
        };
        for (said, want) in [
            ("call Calendar 'cal'", nick("cal", "calendar")),
            ("call Calendar cal", nick("cal", "calendar")),
            (
                "call System Settings \"prefs\"",
                nick("prefs", "system settings"),
            ),
            ("when I say cal I mean Calendar", nick("cal", "calendar")),
            ("cal means Calendar", nick("cal", "calendar")),
            (
                "when I say music I mean Spotify",
                def(Category::Music, "spotify"),
            ),
            (
                "always open links in Safari",
                def(Category::Browser, "safari"),
            ),
            ("use Spotify for music", def(Category::Music, "spotify")),
            ("use Safari as my browser", def(Category::Browser, "safari")),
            ("my email app is Mail", def(Category::Mail, "mail")),
            ("my notes app is Obsidian", def(Category::Notes, "obsidian")),
            (
                "I like short answers and keyboard shortcuts",
                Note("I like short answers and keyboard shortcuts".into()),
            ),
        ] {
            assert_eq!(statement(said), want, "{said}");
        }
    }

    fn prefs() -> Preferences {
        let mut p = Preferences::default();
        p.set_nickname("cal", "com.apple.iCal");
        p.set_default(Category::Music, "com.spotify.client");
        p.set_default(Category::Browser, "com.apple.Safari");
        p
    }

    fn name_of(b: &str) -> Option<String> {
        Some(
            match b {
                "com.apple.iCal" => "Calendar",
                "com.spotify.client" => "Spotify",
                "com.apple.Safari" => "Safari",
                _ => return None,
            }
            .into(),
        )
    }

    #[test]
    fn a_nickname_or_a_category_stands_for_its_app_only_where_an_app_is_named() {
        let p = prefs();
        let r = |t: &str| p.rewrite(t, &name_of);
        assert_eq!(r("open cal"), Some("open Calendar".into()));
        assert_eq!(r("switch to cal."), Some("switch to Calendar.".into()));
        assert_eq!(r("open music"), Some("open Spotify".into()));
        assert_eq!(r("open my browser"), Some("open Safari".into()));
        assert_eq!(
            r("show the week view in cal"),
            Some("show the week view in Calendar".into())
        );
        // Not after a word that takes an app: the words of a message.
        assert_eq!(r("message maria I love music"), None);
        // A web search stays one.
        assert_eq!(r("search for cats on the web"), None);
        assert_eq!(r("cal"), None);
        // An app that is not installed any more: left as said.
        let mut gone = Preferences::default();
        gone.set_nickname("old", "com.example.gone");
        assert_eq!(gone.rewrite("open old", &name_of), None);
    }

    #[test]
    fn forgetting_removes_exactly_what_is_named() {
        let mut p = prefs();
        p.add_note("prefer keyboard shortcuts");
        let bundle = |a: &str| match a {
            "spotify" => Some("com.spotify.client".to_owned()),
            "music" => Some("com.apple.Music".to_owned()),
            _ => None,
        };
        assert!(
            !p.forget("when I say music I mean Music", &bundle),
            "another app"
        );
        assert!(p.forget("when I say music I mean Spotify", &bundle));
        assert!(p.forget("cal", &bundle));
        assert!(p.forget("prefer keyboard shortcuts", &bundle));
        assert!(!p.forget("prefer keyboard shortcuts", &bundle));
        assert_eq!(p.nicknames.len(), 0);
        assert_eq!(p.defaults.len(), 1);
        assert!(p.notes.is_empty());
    }

    #[test]
    fn the_file_is_written_whole_and_read_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (parts, err) = PreferenceParts::in_dir(dir.path());
        assert!(err.is_none() && parts.loaded.is_empty());
        let mut p = prefs();
        p.add_note("prefer keyboard shortcuts");
        let path = parts.path.unwrap();
        p.save(&path).unwrap();
        assert_eq!(Preferences::load(&path).unwrap(), p);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!path.with_extension("yaml.tmp").exists());
        // A hand-edited unknown category is dropped.
        std::fs::write(&path, "defaults: { games: com.example.x }\n").unwrap();
        assert!(Preferences::load(&path).unwrap().defaults.is_empty());
        std::fs::write(&path, "nonsense: 1\n").unwrap();
        assert!(Preferences::load(&path).is_err());
        // Never written over: kept in memory only.
        let (parts, err) = PreferenceParts::in_dir(dir.path());
        assert!(err.is_some() && parts.path.is_none());
    }

    #[test]
    fn notes_are_capped_and_kept_once() {
        let mut p = Preferences::default();
        assert!(p.add_note("A"));
        assert!(p.add_note("a."));
        assert_eq!(p.notes.len(), 1);
        for i in 0..MAX_NOTES {
            p.add_note(&format!("note {i}"));
        }
        assert_eq!(p.notes.len(), MAX_NOTES);
        assert!(!p.add_note("one more"));
        assert!(p.add_note(&"x".repeat(500)) || p.notes.len() == MAX_NOTES);
        assert!(p
            .planner_text()
            .starts_with("Preferences the user stated:\n- A"));
    }
}
