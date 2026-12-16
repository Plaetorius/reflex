//! Routines generated from an app's menu bar.
//!
//! One routine per usable menu item, made by [`menu_routines`] from what the
//! accessibility reader saw: the item's title is its trigger, its keyboard
//! shortcut its fastest route, pressing the menu item by title its other
//! route. A deterministic word filter leaves out every item that destroys,
//! sends, pays, signs out or leaves the machine; those are not generated at
//! all.
//!
//! The goal is only `frontmost("<bundle id>")`: weak but honest, the store
//! cannot know what a menu command does. Every command step is `always`, so
//! the run never skips it as already done. A hand-written routine, and a
//! generated open or quit routine, always keeps a trigger a menu routine
//! also has.

use crate::sqlite::{engine, SqliteStore};
use crate::startup::{fold_name, norm, InstalledApp};
use reflex_types::{
    AppId, KeyChord, MenuItem, Route, Routine, RoutineId, Selector, Source, Status, Step,
    StepAction, StoreError, Thresholds, ValidFor,
};
use rusqlite::{params, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Words and phrases (whole words, case ignored) whose items are never
/// generated, by category: in any element of the item's path, except the
/// [`MENU_TITLE_ONLY_WORDS`], which block only the item's own title.
pub const MENU_UNSAFE_WORDS: &[(&str, &[&str])] = &[
    (
        "destroy",
        &[
            "delete",
            "remove",
            "erase",
            "empty",
            "trash",
            "discard",
            "revert",
            "reset",
            "clear",
            "overwrite",
            "replace all",
            "format",
            "merge",
            "archive",
        ],
    ),
    (
        "send",
        &[
            "send",
            "reply",
            "forward",
            "share",
            "post",
            "publish",
            "call",
            "facetime",
            "accept",
            "decline",
            "report",
            "block",
            "unsubscribe",
            "push",
            "submit",
            "commit",
            "deploy",
            "invite",
            "stop sharing",
        ],
    ),
    (
        "leave_machine",
        &["print", "export", "upload", "sync", "pull"],
    ),
    ("money", &["pay", "buy", "purchase", "order", "transfer"]),
    ("decide", &["approve", "confirm", "allow", "deny"]),
    ("run", &["run", "execute"]),
    ("settings", &["disable", "enable", "turn off"]),
    ("write", &["save as"]),
    (
        "session",
        &[
            "sign out",
            "log out",
            "quit",
            "force",
            "restart",
            "shut down",
            "close all",
            "log off",
            "lock",
            "sleep",
            "sign",
            "join",
            "leave",
            "end",
        ],
    ),
    ("software", &["uninstall", "install", "update", "eject"]),
    ("move", &["move to"]),
    ("record", &["record"]),
];

/// The risk label of every menu command step: the app asks before the
/// first use of a menu routine.
pub const MENU_RISK: &str = "menu";

/// Top-level menus never generated: the Apple menu acts on the whole
/// system (sleep, lock, restart).
const SYSTEM_MENUS: &[&str] = &["apple"];

/// Submenus never generated: Services runs other apps' commands on the
/// selection; recent-item lists hold file and document names.
const PRIVATE_SUBMENUS: &[&str] = &["services", "open recent", "recent items", "recent"];

/// Why a menu item got no routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuSkip {
    /// A word of [`MENU_UNSAFE_WORDS`]: its category and the word.
    Unsafe {
        /// The category, for example `destroy`.
        category: &'static str,
        /// The word or phrase found.
        word: &'static str,
    },
    /// Its shortcut is reserved or destructive (`cmd+q`, `cmd+w` with
    /// shift or option, `cmd+delete`, `cmd+backspace`).
    ReservedShortcut,
    /// In the Apple menu.
    SystemMenu,
    /// In Services or a recent-items list.
    PrivateSubmenu,
    /// A top-level menu, or a title with nothing to say.
    NoTitle,
    /// No shortcut, and another item has the same title, so pressing it by
    /// title could press the other one.
    AmbiguousTitle,
    /// Another item already gave the same id or trigger.
    Duplicate,
}

