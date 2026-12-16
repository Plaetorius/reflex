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

use crate::everyday::{standard_commands_of, ItemTrust, ScannedShortcut};
use crate::sqlite::{engine, SqliteStore};
use crate::startup::{fold_name, norm, InstalledApp};
use reflex_gate::{normalize, WordGate, RISK_WORDS};
use reflex_types::{
    AppId, KeyChord, MenuItem, Route, Routine, RoutineId, Selector, Source, Status, Step,
    StepAction, StoreError, Thresholds, ValidFor,
};
use rusqlite::{params, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

/// Words and phrases whose items are never generated, by category: in any
/// element of the item's path, except the [`MENU_TITLE_ONLY_WORDS`], which
/// block only the item's own title. They are matched by the safety gate's
/// own matcher ([`WordGate::risk_words_in`], these words added as extra
/// words), so the gate's built-in risk words in every language it knows
/// also block an item (category `gate`).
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

/// Words (normalized as the gate normalizes, so accents and case do not
/// count) naming a menu that lists the user's content rather than fixed
/// commands: windows, history, bookmarks, favorites, tabs, profiles,
/// people and recent items, in English, French, Spanish, German,
/// Portuguese, Italian and Dutch. No item under a menu or submenu with
/// one of these words in its title becomes a routine.
pub const DYNAMIC_MENU_WORDS: &[&str] = &[
    // windows
    "window",
    "windows",
    "fenêtre",
    "fenêtres",
    "ventana",
    "ventanas",
    "fenster",
    "janela",
    "janelas",
    "finestra",
    "finestre",
    "venster",
    "vensters",
    // history
    "history",
    "historique",
    "historial",
    "verlauf",
    "histórico",
    "cronologia",
    "geschiedenis",
    // bookmarks
    "bookmark",
    "bookmarks",
    "signet",
    "signets",
    "marque pages",
    "marcador",
    "marcadores",
    "lesezeichen",
    "segnalibri",
    "segnalibro",
    "bladwijzer",
    "bladwijzers",
    // favorites
    "favorites",
    "favourites",
    "favoris",
    "favoritos",
    "favoriten",
    "preferiti",
    "favorieten",
    // tabs
    "tabs",
    "onglets",
    "pestañas",
    "abas",
    "schede",
    "tabbladen",
    // profiles and people
    "profile",
    "profiles",
    "profil",
    "profils",
    "perfil",
    "perfiles",
    "perfis",
    "profilo",
    "profili",
    "profielen",
    "people",
    "personnes",
    "personas",
    "personen",
    "pessoas",
    "persone",
    // recent items
    "recent",
    "recents",
    "récent",
    "récents",
    "récentes",
    "reciente",
    "recientes",
    "recente",
    "recentes",
    "recenti",
    "zuletzt",
    "benutzte",
];

/// More items without a shortcut than this under one menu or submenu
/// reads as a list of content (bookmarks, history, a folder of files) in a
/// language [`DYNAMIC_MENU_WORDS`] does not know: none of them becomes a
/// routine.
pub const MAX_PLAIN_SIBLINGS: usize = 15;

/// True when an element of the path above the item names a menu of user
/// content ([`DYNAMIC_MENU_WORDS`]).
fn in_dynamic_menu(path: &[String]) -> bool {
    let parents = &path[..path.len().saturating_sub(1)];
    parents.iter().any(|e| {
        let w: Vec<String> = normalize(e).split(' ').map(str::to_owned).collect();
        DYNAMIC_MENU_WORDS
            .iter()
            .any(|d| has_run(&w, &normalize(d)))
    })
}

/// True for a positional shortcut: command with a digit 1 to 9 ("the
/// third tab", "the second window"), whatever the other modifiers.
fn positional_chord(chord: &str) -> bool {
    let parts: Vec<String> = chord.split('+').map(|p| p.trim().to_lowercase()).collect();
    let Some((key, mods)) = parts.split_last() else {
        return false;
    };
    mods.iter().any(|m| m == "cmd" || m == "command")
        && key.len() == 1
        && key.chars().all(|c| ('1'..='9').contains(&c))
}

/// True when a title reads as content rather than a command: a path
/// (`/`, `~`, `\`), a URL (`://`), an email address, or a file or domain
/// name (`report.pdf`, `example.com`).
fn content_title(title: &str) -> bool {
    let t = title.trim().replace('…', " ").replace("...", " ");
    t.split_whitespace().any(|tok| {
        let tok = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '(' | ')' | '"' | '\''));
        let file_like = tok.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
        });
        tok.starts_with('/')
            || tok.starts_with('~')
            || tok.contains("://")
            || tok.contains('\\')
            || (tok.contains('@') && tok.contains('.'))
            || file_like
    })
}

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
    /// In Services, or in a menu of user content (see
    /// [`menu_routines_with_skipped`]): by name, a positional shortcut, a
    /// title that is a path, URL, address or file name, or too many
    /// siblings without a shortcut.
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
    /// The shortcut of every item that has one, kept or left out, without
    /// its title: what [`crate::standard_window_routines`] needs to know
    /// that a chord is taken. Stored by [`SqliteStore::add_menu_scan`].
    pub shortcuts: Vec<ScannedShortcut>,
    /// The menu path of every routine made, by id: titles from the
    /// top-level menu down to the item (`["View", "Zoom In"]`), never
    /// positions. Stored by [`SqliteStore::add_menu_scan`] and read back
    /// with [`SqliteStore::menu_item_path`].
    pub paths: BTreeMap<RoutineId, Vec<String>>,
}

