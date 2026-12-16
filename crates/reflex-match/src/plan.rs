//! Resolving a whole request into intents before any route is chosen:
//! clause splitting, redundant steps, and the intended-outcome sentence.

use crate::frames::Frames;
use reflex_types::{render, Route, Routine, SlotValue, SlotValues, StepAction};
use std::collections::HashMap;

/// Words that join two clauses. `and then` and `after that` are handled as
/// one joint.
const JOINTS: &[&[&str]] = &[
    &["and", "then"],
    &["after", "that"],
    &["and", "also"],
    &["and"],
    &["then"],
    &["also"],
];

/// Every way of cutting the words at clause joints, from most clauses to
/// two: first at every joint, then at each joint alone. Each cut has at
/// least two non-empty clauses. Empty when the words have no joint.
pub fn cuts(words: &[String]) -> Vec<Vec<Vec<String>>> {
    // Joints as (start, length), left to right, not overlapping.
    let mut joints = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let hit = JOINTS.iter().find(|j| {
            words.len() >= i + j.len()
                && words[i..i + j.len()]
                    .iter()
                    .zip(j.iter())
                    .all(|(w, p)| w == p)
        });
        match hit {
            Some(j) => {
                joints.push((i, j.len()));
                i += j.len();
            }
            None => i += 1,
        }
    }
    let cut_at = |chosen: &[(usize, usize)]| -> Option<Vec<Vec<String>>> {
        let mut out = Vec::new();
        let mut from = 0;
        for &(at, len) in chosen {
            out.push(words[from..at].to_vec());
            from = at + len;
        }
        out.push(words[from..].to_vec());
        out.iter().all(|c| !c.is_empty()).then_some(out)
    };
    let mut all = Vec::new();
    if joints.len() > 1 {
        all.extend(cut_at(&joints));
    }
    for j in &joints {
        all.extend(cut_at(std::slice::from_ref(j)));
    }
    all
}

/// True when the routine's first route, in time-to-done order, opens its
/// app by itself: a deep link, or a first step that launches an app.
pub fn route_opens_app(routine: &Routine) -> bool {
    let Some(&first) = routine.routes_by_time_to_done().first() else {
        return false;
    };
    match &routine.routes[first] {
        Route::Link { .. } => true,
        Route::Ui { steps } => steps
            .first()
            .is_some_and(|s| matches!(s.action, StepAction::Launch(_) | StepAction::Open(_))),
        Route::Api { .. } => false,
    }
}

/// True when the routine only opens or brings forward its app: its frame
/// is `open`, `show` or `switch to` and it takes no slot.
pub fn only_opens_app(routine: &Routine, frames: &Frames) -> bool {
    routine.valid_for.is_some()
        && routine.slots.is_empty()
        && frames
            .of_routine(routine)
            .is_some_and(|f| matches!(f.verb.as_str(), "open" | "show" | "switch to"))
}

/// Display names of apps, for sentences shown to the user.
///
/// Keyed by every way a routine may name an app: its bundle identifier,
/// the app map's short name, and each display name, all in lower case.
#[derive(Debug, Clone, Default)]
pub struct AppNames {
    display: HashMap<String, usize>,
    apps: Vec<(String, Vec<String>)>,
}

impl AppNames {
    /// An empty table: every app falls back to [`AppNames::fallback`].
    pub fn new() -> Self {
        AppNames::default()
    }

    /// Records an app: `display` is how it is shown, `keys` every id or
    /// name it goes by (bundle identifier, short name, other names). The
    /// first display name recorded for a key wins.
    pub fn add(&mut self, display: &str, keys: &[&str]) {
        let display = display.trim();
        if display.is_empty() {
            return;
        }
        let known = std::iter::once(display)
            .chain(keys.iter().copied())
            .find_map(|k| self.display.get(&k.trim().to_lowercase()).copied());
        let i = known.unwrap_or_else(|| {
            self.apps.push((display.to_owned(), Vec::new()));
            self.apps.len() - 1
        });
        for k in std::iter::once(display).chain(keys.iter().copied()) {
            let k = k.trim().to_lowercase();
            if k.is_empty() {
                continue;
            }
            self.display.entry(k.clone()).or_insert(i);
            if !self.apps[i].1.contains(&k) {
                self.apps[i].1.push(k);
            }
        }
    }