/// What [`menu_routines_with_skipped`] made.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuRoutines {
    /// One routine per usable item, in menu order.
    pub routines: Vec<Routine>,
    /// Every item left out, with its path and why.
    pub skipped: Vec<(Vec<String>, MenuSkip)>,
}

/// The first words of a title that name a reversible verb frame, and the
/// frame (the verbs of `reflex-match`'s frames). Anything else gets
/// `open`, the frame of the generated open routines.
const VERB_FRAMES: &[(&str, &str)] = &[
    ("switch to", "switch to"),
    ("go to", "switch to"),
    ("change to", "switch to"),
    ("jump to", "switch to"),
    ("bring up", "open"),
    ("look up", "search"),
    ("search for", "search"),
    ("put on", "play"),
    ("open", "open"),
    ("launch", "open"),
    ("start", "open"),
    ("show", "show"),
    ("display", "show"),
    ("check", "show"),
    ("close", "close"),
    ("shut", "close"),
    ("dismiss", "close"),
    ("search", "search"),
    ("find", "find"),
    ("locate", "find"),
    ("play", "play"),
    ("resume", "play"),
    ("pause", "pause"),
    ("hold", "pause"),
    ("type", "type"),
    ("write", "type"),
    ("enter", "type"),
    ("new", "new"),
    ("create", "new"),
];

/// The step timeout of the step that brings the app forward first.
const FRONT_TIMEOUT_MS: u64 = 15_000;

fn words(s: &str) -> Vec<String> {
    let f = fold_name(s);
    if f.is_empty() {
        Vec::new()
    } else {
        f.split(' ').map(str::to_owned).collect()
    }
}

fn has_run(hay: &[String], needle: &str) -> bool {
    let n: Vec<&str> = needle.split(' ').collect();
    hay.windows(n.len())
        .any(|w| w.iter().zip(&n).all(|(a, b)| a == b))
}

/// Unsafe words that block only the item's own title: they are common
/// names of menus and submenus whose children are harmless (Format > Bold).
pub const MENU_TITLE_ONLY_WORDS: &[&str] = &["format"];

/// The unsafe word in `path`, if any: in the item's own title (the last
/// element), any word of [`MENU_UNSAFE_WORDS`]; in a parent menu, any but
/// the [`MENU_TITLE_ONLY_WORDS`].
pub(crate) fn unsafe_word(path: &[String]) -> Option<(&'static str, &'static str)> {
    let last = path.len().saturating_sub(1);
    for (i, element) in path.iter().enumerate() {
        let w = words(element);
        for (category, list) in MENU_UNSAFE_WORDS {
            if let Some(word) = list
                .iter()
                .filter(|word| i == last || !MENU_TITLE_ONLY_WORDS.contains(word))
                .find(|word| has_run(&w, word))
            {
                return Some((category, word));
            }
        }
    }
    None
}

/// True for a reserved or destructive chord.
fn reserved_chord(chord: &str) -> bool {
    let parts: Vec<String> = chord.split('+').map(|p| p.trim().to_lowercase()).collect();
    let Some((key, mods)) = parts.split_last() else {
        return false;
    };
    let has = |names: &[&str]| mods.iter().any(|m| names.contains(&m.as_str()));
    let cmd = has(&["cmd", "command"]);
    let shift_or_option = has(&["shift", "option", "opt", "alt"]);
    cmd && (key == "q"
        || (key == "w" && shift_or_option)
        || matches!(
            key.as_str(),
            "delete" | "backspace" | "forwarddelete" | "del"
        ))
}

/// The spoken trigger of a title: lower case, no ellipsis, no trailing
/// punctuation, no braces.
fn title_trigger(title: &str) -> String {
    let t = title.replace(['…', '{', '}'], " ").replace("...", " ");
    let t = norm(&t);
    norm(t.trim_end_matches(['.', ':', '!', '?', ';', ',']))
}

/// The id piece of a path: each element's words joined with `_`, elements
/// joined with `.`.
fn slug(path: &[String]) -> String {
    path.iter()
        .map(|e| words(e).join("_"))
        .collect::<Vec<_>>()
        .join(".")
}