impl MenuSkip {
    /// A short name of the reason, as stored with a shortcut.
    pub fn label(&self) -> &'static str {
        match self {
            MenuSkip::Unsafe { .. } => "unsafe",
            MenuSkip::ReservedShortcut => "reserved_shortcut",
            MenuSkip::SystemMenu => "system_menu",
            MenuSkip::PrivateSubmenu => "private",
            MenuSkip::NoTitle => "no_title",
            MenuSkip::AmbiguousTitle => "ambiguous_title",
            MenuSkip::Duplicate => "duplicate",
        }
    }

    /// How far the item's title may be trusted to say which standard
    /// command it is.
    fn trust(&self) -> ItemTrust {
        match self {
            MenuSkip::Unsafe { .. } | MenuSkip::ReservedShortcut | MenuSkip::SystemMenu => {
                ItemTrust::Never
            }
            MenuSkip::PrivateSubmenu | MenuSkip::NoTitle => ItemTrust::ExactOnly,
            MenuSkip::AmbiguousTitle | MenuSkip::Duplicate => ItemTrust::Title,
        }
    }
}

/// The shortcuts of every item of a scan, with what each clearly is (see
/// [`ScannedShortcut`]). The title is never kept.
fn scanned_shortcuts(
    items: &[MenuItem],
    skipped: &[(Vec<String>, MenuSkip)],
) -> Vec<ScannedShortcut> {
    let mut out = Vec::new();
    for item in items {
        let Some(chord) = item
            .shortcut
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            continue;
        };
        let why = skipped
            .iter()
            .find(|(p, _)| *p == item.path)
            .map(|(_, r)| r);
        let trust = why.map_or(ItemTrust::Title, MenuSkip::trust);
        out.push(ScannedShortcut {
            chord: chord.to_owned(),
            same_as: standard_commands_of(&title_trigger(item.title()), chord, trust),
            skipped: why.map(|r| r.label().to_owned()),
        });
    }
    out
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

pub(crate) fn words(s: &str) -> Vec<String> {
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

/// The gate's word matcher with [`MENU_UNSAFE_WORDS`] added.
fn menu_gate() -> &'static WordGate {
    static GATE: OnceLock<WordGate> = OnceLock::new();
    GATE.get_or_init(|| {
        WordGate::new().with_extra_words(MENU_UNSAFE_WORDS.iter().flat_map(|(_, ws)| ws.iter()))
    })
}