    /// A readable name for an app id with no display name: the last
    /// component of a bundle identifier (`md.obsidian` is `Obsidian`), or
    /// the id itself, capitalized.
    pub fn fallback(app: &str) -> String {
        let last = if app.contains('.') && !app.contains(char::is_whitespace) {
            app.rsplit('.').next().unwrap_or(app)
        } else {
            app
        };
        capitalize(last)
    }

    /// Records an app like [`AppNames::add`], but `display` replaces the
    /// display name already recorded for any of its keys: for a caller
    /// that knows the app's real name (an app found on demand after the
    /// matcher was built).
    pub fn set(&mut self, display: &str, keys: &[&str]) {
        let display = display.trim();
        if display.is_empty() {
            return;
        }
        if let Some(i) = std::iter::once(display)
            .chain(keys.iter().copied())
            .find_map(|k| self.display.get(&k.trim().to_lowercase()).copied())
        {
            self.apps[i].0 = display.to_owned();
        }
        self.add(display, keys);
    }

    /// True when `app` (a bundle identifier or any name) has a recorded
    /// display name.
    pub fn knows(&self, app: &str) -> bool {
        self.display.contains_key(&app.trim().to_lowercase())
    }

    /// Records the app of a generated "open <app>" routine
    /// ([`reflex_types::Source::AppMap`], verb `open`, no slot) whose app
    /// has no display name yet: the name its first trigger says after the
    /// verb, each word capitalized (`open zorblax beta` gives
    /// `Zorblax Beta`). The store wrote that name from the app's display
    /// name, lower-cased; this is the closest readable form when nothing
    /// else knows the app. Returns true when it recorded one.
    pub fn add_from_open_routine(&mut self, routine: &Routine) -> bool {
        let Some(v) = &routine.valid_for else {
            return false;
        };
        let app = v.app.as_str();
        if routine.source != reflex_types::Source::AppMap
            || routine.verb.as_deref() != Some("open")
            || !routine.slots.is_empty()
            || self.knows(app)
        {
            return false;
        }
        let Some(name) = routine.triggers.iter().find_map(|t| {
            let t = t.trim();
            ["open ", "launch ", "start ", "switch to ", "go to "]
                .iter()
                .find_map(|verb| t.strip_prefix(verb))
                .map(str::trim)
                .filter(|n| !n.is_empty() && !n.contains(['{', '}']))
        }) else {
            return false;
        };
        let display = name
            .split_whitespace()
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(" ");
        self.add(&display, &[app, name]);
        true
    }

    /// How `app` is shown.
    pub fn display(&self, app: &str) -> String {
        match self.display.get(&app.to_lowercase()) {
            Some(&i) => self.apps[i].0.clone(),
            None => Self::fallback(app),
        }
    }

    /// Every lower-case name `app` goes by, display name first, the
    /// fallback included.
    pub fn names(&self, app: &str) -> Vec<String> {
        let mut out = match self.display.get(&app.to_lowercase()) {
            Some(&i) => {
                let mut v = vec![self.apps[i].0.to_lowercase()];
                v.extend(self.apps[i].1.iter().cloned());
                v
            }
            None => Vec::new(),
        };
        out.push(Self::fallback(app).to_lowercase());
        out.push(app.to_lowercase());
        out.dedup();
        out
    }
}