fn verb_of(trigger: &str) -> &'static str {
    VERB_FRAMES
        .iter()
        .find(|(prefix, _)| trigger == *prefix || trigger.starts_with(&format!("{prefix} ")))
        .map_or("open", |(_, frame)| frame)
}

/// The routines of an app's menu items (see [`menu_routines_with_skipped`]).
pub fn menu_routines(app: &InstalledApp, items: &[MenuItem]) -> Vec<Routine> {
    menu_routines_with_skipped(app, items).routines
}

/// One routine per usable menu item of `app`, and every item left out with
/// why. Pure: reads nothing, stores nothing.
///
/// - id `menu.<bundle id, lowercased>.<path slug>` (`menu.com.apple.notes.view.show_sidebar`);
/// - trigger: the title lowered, without ellipsis or trailing punctuation
///   ("Show Sidebar…" is "show sidebar"); when two items share it, each
///   is "<parent menu> <title>" instead (then the whole path, then left
///   out);
/// - verb: the frame the title starts with (show, open, find, new, ...),
///   else `open`;
/// - route `ui#0` when the item has a shortcut: bring the app forward
///   (skipped when it is already in front), then press the chord; route
///   `ui#1`: the same, then press the menu item by role `MenuItem` and its
///   exact title (a selector cannot express the path), only when no other
///   item has that title. An item with neither is left out;
/// - goal and every check `frontmost("<bundle id>")`; the command steps
///   are `always`; reversible, active, source `app_map`, `valid_for` the
///   bundle id.
///
/// Left out: an item with a word of [`MENU_UNSAFE_WORDS`] in any element of
/// its path, a reserved shortcut, the Apple menu, Services and recent-item
/// lists, a top-level menu or an empty title. Disabled items are kept:
/// enabled is the state when read, not a property.
pub fn menu_routines_with_skipped(app: &InstalledApp, items: &[MenuItem]) -> MenuRoutines {
    let bundle = app.bundle_id.trim();
    let key = bundle.to_lowercase();
    let mut out = MenuRoutines::default();
    if key.is_empty() || key.contains(char::is_whitespace) || key.contains(['{', '}']) {
        out.skipped
            .extend(items.iter().map(|i| (i.path.clone(), MenuSkip::NoTitle)));
        return out;
    }
    // Titles across every item, for the press-by-title route.
    let mut title_count: HashMap<String, usize> = HashMap::new();
    for i in items {
        *title_count
            .entry(i.title().trim().to_lowercase())
            .or_default() += 1;
    }
    let mut usable: Vec<&MenuItem> = Vec::new();
    for item in items {
        let path = &item.path;
        let reason = if path.len() < 2 || title_trigger(item.title()).is_empty() {
            Some(MenuSkip::NoTitle)
        } else if SYSTEM_MENUS.contains(&fold_name(&path[0]).as_str()) {
            Some(MenuSkip::SystemMenu)
        } else if path[..path.len() - 1]
            .iter()
            .any(|e| PRIVATE_SUBMENUS.contains(&title_trigger(e).as_str()))
        {
            Some(MenuSkip::PrivateSubmenu)
        } else if let Some((category, word)) = unsafe_word(path) {
            Some(MenuSkip::Unsafe { category, word })
        } else if item.shortcut.as_deref().is_some_and(reserved_chord) {
            Some(MenuSkip::ReservedShortcut)
        } else {
            None
        };
        match reason {
            Some(r) => out.skipped.push((path.clone(), r)),
            None => usable.push(item),
        }
    }
    // Triggers: the bare title, or qualified when it collides.
    let bare: Vec<String> = usable.iter().map(|i| title_trigger(i.title())).collect();
    let mut bare_count: HashMap<&str, usize> = HashMap::new();
    for b in &bare {
        *bare_count.entry(b).or_default() += 1;
    }
    let qualified: Vec<String> = usable
        .iter()
        .zip(&bare)
        .map(|(i, b)| {
            if bare_count[b.as_str()] == 1 {
                b.clone()
            } else {
                norm(&format!("{} {b}", title_trigger(&i.path[i.path.len() - 2])))
            }
        })
        .collect();
    let mut q_count: HashMap<&str, usize> = HashMap::new();
    for q in &qualified {
        *q_count.entry(q).or_default() += 1;
    }
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_triggers: HashSet<String> = HashSet::new();
    let goal = format!("frontmost({bundle:?})");
    for (item, q) in usable.iter().zip(&qualified) {
        let trigger = if q_count[q.as_str()] == 1 {
            q.clone()
        } else {
            norm(
                &item
                    .path
                    .iter()
                    .map(|e| title_trigger(e))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        let id = format!("menu.{key}.{}", slug(&item.path));
        if !seen_ids.insert(id.clone()) || !seen_triggers.insert(trigger.clone()) {
            out.skipped.push((item.path.clone(), MenuSkip::Duplicate));
            continue;
        }
        let front = || {
            let mut s = Step::new(StepAction::Launch(bundle.to_owned()));
            s.expect = Some(goal.clone());
            s.timeout_ms = Some(FRONT_TIMEOUT_MS);
            s
        };
        let command = |action: StepAction| {
            let mut s = Step::new(action).always().with_risk(MENU_RISK);
            s.expect = Some(goal.clone());
            s
        };
        let mut routes = Vec::new();
        if let Some(chord) = item
            .shortcut
            .as_deref()
            .filter(|c| c.parse::<KeyChord>().is_ok())
        {
            routes.push(Route::Ui {
                steps: vec![front(), command(StepAction::Press(chord.to_owned()))],
            });
        }
        let title = item.title().trim();
        if title_count.get(&title.to_lowercase()).copied() == Some(1) {
            let selector = Selector {
                role: Some("MenuItem".to_owned()),
                title: Some(title.to_owned()),
                ..Selector::default()
            };
            routes.push(Route::Ui {
                steps: vec![front(), command(StepAction::AxPress(selector))],
            });
        }
        if routes.is_empty() {
            out.skipped
                .push((item.path.clone(), MenuSkip::AmbiguousTitle));
            continue;
        }
        out.routines.push(Routine {
            id: RoutineId::from(id),
            triggers: vec![trigger.clone()],
            negatives: Vec::new(),
            opposites: Vec::new(),
            slots: BTreeMap::new(),
            goal: Some(goal.clone()),
            verb: Some(verb_of(&trigger).to_owned()),
            // Validation refuses a reversible routine with a risky step.
            reversible: false,
            routes,
            stats: Default::default(),
            valid_for: Some(ValidFor {
                app: AppId::from(bundle.to_owned()),
                versions: None,
            }),
            source: Source::AppMap,
            status: Status::Active,
            thresholds: Thresholds::default(),
            promotion: Default::default(),
        });
    }
    out
}

/// True when `r` is a menu routine of `key` (a lowercased bundle id) as
/// [`menu_routines`] makes them: the id prefix, valid for the app,
/// reversible with no risk, nothing fatal, every step a launch of the app
/// or an `always` press of a chord or menu item.
fn well_formed(r: &Routine, key: &str) -> bool {
    r.id.as_str().starts_with(&format!("menu.{key}."))
        && r.slots.is_empty()
        && !r.reversible
        && r.status == Status::Active
        && r.valid_for
            .as_ref()
            .is_some_and(|v| v.app.as_str().eq_ignore_ascii_case(key))
        && !r.triggers.is_empty()
        && r.validate().iter().all(|i| !i.fatal)
        && r.routes.iter().all(|route| {
            matches!(route, Route::Ui { .. })
                && route.steps().iter().all(|s| match &s.action {
                    StepAction::Launch(b) => s.risk.is_none() && b.eq_ignore_ascii_case(key),
                    StepAction::Press(_) | StepAction::AxPress(_) => {
                        s.always && s.risk.as_deref() == Some(MENU_RISK)
                    }
                    _ => false,
                })
        })
        && r.triggers
            .iter()
            .all(|t| unsafe_word(std::slice::from_ref(t)).is_none())
}

/// The menu routines left after precedence: a trigger that `taken` holds
/// (hand-written, open and quit triggers) or that is a negative of `taken`
/// is dropped, and a routine left with none, or whose id is taken, is
/// left out.
pub(crate) fn admit_menu_routines(
    menus: Vec<Routine>,
    taken: &HashSet<String>,
    ids: &HashSet<RoutineId>,
) -> Vec<Routine> {
    menus
        .into_iter()
        .filter(|r| !ids.contains(&r.id))
        .filter_map(|mut r| {
            r.triggers.retain(|t| !taken.contains(&norm(t)));
            (!r.triggers.is_empty()).then_some(r)
        })
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl SqliteStore {
    /// Stores the menu routines of one app, replacing every earlier one of
    /// that bundle id, records `version` (the app's version or a hash of
    /// its item list) and the time as its scan state, and makes them
    /// generated routines at once (they also load at every start). A
    /// hand-written, open or quit routine keeps any trigger a menu routine
    /// also has. A routine that is not a well-formed menu routine of this
    /// bundle id (as [`menu_routines`] makes them) is not stored. Returns
    /// how many were stored.
    pub fn add_menu_routines(
        &self,
        bundle_id: &str,
        version: &str,
        routines: &[Routine],
    ) -> Result<usize, StoreError> {
        let key = bundle_id.trim().to_lowercase();
        if key.is_empty() {
            return Err(StoreError::Invalid("empty bundle id".into()));
        }
        let good: Vec<&Routine> = routines.iter().filter(|r| well_formed(r, &key)).collect();
        let n = good.len();
        self.write(|c| {
            c.execute("DELETE FROM menu_routines WHERE bundle_id = ?1", [&key])
                .map_err(engine)?;
            for r in &good {
                let body = serde_json::to_string(r).map_err(engine)?;
                c.execute(
                    "INSERT OR REPLACE INTO menu_routines (bundle_id, id, body) VALUES (?1, ?2, ?3)",
                    params![key, r.id.as_str(), body],
                )
                .map_err(engine)?;
            }
            c.execute(
                "INSERT INTO menu_scans (bundle_id, version, scanned_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (bundle_id) DO UPDATE SET version = ?2, scanned_ms = ?3",
                params![
                    key,
                    version,
                    i64::try_from(now_ms()).unwrap_or(i64::MAX)
                ],
            )
            .map_err(engine)?;
            Ok(())
        })?;
        self.regenerate()?;
        Ok(n)
    }

    /// The version (or item-list hash) and time, Unix milliseconds, of the
    /// last [`SqliteStore::add_menu_routines`] for this bundle id.
    pub fn menu_scan_state(&self, bundle_id: &str) -> Result<Option<(String, u64)>, StoreError> {
        let key = bundle_id.trim().to_lowercase();
        self.conn()
            .query_row(
                "SELECT version, scanned_ms FROM menu_scans WHERE bundle_id = ?1",
                [&key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    ))
                },
            )
            .optional()
            .map_err(engine)
    }

    /// Deletes the menu routines and scan state of one app. True when there
    /// was any.
    pub fn forget_menu_routines(&self, bundle_id: &str) -> Result<bool, StoreError> {
        let key = bundle_id.trim().to_lowercase();
        let n = self.write(|c| {
            let a = c
                .execute("DELETE FROM menu_routines WHERE bundle_id = ?1", [&key])
                .map_err(engine)?;
            let b = c
                .execute("DELETE FROM menu_scans WHERE bundle_id = ?1", [&key])
                .map_err(engine)?;
            Ok(a + b)
        })?;
        self.regenerate()?;
        Ok(n > 0)
    }

    /// Every stored menu routine, each checked again (a row that no longer
    /// reads as a well-formed menu routine of its bundle id is left out).
    pub(crate) fn stored_menu_routines(&self) -> Result<Vec<Routine>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare("SELECT bundle_id, body FROM menu_routines ORDER BY bundle_id, id")
            .map_err(engine)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(engine)?;
        let mut out = Vec::new();
        for row in rows {
            let (key, body) = row.map_err(engine)?;
            if let Ok(r) = serde_json::from_str::<Routine>(&body) {
                if well_formed(&r, &key) {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }
}