/// The category and listed word of a normalized hit of [`menu_gate`]:
/// from [`MENU_UNSAFE_WORDS`] first, else a built-in word of the gate.
fn listed_word(hit: &str) -> (&'static str, &'static str) {
    for (category, list) in MENU_UNSAFE_WORDS {
        if let Some(w) = list.iter().find(|w| normalize(w) == hit) {
            return (category, w);
        }
    }
    for (_, _, list) in RISK_WORDS {
        if let Some(w) = list.iter().find(|w| normalize(w) == hit) {
            return ("gate", w);
        }
    }
    ("gate", "risk word")
}

/// The unsafe word in `path`, if any, found by the gate's matcher: in the
/// item's own title (the last element), any word of [`MENU_UNSAFE_WORDS`]
/// or of the gate; in a parent menu, any but the [`MENU_TITLE_ONLY_WORDS`].
pub(crate) fn unsafe_word(path: &[String]) -> Option<(&'static str, &'static str)> {
    let last = path.len().saturating_sub(1);
    for (i, element) in path.iter().enumerate() {
        for hit in menu_gate().risk_words_in(element) {
            let title_only = MENU_TITLE_ONLY_WORDS.iter().any(|t| normalize(t) == hit);
            if i == last || !title_only {
                return Some(listed_word(&hit));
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
pub(crate) fn title_trigger(title: &str) -> String {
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
/// its path, a reserved shortcut, the Apple menu, Services, a top-level
/// menu or an empty title. Disabled items are kept: enabled is the state
/// when read, not a property.
///
/// Items of dynamic menus never become routines (D41): a shortcut is not
/// proof that a title is a fixed command, and titles are localized, so the
/// rule is by name and by structure ([`MenuSkip::PrivateSubmenu`]):
///
/// - by name: any item under a menu or submenu whose title has a word of
///   [`DYNAMIC_MENU_WORDS`] (Window, History, Bookmarks, Favorites, Tabs,
///   Profiles, People, Open Recent, Go > Recent Folders, in seven
///   languages), and the recent-item submenus;
/// - a positional shortcut: command and a digit 1 to 9;
/// - a title that is a path, URL, email address or file name;
/// - an item without a shortcut under a menu or submenu holding more than
///   [`MAX_PLAIN_SIBLINGS`] items without one.
///
/// The menu routines get more triggers when the store admits them: each
/// trigger followed by "in <name>" for every spoken name of the app (the
/// names its open and quit routines use), and "open a <title> in <name>"
/// for a title that starts with "new".
pub fn menu_routines_with_skipped(app: &InstalledApp, items: &[MenuItem]) -> MenuRoutines {
    let bundle = app.bundle_id.trim();
    let key = bundle.to_lowercase();
    let mut out = MenuRoutines::default();
    if key.is_empty() || key.contains(char::is_whitespace) || key.contains(['{', '}']) {
        out.skipped
            .extend(items.iter().map(|i| (i.path.clone(), MenuSkip::NoTitle)));
        out.shortcuts = scanned_shortcuts(items, &out.skipped);
        return out;
    }
    // Titles across every item, for the press-by-title route.
    let mut title_count: HashMap<String, usize> = HashMap::new();
    for i in items {
        *title_count
            .entry(i.title().trim().to_lowercase())
            .or_default() += 1;
    }
    // Items without a shortcut under each menu or submenu.
    let mut plain: HashMap<&[String], usize> = HashMap::new();
    for i in items.iter().filter(|i| i.path.len() >= 2) {
        if i.shortcut.as_deref().is_none_or(|c| c.trim().is_empty()) {
            *plain.entry(&i.path[..i.path.len() - 1]).or_default() += 1;
        }
    }
    let mut usable: Vec<&MenuItem> = Vec::new();
    for item in items {
        let path = &item.path;
        let shortcut = item.shortcut.as_deref().filter(|c| !c.trim().is_empty());
        let reason = if path.len() < 2 || title_trigger(item.title()).is_empty() {
            Some(MenuSkip::NoTitle)
        } else if SYSTEM_MENUS.contains(&fold_name(&path[0]).as_str()) {
            Some(MenuSkip::SystemMenu)
        } else if path[..path.len() - 1]
            .iter()
            .any(|e| PRIVATE_SUBMENUS.contains(&title_trigger(e).as_str()))
            || in_dynamic_menu(path)
            || shortcut.is_some_and(positional_chord)
            || content_title(item.title())
            || (shortcut.is_none() && plain[&path[..path.len() - 1]] > MAX_PLAIN_SIBLINGS)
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
        out.paths
            .insert(RoutineId::from(id.clone()), item.path.clone());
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
    out.shortcuts = scanned_shortcuts(items, &out.skipped);
    out
}

/// A path that may be stored: a menu and an item at least, every title
/// non-empty.
fn usable_path(path: &[String]) -> bool {
    path.len() >= 2 && path.iter().all(|t| !t.trim().is_empty())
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

/// The triggers of a menu routine that name its app: each of `triggers`
/// followed by "in <name>", and "open a <trigger> in <name>" for a
/// trigger that starts with "new", for every name in `names`.
pub(crate) fn app_triggers(triggers: &[String], names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        for t in triggers {
            out.push(format!("{t} in {name}"));
            if t == "new" || t.starts_with("new ") {
                out.push(format!("open a {t} in {name}"));
            }
        }
    }
    out
}

/// The menu routines left after precedence, each with its app-named
/// triggers ([`app_triggers`], the app's spoken names from `names` by
/// lowercased bundle id: the names left after collisions, as open and
/// quit use them): a trigger that `taken` holds (hand-written, open and
/// quit triggers) or that is a negative of `taken` is dropped, and a
/// routine left with none, or whose id is taken, is left out.
pub(crate) fn admit_menu_routines(
    menus: Vec<Routine>,
    taken: &HashSet<String>,
    ids: &HashSet<RoutineId>,
    names: &BTreeMap<String, Vec<String>>,
) -> Vec<Routine> {
    menus
        .into_iter()
        .filter(|r| !ids.contains(&r.id))
        .filter_map(|mut r| {
            let key = r
                .valid_for
                .as_ref()
                .map(|v| v.app.as_str().to_lowercase())
                .unwrap_or_default();
            if let Some(app_names) = names.get(&key) {
                let more = app_triggers(&r.triggers, app_names);
                r.triggers.extend(more);
            }
            let mut seen: HashSet<String> = HashSet::new();
            r.triggers
                .retain(|t| !taken.contains(&norm(t)) && seen.insert(norm(t)));
            (!r.triggers.is_empty()).then_some(r)
        })
        .collect()
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl SqliteStore {
    /// Stores a whole scan of one app ([`menu_routines_with_skipped`]): its
    /// routines as [`SqliteStore::add_menu_routines`] does, and the
    /// shortcuts of every item, kept or left out
    /// ([`MenuRoutines::shortcuts`]), which the standard window commands
    /// need ([`crate::standard_window_routines`]), and the menu path of
    /// each routine ([`MenuRoutines::paths`], read back with
    /// [`SqliteStore::menu_item_path`]). Returns how many routines were
    /// stored.
    pub fn add_menu_scan(
        &self,
        bundle_id: &str,
        version: &str,
        scan: &MenuRoutines,
    ) -> Result<usize, StoreError> {
        self.store_menu_scan(
            bundle_id,
            version,
            &scan.routines,
            Some(&scan.shortcuts),
            Some(&scan.paths),
        )
    }

    /// Stores the menu routines of one app, replacing every earlier one of
    /// that bundle id, records `version` (the app's version or a hash of
    /// its item list) and the time as its scan state, and makes them
    /// generated routines at once (they also load at every start). A
    /// hand-written, open or quit routine keeps any trigger a menu routine
    /// also has. A routine that is not a well-formed menu routine of this
    /// bundle id (as [`menu_routines`] makes them) is not stored. Returns
    /// how many were stored.
    ///
    /// The shortcuts of the items left out are not known here, so the app
    /// gets no standard window commands until it is stored with
    /// [`SqliteStore::add_menu_scan`].
    pub fn add_menu_routines(
        &self,
        bundle_id: &str,
        version: &str,
        routines: &[Routine],
    ) -> Result<usize, StoreError> {
        self.store_menu_scan(bundle_id, version, routines, None, None)
    }

    fn store_menu_scan(
        &self,
        bundle_id: &str,
        version: &str,
        routines: &[Routine],
        shortcuts: Option<&[ScannedShortcut]>,
        paths: Option<&BTreeMap<RoutineId, Vec<String>>>,
    ) -> Result<usize, StoreError> {
        let key = bundle_id.trim().to_lowercase();
        if key.is_empty() {
            return Err(StoreError::Invalid("empty bundle id".into()));
        }
        let good: Vec<&Routine> = routines.iter().filter(|r| well_formed(r, &key)).collect();
        let n = good.len();
        let shortcuts = shortcuts
            .map(serde_json::to_string)
            .transpose()
            .map_err(engine)?;
        self.write(|c| {
            c.execute("DELETE FROM menu_routines WHERE bundle_id = ?1", [&key])
                .map_err(engine)?;
            for r in &good {
                let body = serde_json::to_string(r).map_err(engine)?;
                let path = paths
                    .and_then(|p| p.get(&r.id))
                    .filter(|p| usable_path(p))
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(engine)?;
                c.execute(
                    "INSERT OR REPLACE INTO menu_routines (bundle_id, id, body, path)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![key, r.id.as_str(), body, path],
                )
                .map_err(engine)?;
            }
            c.execute(
                "INSERT INTO menu_scans (bundle_id, version, scanned_ms, shortcuts)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (bundle_id) DO UPDATE
                 SET version = ?2, scanned_ms = ?3, shortcuts = ?4",
                params![
                    key,
                    version,
                    i64::try_from(now_ms()).unwrap_or(i64::MAX),
                    shortcuts
                ],
            )
            .map_err(engine)?;
            Ok(())
        })?;
        self.regenerate()?;
        Ok(n)
    }

    /// The menu path of a stored menu routine: titles from the top-level
    /// menu down to the item (`["View", "Zoom In"]`), for showing
    /// "View › Zoom In". `None` when the routine is not a stored menu
    /// routine, was stored without a path (before schema 11, or through
    /// [`SqliteStore::add_menu_routines`]), or its record no longer reads.
    pub fn menu_item_path(&self, id: &RoutineId) -> Option<Vec<String>> {
        let json: String = self
            .conn()
            .query_row(
                "SELECT path FROM menu_routines WHERE id = ?1 AND path IS NOT NULL",
                [id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .ok()??;
        serde_json::from_str::<Vec<String>>(&json)
            .ok()
            .filter(|p| usable_path(p))
    }

    /// The stored shortcuts of every scanned app, by lowercased bundle id:
    /// `None` for a scan stored without them, or whose record no longer
    /// reads.
    pub(crate) fn menu_scan_shortcuts(
        &self,
    ) -> Result<HashMap<String, Option<Vec<ScannedShortcut>>>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare("SELECT bundle_id, shortcuts FROM menu_scans")
            .map_err(engine)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .map_err(engine)?;
        let mut out = HashMap::new();
        for row in rows {
            let (key, json) = row.map_err(engine)?;
            let list = json.and_then(|j| serde_json::from_str::<Vec<ScannedShortcut>>(&j).ok());
            out.insert(key, list);
        }
        Ok(out)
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

    /// The lowercased bundle id of every app with a stored scan, in order.
    pub(crate) fn menu_scanned_bundles(&self) -> Result<Vec<String>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare("SELECT bundle_id FROM menu_scans ORDER BY bundle_id")
            .map_err(engine)?;
        let rows = st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)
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