/// Replaces whole-word occurrences of any of `names` (lower case) in `s`
/// with `display`, ignoring case. True when one was found.
fn show_app_name(s: &mut String, names: &[String], display: &str) -> bool {
    let key = |w: &str| -> String {
        w.chars()
            .filter(|c| c.is_alphanumeric() || *c == '.')
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .trim_matches('.')
            .to_owned()
    };
    let mut words: Vec<String> = s.split_whitespace().map(str::to_owned).collect();
    let mut found = false;
    // Longest names first, so `davinci resolve` beats `resolve`.
    let mut names: Vec<Vec<String>> = names
        .iter()
        .map(|n| n.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .filter(|n: &Vec<String>| !n.is_empty())
        .collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for name in &names {
        let mut i = 0;
        while i + name.len() <= words.len() {
            let hit = words[i..i + name.len()]
                .iter()
                .zip(name)
                .all(|(w, n)| key(w) == key(n));
            if hit {
                // Keep punctuation that ended the last word.
                let tail: String = words[i + name.len() - 1]
                    .chars()
                    .rev()
                    .take_while(|c| !c.is_alphanumeric())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                words.splice(i..i + name.len(), [format!("{display}{tail}")]);
                found = true;
                i += 1;
            } else {
                i += 1;
            }
        }
        if found {
            break;
        }
    }
    if found {
        *s = words.join(" ");
    }
    found
}

/// The intended outcome in a short sentence: the routine's first trigger
/// with its slot values as heard, first letter capitalized.
///
/// The app is shown by its display name ([`AppNames`]), never by a bundle
/// identifier: a name of the app already in the trigger is rewritten to the
/// display name (`open obsidian` is `Open Obsidian`). ` in <App>` is
/// appended only when the trigger does not name the app and the app is not
/// `system`; an "open <app>" routine, generated or written by hand, names
/// its app in its trigger, so it gets no suffix. A secure slot
/// ([`reflex_types::SlotSpec::secure`]) shows as `…`.
pub fn sentence(routine: &Routine, slots: &SlotValues, apps: &AppNames) -> String {
    let mut shown = SlotValues::new();
    for (name, spec) in &routine.slots {
        let v = match slots.get(name) {
            Some(v) if !spec.secure => v.clone(),
            _ => SlotValue::Text("…".into()),
        };
        shown.insert(name.clone(), v);
    }
    // An "open <app>" routine reads "Open <App>" whichever phrasing its
    // first trigger has (a generated one may start with "launch" when the
    // hand-written routine took "open calendar").
    if just_opens(routine) {
        if let Some(v) = routine
            .valid_for
            .as_ref()
            .filter(|v| v.app.as_str() != "system")
        {
            return format!("Open {}", apps.display(v.app.as_str()));
        }
    }
    let base = routine.triggers.first().cloned().unwrap_or_default();
    // Field placeholders such as `{person.name}` render the display value.
    let base = base.replace(".name}", "}");
    let mut s = render(&base, &shown).unwrap_or(base);
    if let Some(v) = &routine.valid_for {
        let app = v.app.as_str();
        if app != "system" {
            let display = apps.display(app);
            let named = show_app_name(&mut s, &apps.names(app), &display);
            if !named && !just_opens(routine) {
                s.push_str(&format!(" in {display}"));
            }
        }
    }
    capitalize(&s)
}

/// An "open <app>" routine: verb `open`, `launch` or `switch to`, no
/// slot, and a first route that opens the app. Its sentence never gets
/// ` in <App>`, even when its trigger uses a name the table does not know.
///
/// A menu routine is never one: it brings its app forward first, but its
/// sentence is its own command (`Export as PDF in Preview`), whatever verb
/// its title gave it.
fn just_opens(routine: &Routine) -> bool {
    !crate::tier1::is_menu_routine(routine)
        && routine.slots.is_empty()
        && routine
            .verb
            .as_deref()
            .is_some_and(|v| matches!(v.trim(), "open" | "launch" | "switch to"))
        && route_opens_app(routine)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::normalize;
    use reflex_types::Entity;

    fn r(json: &str) -> Routine {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn cuts_at_joints() {
        let c = cuts(&normalize("open slack and message jack"));
        assert_eq!(c.len(), 1);
        assert_eq!(
            c[0],
            vec![normalize("open slack"), normalize("message jack")]
        );
        let c = cuts(&normalize("open safari and then search for flights"));
        assert_eq!(c[0][1], normalize("search for flights"));
        let c = cuts(&normalize("mute and pause the music then lock the screen"));
        assert_eq!(c[0].len(), 3);
        assert_eq!(c.len(), 3);
        assert!(cuts(&normalize("open slack")).is_empty());
        assert!(cuts(&normalize("and")).is_empty());
    }

    #[test]
    fn routes_that_open_their_app() {
        let dm = r(
            r#"{"id":"slack.dm","triggers":["dm {person}"],"reversible":false,
            "slots":{"person":{"type":"Contact"}},
            "routes":[{"via":"link","open":"slack://user?id={person.user_id}"}]}"#,
        );
        assert!(route_opens_app(&dm));
        let mute = r(r#"{"id":"m","triggers":["mute"],"reversible":true,
            "routes":[{"via":"api","call":"system.mute"}]}"#);
        assert!(!route_opens_app(&mute));
        let ui = r(
            r#"{"id":"d","triggers":["open downloads"],"reversible":true,
            "routes":[{"via":"ui","steps":[{"launch":"finder"},{"press":"cmd+alt+l"}]}]}"#,
        );
        assert!(route_opens_app(&ui));
    }

    fn app_names() -> AppNames {
        let mut a = AppNames::new();
        a.add("Obsidian", &["md.obsidian"]);
        a.add("Calendar", &["com.apple.iCal", "calendar"]);
        a
    }

    #[test]
    fn sentences_show_display_names_never_bundle_ids() {
        let open = r(
            r#"{"id":"open.md.obsidian","triggers":["open obsidian","launch obsidian"],
            "reversible":true,"verb":"open","valid_for":{"app":"md.obsidian"},
            "routes":[{"via":"ui","steps":[{"launch":"md.obsidian"}]}]}"#,
        );
        assert_eq!(
            sentence(&open, &SlotValues::new(), &app_names()),
            "Open Obsidian"
        );

        let note = r(
            r#"{"id":"obsidian.note","triggers":["new note in obsidian saying {text}"],
            "reversible":true,"valid_for":{"app":"md.obsidian"},
            "slots":{"text":{"type":"String"}},
            "routes":[{"via":"ui","steps":[{"type":"{text}"}]}]}"#,
        );
        let mut slots = SlotValues::new();
        slots.insert("text".into(), SlotValue::Text("hello".into()));
        assert_eq!(
            sentence(&note, &slots, &app_names()),
            "New note in Obsidian saying hello"
        );

        let week = r(r#"{"id":"calendar.week","triggers":["show the week view"],
            "reversible":true,"verb":"show","valid_for":{"app":"com.apple.iCal"},
            "routes":[{"via":"ui","steps":[{"press":"cmd+2"}]}]}"#);
        assert_eq!(
            sentence(&week, &SlotValues::new(), &app_names()),
            "Show the week view in Calendar"
        );

        // A bundle id with no display name: its last component, readable.
        let bare = r(r#"{"id":"open.md.obsidian","triggers":["show the vault"],
            "reversible":true,"valid_for":{"app":"md.obsidian"},
            "routes":[{"via":"ui","steps":[{"launch":"md.obsidian"}]}]}"#);
        let s = sentence(&bare, &SlotValues::new(), &AppNames::new());
        assert_eq!(s, "Show the vault in Obsidian");
        assert!(!s.contains("Md.") && !s.contains("md."));
        let gen = r(r#"{"id":"open.md.obsidian","triggers":["open obsidian"],
            "reversible":true,"verb":"open","valid_for":{"app":"md.obsidian"},
            "routes":[{"via":"ui","steps":[{"launch":"md.obsidian"}]}]}"#);
        assert_eq!(
            sentence(&gen, &SlotValues::new(), &AppNames::new()),
            "Open Obsidian"
        );
        // A hand-written open routine whose trigger uses a name the table
        // does not know reads as what it runs, with no suffix.
        let mine = r(r#"{"id":"open.editor","triggers":["open my editor"],
            "reversible":true,"verb":"open","valid_for":{"app":"md.obsidian"},
            "routes":[{"via":"ui","steps":[{"launch":"md.obsidian"}]}]}"#);
        assert_eq!(
            sentence(&mine, &SlotValues::new(), &app_names()),
            "Open Obsidian"
        );
    }

    #[test]
    fn open_routines_read_open_and_a_name_for_unknown_apps() {
        // The hand-written routine took "open calendar": the generated one's
        // first trigger is "launch calendar", its sentence still "Open".
        let gen = r(
            r#"{"id":"open.com.apple.ical","triggers":["launch calendar","go to calendar"],
            "reversible":true,"verb":"open","valid_for":{"app":"com.apple.iCal"},"source":"app_map",
            "routes":[{"via":"ui","steps":[{"launch":"com.apple.iCal"}]}]}"#,
        );
        assert_eq!(
            sentence(&gen, &SlotValues::new(), &app_names()),
            "Open Calendar"
        );
        // An app found after the build: named from its generated routine.
        let found = r(
            r#"{"id":"open.com.zorblax.beta","triggers":["open zorblax beta"],
            "reversible":true,"verb":"open","valid_for":{"app":"com.zorblax.beta"},"source":"app_map",
            "routes":[{"via":"ui","steps":[{"launch":"com.zorblax.beta"}]}]}"#,
        );
        let mut apps = app_names();
        assert!(apps.add_from_open_routine(&found));
        assert_eq!(
            sentence(&found, &SlotValues::new(), &apps),
            "Open Zorblax Beta"
        );
        // A known display name is never replaced by it.
        assert!(!apps.add_from_open_routine(&gen));
        apps.add("Zorblax (Beta)", &["com.zorblax.beta"]);
        assert_eq!(apps.display("com.zorblax.beta"), "Zorblax Beta");
        // The real name, given later, replaces it.
        apps.set("Zorblax (Beta)", &["com.zorblax.beta"]);
        assert_eq!(
            sentence(&found, &SlotValues::new(), &apps),
            "Open Zorblax (Beta)"
        );
        let mut exact = AppNames::new();
        exact.add("Zorblax (Beta)", &["com.zorblax.beta"]);
        assert!(!exact.add_from_open_routine(&found));
        assert_eq!(
            sentence(&found, &SlotValues::new(), &exact),
            "Open Zorblax (Beta)"
        );
    }

    #[test]
    fn sentences_hide_secure_slots_only() {
        let login = r(
            r#"{"id":"vpn.login","triggers":["log in to the vpn as {user} with {code}"],"reversible":true,
            "valid_for":{"app":"vpn"},
            "slots":{"user":{"type":"String"},"code":{"type":"String","secure":true}},
            "routes":[{"via":"ui","steps":[{"type":"{user}"},{"type":"{code}"}]}]}"#,
        );
        let mut slots = SlotValues::new();
        slots.insert("user".into(), SlotValue::Text("tom".into()));
        slots.insert("code".into(), SlotValue::Text("hunter2".into()));
        let s = sentence(&login, &slots, &AppNames::new());
        assert_eq!(s, "Log in to the Vpn as tom with …");
        assert!(!s.contains("hunter2"));
        let dm = r(
            r#"{"id":"slack.dm","triggers":["message {person} on slack"],"reversible":false,
            "valid_for":{"app":"slack"},
            "slots":{"person":{"type":"Contact"}},
            "routes":[{"via":"link","open":"slack://user?id={person.user_id}"}]}"#,
        );
        let mut slots = SlotValues::new();
        slots.insert(
            "person".into(),
            SlotValue::Entity(Entity {
                name: "Jack Smith".into(),
                app: "slack".into(),
                kind: reflex_types::SlotType::Contact,
                ids: Default::default(),
                resolved_by: reflex_types::ResolvedBy::User,
                last_used: None,
            }),
        );
        assert_eq!(
            sentence(&dm, &slots, &AppNames::new()),
            "Message Jack Smith on Slack"
        );
        let open = r(
            r#"{"id":"o","triggers":["open downloads"],"reversible":true,
            "valid_for":{"app":"finder"},"routes":[{"via":"ui","steps":[]}]}"#,
        );
        assert_eq!(
            sentence(&open, &SlotValues::new(), &AppNames::new()),
            "Open downloads in Finder"
        );
    }
}
