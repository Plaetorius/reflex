//! Everyday commands that are not tied to one hand-mapped app.
//!
//! Two kinds, both generated in memory at every load like the open and
//! quit routines (nothing is stored):
//!
//! - [`everyday_routines`]: "switch back" ([`SWITCH_BACK_ID`]) and a web
//!   search in the default browser ([`WEB_SEARCH_ID`]). They have no
//!   `valid_for`: the executor targets the frontmost app, and a URL goes to
//!   its scheme's default handler.
//! - [`system_routines`]: volume up and down, mute, unmute, play/pause,
//!   next and previous track (active), lock screen and the screenshot
//!   toolbar (shadow). Each is one `call` step (`system.*` and `media.*`,
//!   carried out by `reflex_act::system`), because a key press goes to one
//!   app's process and cannot reach the system. No `valid_for`. A trigger
//!   that a scanned menu command also has is dropped: the app's own
//!   command wins (see [`system_routines`]).
//! - [`standard_window_routines`]: hide, minimize, full screen, close
//!   window or tab, new window, new tab, for an app whose menus were
//!   scanned. They are menu routines (id `menu.<bundle>.standard.<name>`,
//!   `valid_for` the bundle id), so they take the menu routines' frontmost
//!   behaviour: a bare trigger matches only while their app is in front,
//!   the app is brought forward first, and the command step asks on first
//!   use. A scanned item always wins: a command is left out when the scan
//!   has its trigger, or has its shortcut for another command.

use crate::menus::MENU_RISK;
use crate::startup::norm;
use reflex_types::{
    AppId, KeyChord, Route, Routine, RoutineId, SlotSpec, SlotType, Source, Status, Step,
    StepAction, Thresholds, ValidFor,
};
use std::collections::{BTreeMap, HashSet};

/// The id of the "switch back" routine. The session never runs its route:
/// it runs the open routine of the app that was in front before the
/// current one, when that app is running, and fails otherwise.
pub const SWITCH_BACK_ID: &str = "switch.back";

/// The id of the web search routine.
pub const WEB_SEARCH_ID: &str = "web.search";

/// The search URL of [`WEB_SEARCH_ID`]. The query is a slot after the
/// authority, so [`reflex_types::render_url`] percent-encodes it as one
/// query value: it cannot add a parameter or change the host.
pub const WEB_SEARCH_URL: &str = "https://www.google.com/search?q={text}";

/// The id segment of every standard window routine, after the bundle id.
pub const STANDARD_SEGMENT: &str = "standard";

/// The declared risk of a close command: closing a window or a tab can
/// drop unsaved work (a typed form in a browser tab), so the gate asks
/// every time and no yes is remembered.
pub const CLOSE_RISK: &str = "close";

/// The step timeout of the step that brings the app forward first.
const FRONT_TIMEOUT_MS: u64 = 15_000;

/// The phrasings of "switch back".
pub const SWITCH_BACK_TRIGGERS: &[&str] = &[
    "switch back",
    "go back",
    "go back to the last app",
    "previous app",
    "switch to the previous app",
];

/// The everyday routines: [`SWITCH_BACK_ID`] and [`WEB_SEARCH_ID`],
/// `active`, reversible, source `app_map`, no `valid_for`. A trigger that
/// `taken` holds (normalized) is dropped, and a routine whose id `ids`
/// holds or that has no trigger left is left out: hand-written routines win.
pub fn everyday_routines(taken: &HashSet<String>, ids: &HashSet<RoutineId>) -> Vec<Routine> {
    [switch_back(), web_search()]
        .into_iter()
        .filter(|r| !ids.contains(&r.id))
        .filter_map(|mut r| {
            r.triggers.retain(|t| !taken.contains(&norm(t)));
            (!r.triggers.is_empty()).then_some(r)
        })
        .collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// "Switch back": no opposite, so it is never anyone's undo. Its route is
/// what the words mean (the app switcher's key); the session replaces it
/// with the previous app's open routine and never posts this key.
fn switch_back() -> Routine {
    Routine {
        id: RoutineId::from(SWITCH_BACK_ID),
        triggers: strings(SWITCH_BACK_TRIGGERS),
        negatives: strings(&[
            "go back a page",
            "go back one page",
            "go back to the previous page",
            "switch back to light mode",
            "switch back to dark mode",
        ]),
        opposites: Vec::new(),
        slots: BTreeMap::new(),
        goal: None,
        verb: Some("switch to".to_owned()),
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![Step::new(StepAction::Press("cmd+tab".to_owned())).always()],
        }],
        stats: Default::default(),
        valid_for: None,
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Default::default(),
    }
}

/// A web search in the default browser. The open step has no check: the
/// grammar's checks read the app the run targets, and the default browser
/// is not known here, so no true statement about the result can be made.
fn web_search() -> Routine {
    let mut slots = BTreeMap::new();
    slots.insert("text".to_owned(), SlotSpec::new(SlotType::String));
    Routine {
        id: RoutineId::from(WEB_SEARCH_ID),
        triggers: strings(&[
            "search for {text}",
            "google {text}",
            "search the web for {text}",
        ]),
        negatives: strings(&["clear the search", "cancel the search"]),
        opposites: Vec::new(),
        slots,
        goal: None,
        verb: Some("search".to_owned()),
        reversible: true,
        routes: vec![Route::Link {
            open: WEB_SEARCH_URL.to_owned(),
            expect: None,
            then: Vec::new(),
        }],
        stats: Default::default(),
        valid_for: None,
        source: Source::AppMap,
        status: Status::Active,
        thresholds: Thresholds::default(),
        promotion: Default::default(),
    }
}

/// The declared risk of locking the screen: it cannot be undone by voice
/// (the password is needed), so the gate asks every time.
pub const LOCK_RISK: &str = "lock";

/// One system command: a `call` with no arguments.
struct System {
    /// The routine id, also the call name.
    id: &'static str,
    triggers: &'static [&'static str],
    negatives: &'static [&'static str],
    opposites: &'static [&'static str],
    verb: &'static str,
    risk: Option<&'static str>,
    status: Status,
}

/// The system commands. Volume, mute and media keys change nothing that
/// cannot be changed back by voice and are active. Lock screen asks every
/// time ([`LOCK_RISK`]) and the screenshot toolbar was never run; both are
/// shadow until a live run. Verbs: up, unmute and the media keys `play`;
/// down and mute `pause`; lock `close` (never offered to a model); the
/// toolbar `show`.
const SYSTEM: &[System] = &[
    System {
        id: "system.volume_up",
        triggers: &[
            "volume up",
            "louder",
            "turn the volume up",
            "turn up the volume",
        ],
        negatives: &["volume down", "quieter", "turn the volume down"],
        opposites: &["volume down"],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.volume_down",
        triggers: &[
            "volume down",
            "quieter",
            "turn the volume down",
            "turn down the volume",
        ],
        negatives: &["volume up", "louder", "turn the volume up"],
        opposites: &["volume up"],
        verb: "pause",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.mute",
        triggers: &["mute", "mute the sound", "mute the volume"],
        negatives: &[
            "unmute",
            "mute the microphone",
            "mute notifications",
            "mute this conversation",
            "mute this channel",
        ],
        opposites: &["unmute"],
        verb: "pause",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.unmute",
        triggers: &["unmute", "unmute the sound", "unmute the volume"],
        negatives: &[
            "mute",
            "unmute the microphone",
            "unmute notifications",
            "unmute this conversation",
            "unmute this channel",
        ],
        opposites: &["mute"],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "media.play_pause",
        triggers: &[
            "play",
            "pause",
            "play pause",
            "pause the music",
            "play the music",
        ],
        negatives: &[
            "play next",
            "play the next song",
            "pause notifications",
            "pause the download",
        ],
        opposites: &[],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "media.next",
        triggers: &["next track", "next song", "skip this song", "skip song"],
        negatives: &["previous track", "next tab", "next page", "next window"],
        opposites: &["previous track"],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "media.previous",
        triggers: &["previous track", "previous song", "go back a song"],
        negatives: &[
            "next track",
            "previous tab",
            "previous page",
            "previous app",
        ],
        opposites: &["next track"],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.lock_screen",
        triggers: &[
            "lock the screen",
            "lock my mac",
            "lock screen",
            "lock the computer",
        ],
        negatives: &[
            "unlock the screen",
            "lock this note",
            "lock the note",
            "lock rotation",
            "lock screen settings",
        ],
        opposites: &[],
        verb: "close",
        risk: Some(LOCK_RISK),
        status: Status::Shadow,
    },
    System {
        id: "system.screenshot",
        triggers: &["take a screenshot", "screenshot", "take a screen shot"],
        negatives: &[
            "delete the screenshot",
            "show my screenshots",
            "open the screenshots folder",
        ],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Shadow,
    },
];

/// The ids of the system routines, which are also their call names.
pub fn system_routine_ids() -> Vec<&'static str> {
    SYSTEM.iter().map(|s| s.id).collect()
}

/// The system routines: one `call` step each (the call name is the id), no
/// check (the call reads volume and mute back itself; media keys, the lock
/// and the toolbar have nothing to read), no goal, no `valid_for`, source
/// `app_map`.
///
/// A trigger is dropped when `taken` (hand-written triggers) or
/// `menu_triggers` (the triggers of every admitted menu routine, scanned
/// or standard) holds it, normalized; a routine whose id `ids` holds or
/// that has no trigger left is left out. Dropping a menu command's words
/// everywhere is the narrow way to let the app's own command win: the
/// matcher ranks a routine that is not generated from a menu above a menu
/// routine of the same words, so a system "play" kept beside a scanned
/// "Play" would beat the app's own command even with that app in front.
pub fn system_routines(
    taken: &HashSet<String>,
    ids: &HashSet<RoutineId>,
    menu_triggers: &HashSet<String>,
) -> Vec<Routine> {
    SYSTEM
        .iter()
        .filter(|s| !ids.contains(&RoutineId::from(s.id)))
        .filter_map(|s| {
            let triggers: Vec<String> = s
                .triggers
                .iter()
                .filter(|t| {
                    let n = norm(t);
                    !taken.contains(&n) && !menu_triggers.contains(&n)
                })
                .map(|t| (*t).to_owned())
                .collect();
            if triggers.is_empty() {
                return None;
            }
            let reversible = s.risk.is_none();
            Some(Routine {
                id: RoutineId::from(s.id),
                triggers,
                negatives: strings(s.negatives),
                opposites: strings(s.opposites),
                slots: BTreeMap::new(),
                goal: None,
                verb: Some(s.verb.to_owned()),
                reversible,
                routes: vec![Route::Api {
                    call: s.id.to_owned(),
                    args: BTreeMap::new(),
                    expect: None,
                    risk: s.risk.map(str::to_owned),
                }],
                stats: Default::default(),
                valid_for: None,
                source: Source::AppMap,
                status: s.status,
                thresholds: Thresholds::default(),
                promotion: Default::default(),
            })
        })
        .collect()
}

/// What a standard command's check says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// The app is frontmost: weak but honest, as for every menu routine.
    Front,
    /// The app is no longer frontmost (it hid).
    NotFront,
}

/// One standard window command of a Mac app.
struct Standard {
    /// The last id segment.
    slug: &'static str,
    /// The keyboard shortcut.
    chord: &'static str,
    /// A scanned item with the same shortcut is the same command only when
    /// its trigger holds these words.
    keyword: &'static str,
    /// Whole titles that are this command, for an item whose title is not
    /// kept (a private or dynamic menu: Window > Minimize).
    exact: &'static [&'static str],
    triggers: &'static [&'static str],
    negatives: &'static [&'static str],
    verb: &'static str,
    check: Check,
    risk: &'static str,
    status: Status,
}

/// The standard commands. Shortcuts: Apple's "Mac keyboard shortcuts"
/// (support.apple.com/en-us/102650): Command-H hide the front app,
/// Command-M minimize the front window, Control-Command-F full screen,
/// Command-W close the front window, Command-N new, Command-T new tab.
/// Hide, minimize and full screen lose nothing and are active; close can
/// drop unsaved work and asks every time; new window and new tab press a
/// shortcut whose meaning only the app's menu proves. Those four are
/// shadow until a live run. Verbs: hide and minimize put a window away
/// (`close`), full screen shows it (`show`); not `open`, which would make
/// the shown sentence "Open <App>".
const STANDARD: &[Standard] = &[
    Standard {
        slug: "hide",
        chord: "cmd+h",
        keyword: "hide",
        exact: &["hide"],
        triggers: &[
            "hide this",
            "hide window",
            "hide this window",
            "hide this app",
        ],
        negatives: &["show this", "hide sidebar", "hide the sidebar"],
        verb: "close",
        check: Check::NotFront,
        risk: MENU_RISK,
        status: Status::Active,
    },
    Standard {
        slug: "minimize",
        chord: "cmd+m",
        keyword: "minimize",
        exact: &["minimize"],
        triggers: &["minimize", "minimize window", "minimize this window"],
        negatives: &["maximize", "maximize window", "minimize all windows"],
        verb: "close",
        check: Check::Front,
        risk: MENU_RISK,
        status: Status::Active,
    },
    Standard {
        slug: "full_screen",
        chord: "ctrl+cmd+f",
        keyword: "full screen",
        exact: &["enter full screen", "full screen", "toggle full screen"],
        triggers: &["full screen", "go full screen", "toggle full screen"],
        negatives: &["exit full screen", "leave full screen"],
        verb: "show",
        check: Check::Front,
        risk: MENU_RISK,
        status: Status::Active,
    },
    Standard {
        slug: "close_window",
        chord: "cmd+w",
        keyword: "close window",
        exact: &["close window"],
        triggers: &["close window", "close this window"],
        negatives: &["close all windows", "close tab"],
        verb: "close",
        check: Check::Front,
        risk: CLOSE_RISK,
        status: Status::Shadow,
    },
    Standard {
        slug: "close_tab",
        chord: "cmd+w",
        keyword: "close tab",
        exact: &["close tab"],
        triggers: &["close tab", "close this tab"],
        negatives: &["close all tabs", "close other tabs", "close window"],
        verb: "close",
        check: Check::Front,
        risk: CLOSE_RISK,
        status: Status::Shadow,
    },
    Standard {
        slug: "new_window",
        chord: "cmd+n",
        keyword: "new window",
        exact: &["new window"],
        triggers: &["new window", "open a new window"],
        negatives: &["new private window", "new incognito window", "close window"],
        verb: "new",
        check: Check::Front,
        risk: MENU_RISK,
        status: Status::Shadow,
    },
    Standard {
        slug: "new_tab",
        chord: "cmd+t",
        keyword: "new tab",
        exact: &["new tab"],
        triggers: &["new tab", "open a new tab"],
        negatives: &["new private tab", "close tab"],
        verb: "new",
        check: Check::Front,
        risk: MENU_RISK,
        status: Status::Shadow,
    },
];

/// True when two chords are the same keys, however written.
fn same_chord(a: &str, b: &str) -> bool {
    match (a.parse::<KeyChord>(), b.parse::<KeyChord>()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// The chords a menu routine presses.
fn chords(r: &Routine) -> Vec<String> {
    r.routes
        .iter()
        .flat_map(Route::steps)
        .filter_map(|s| match s.action {
            StepAction::Press(c) => Some(c),
            _ => None,
        })
        .collect()
}

fn has_words(text: &str, words: &str) -> bool {
    let hay: Vec<&str> = text.split_whitespace().collect();
    let needle: Vec<&str> = words.split_whitespace().collect();
    hay.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// One keyboard shortcut of a scanned app, kept with the scan for every
/// item that has one, the items left out of the routines included (an
/// unsafe "Delete" or "Send", a private or dynamic menu). The item's title
/// is not kept: only which standard commands it clearly is
/// ([`standard_commands_of`]), so a chord taken by any other item keeps the
/// standard command out.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScannedShortcut {
    /// The chord as the reader gave it (`cmd+w`).
    pub chord: String,
    /// The standard commands (their id segment, `close_tab`) the item
    /// clearly is. Empty for an item that is not, and always empty for an
    /// item left out as unsafe, as a reserved shortcut or in the Apple
    /// menu.
    #[serde(default)]
    pub same_as: Vec<String>,
    /// Why the item got no routine (`unsafe`, `private`, ...), if it got
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

/// How sure the scan may be of what an item is, for
/// [`standard_commands_of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemTrust {
    /// A usable item, or one left out for a harmless reason (a duplicate,
    /// an ambiguous title): its title's words count.
    Title,
    /// A private or dynamic menu item: only a whole title that is exactly
    /// the command counts ("Minimize" in the Window menu).
    ExactOnly,
    /// Left out as unsafe, a reserved shortcut, or in the Apple menu: it is
    /// never a standard command.
    Never,
}

/// The standard commands (id segments) that an item with this `title`
/// (as said: lower case, no ellipsis) and `chord` clearly is.
pub fn standard_commands_of(title: &str, chord: &str, trust: ItemTrust) -> Vec<String> {
    let title = norm(title);
    STANDARD
        .iter()
        .filter(|s| same_chord(chord, s.chord))
        .filter(|s| match trust {
            ItemTrust::Title => has_words(&title, s.keyword),
            ItemTrust::ExactOnly => s.exact.contains(&title.as_str()),
            ItemTrust::Never => false,
        })
        .map(|s| s.slug.to_owned())
        .collect()
}

/// The standard window routines of one app whose menus were scanned:
/// `bundle` its bundle id, `names` its spoken names (for the negatives
/// "close <name>" and "quit <name>"), `scanned` its stored menu routines,
/// `shortcuts` the shortcuts of every item of the scan.
///
/// `shortcuts` is `None` for a scan stored without them (before they were
/// kept, or through [`crate::SqliteStore::add_menu_routines`]): then no
/// standard routine is made until the app is scanned again, since a chord
/// the app binds to a skipped item ("Delete", "Send") would look free.
///
/// A command is left out when a scanned routine has one of its triggers,
/// its id, or its shortcut under a title without the command's words (that
/// app uses the key for something else), and when any scanned item, kept
/// or left out, has its shortcut and is not clearly the same command. Each
/// routine: launch the app
/// (checked `frontmost`, skipped when it is already in front), then press
/// the shortcut, `always`, with the command's declared risk; goal and
/// check `frontmost("<bundle>")`, or `!frontmost` for hide. Not reversible
/// (a step declares a risk), source `app_map`, `valid_for` the bundle.
pub fn standard_window_routines(
    bundle: &str,
    names: &[String],
    scanned: &[Routine],
    shortcuts: Option<&[ScannedShortcut]>,
) -> Vec<Routine> {
    let Some(shortcuts) = shortcuts else {
        return Vec::new();
    };
    let bundle = bundle.trim();
    let key = bundle.to_lowercase();
    if key.is_empty() || key.contains(char::is_whitespace) || key.contains(['{', '}']) {
        return Vec::new();
    }
    let scanned_triggers: HashSet<String> = scanned
        .iter()
        .flat_map(|r| r.triggers.iter().map(|t| norm(t)))
        .collect();
    let front = format!("frontmost({bundle:?})");
    let mut out = Vec::new();
    for s in STANDARD {
        let id = RoutineId::from(format!("menu.{key}.{STANDARD_SEGMENT}.{}", s.slug));
        let other_meaning = scanned.iter().any(|r| {
            chords(r).iter().any(|c| same_chord(c, s.chord))
                && !r.triggers.iter().any(|t| has_words(&norm(t), s.keyword))
        });
        // Any item with this shortcut that is not clearly this command,
        // the items left out of the routines included.
        let taken_elsewhere = shortcuts
            .iter()
            .any(|sc| same_chord(&sc.chord, s.chord) && !sc.same_as.iter().any(|x| x == s.slug));
        if other_meaning || taken_elsewhere || scanned.iter().any(|r| r.id == id) {
            continue;
        }
        let triggers: Vec<String> = s
            .triggers
            .iter()
            .map(|t| (*t).to_owned())
            .filter(|t| !scanned_triggers.contains(&norm(t)))
            .collect();
        // A scanned item with the same words is that app's own command.
        if triggers.len() < s.triggers.len() || triggers.is_empty() {
            continue;
        }
        let goal = match s.check {
            Check::Front => front.clone(),
            Check::NotFront => format!("!{front}"),
        };
        let mut launch = Step::new(StepAction::Launch(bundle.to_owned())).expecting(&front);
        launch.timeout_ms = Some(FRONT_TIMEOUT_MS);
        let press = Step::new(StepAction::Press(s.chord.to_owned()))
            .always()
            .with_risk(s.risk)
            .expecting(&goal);
        let mut negatives: Vec<String> = strings(s.negatives);
        for name in names {
            negatives.push(format!("close {name}"));
            negatives.push(format!("quit {name}"));
        }
        out.push(Routine {
            id,
            triggers,
            negatives,
            opposites: Vec::new(),
            slots: BTreeMap::new(),
            goal: Some(goal),
            verb: Some(s.verb.to_owned()),
            // Validation refuses a reversible routine with a risky step.
            reversible: false,
            routes: vec![Route::Ui {
                steps: vec![launch, press],
            }],
            stats: Default::default(),
            valid_for: Some(ValidFor {
                app: AppId::from(bundle.to_owned()),
                versions: None,
            }),
            source: Source::AppMap,
            status: s.status,
            thresholds: Thresholds::default(),
            promotion: Default::default(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(id: &str, trigger: &str, chord: &str) -> Routine {
        let mut r = standard_window_routines("com.example.app", &[], &[], Some(&[]))
            .into_iter()
            .next()
            .unwrap();
        r.id = RoutineId::from(id);
        r.triggers = vec![trigger.to_owned()];
        r.routes = vec![Route::Ui {
            steps: vec![Step::new(StepAction::Press(chord.to_owned()))],
        }];
        r
    }

    fn ids(rs: &[Routine]) -> Vec<String> {
        rs.iter()
            .map(|r| r.id.as_str().rsplit('.').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn every_standard_routine_validates_and_only_harmless_ones_are_active() {
        let rs = standard_window_routines("com.example.App", &["app".into()], &[], Some(&[]));
        assert_eq!(rs.len(), STANDARD.len());
        for r in &rs {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert_eq!(r.debt().unchecked, 0, "{}", r.id);
            assert!(r.id.as_str().starts_with("menu.com.example.app.standard."));
            let active = ["hide", "minimize", "full_screen"]
                .iter()
                .any(|s| r.id.as_str().ends_with(s));
            assert_eq!(r.status == Status::Active, active, "{}", r.id);
            assert!(r.negatives.contains(&"close app".to_owned()));
        }
        let hide = &rs[0];
        assert_eq!(
            hide.goal.as_deref(),
            Some("!frontmost(\"com.example.App\")")
        );
        let close = rs.iter().find(|r| r.id.as_str().ends_with("close_window"));
        let risks: Vec<_> = close
            .unwrap()
            .routes
            .iter()
            .flat_map(Route::steps)
            .filter_map(|s| s.risk)
            .collect();
        assert_eq!(risks, vec![CLOSE_RISK.to_owned()]);
    }

    #[test]
    fn a_scanned_item_wins_by_trigger_or_by_shortcut() {
        let scanned = vec![
            // The app's own "New Tab": the standard one is left out.
            menu("menu.x.file.new_tab", "new tab", "cmd+t"),
            // Command-M means something else here.
            menu("menu.x.edit.mute", "mute", "cmd+m"),
            // "Hide App" is the same command: the standard one stays.
            menu("menu.x.app.hide_app", "hide app", "cmd+h"),
            // "Close Tab" takes Command-W: "close window" would close a tab.
            menu("menu.x.file.close_tab", "close tab", "cmd+w"),
        ];
        let shortcuts: Vec<ScannedShortcut> = [
            ("new tab", "cmd+t"),
            ("mute", "cmd+m"),
            ("hide app", "cmd+h"),
            ("close tab", "cmd+w"),
        ]
        .iter()
        .map(|(t, c)| ScannedShortcut {
            chord: (*c).into(),
            same_as: standard_commands_of(t, c, ItemTrust::Title),
            skipped: None,
        })
        .collect();
        let rs = standard_window_routines("x", &[], &scanned, Some(&shortcuts));
        assert_eq!(ids(&rs), vec!["hide", "full_screen", "new_window"]);
        // A scan stored without its shortcuts: no standard routine at all.
        assert!(standard_window_routines("x", &[], &scanned, None).is_empty());
    }

    #[test]
    fn a_shortcut_of_an_item_left_out_keeps_the_standard_command_out() {
        let sc = |chord: &str, same_as: Vec<String>, why: &str| ScannedShortcut {
            chord: chord.into(),
            same_as,
            skipped: Some(why.into()),
        };
        let shortcuts = vec![
            // "Delete Window" on Command-W, left out as unsafe.
            sc(
                "cmd+w",
                standard_commands_of("delete window", "cmd+w", ItemTrust::Never),
                "unsafe",
            ),
            // A private item on Command-N: its title is not kept.
            sc(
                "cmd+n",
                standard_commands_of("project plan.txt", "cmd+n", ItemTrust::ExactOnly),
                "private",
            ),
            // Window > Minimize: private menu, but exactly the command.
            sc(
                "cmd+m",
                standard_commands_of("minimize", "cmd+m", ItemTrust::ExactOnly),
                "private",
            ),
        ];
        let rs = standard_window_routines("x", &[], &[], Some(&shortcuts));
        assert_eq!(ids(&rs), vec!["hide", "minimize", "full_screen", "new_tab"]);
        // An unsafe item is never the command, whatever its words.
        assert!(
            standard_commands_of("close window and delete", "cmd+w", ItemTrust::Never).is_empty()
        );
        assert_eq!(
            standard_commands_of("close window", "cmd+w", ItemTrust::Title),
            vec!["close_window"]
        );
    }

    #[test]
    fn everyday_routines_validate_and_give_way_to_hand_written_ones() {
        let all = everyday_routines(&HashSet::new(), &HashSet::new());
        assert_eq!(all.len(), 2);
        for r in &all {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert!(r.valid_for.is_none());
            assert!(r.opposites.is_empty());
            assert_eq!(r.status, Status::Active);
        }
        let taken: HashSet<String> = SWITCH_BACK_TRIGGERS.iter().map(|t| norm(t)).collect();
        let left = everyday_routines(&taken, &HashSet::new());
        assert_eq!(ids(&left), vec!["search"]);
        let ids_taken = HashSet::from([RoutineId::from(WEB_SEARCH_ID)]);
        assert_eq!(
            ids(&everyday_routines(&HashSet::new(), &ids_taken)),
            vec!["back"]
        );
    }

    #[test]
    fn the_search_query_is_percent_encoded_and_stays_in_the_query() {
        let mut slots = reflex_types::SlotValues::new();
        slots.insert(
            "text".into(),
            reflex_types::SlotValue::Text("rust & co?x=1#y".into()),
        );
        let url = reflex_types::render_url(WEB_SEARCH_URL, &slots).unwrap();
        assert_eq!(
            url,
            "https://www.google.com/search?q=rust%20%26%20co%3Fx%3D1%23y"
        );
    }

    fn system(menu_triggers: &[&str]) -> Vec<Routine> {
        let m: HashSet<String> = menu_triggers.iter().map(|t| norm(t)).collect();
        system_routines(&HashSet::new(), &HashSet::new(), &m)
    }

    #[test]
    fn system_routines_are_one_call_each_and_only_lock_asks() {
        let rs = system(&[]);
        assert_eq!(rs.len(), 9);
        for r in &rs {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert!(r.valid_for.is_none());
            assert!(r.goal.is_none());
            let steps: Vec<Step> = r.routes.iter().flat_map(Route::steps).collect();
            assert_eq!(steps.len(), 1);
            match &steps[0].action {
                StepAction::Call { name, args } => {
                    assert_eq!(name, r.id.as_str());
                    assert!(args.is_empty());
                }
                other => panic!("{other:?}"),
            }
            let lock = r.id.as_str() == "system.lock_screen";
            assert_eq!(steps[0].risk.as_deref(), lock.then_some(LOCK_RISK));
            assert_eq!(r.reversible, !lock, "{}", r.id);
            let shadow = lock || r.id.as_str() == "system.screenshot";
            assert_eq!(r.status == Status::Shadow, shadow, "{}", r.id);
            // Opposites are mutual: each is a trigger of the other routine.
            for o in &r.opposites {
                let other = rs.iter().find(|x| x.triggers.contains(o)).unwrap();
                assert!(other.opposites.iter().any(|b| r.triggers.contains(b)));
            }
            for t in &r.triggers {
                assert!(!r.negatives.contains(t), "{t}");
            }
        }
        let all: Vec<&String> = rs.iter().flat_map(|r| &r.triggers).collect();
        for asked in [
            "volume up",
            "louder",
            "volume down",
            "quieter",
            "mute",
            "unmute",
            "play",
            "pause",
            "play pause",
            "next track",
            "next song",
            "previous track",
            "lock the screen",
            "lock my mac",
            "take a screenshot",
        ] {
            assert_eq!(
                all.iter().filter(|t| t.as_str() == asked).count(),
                1,
                "{asked}"
            );
        }
    }

    #[test]
    fn a_menu_command_or_a_hand_written_trigger_takes_the_words() {
        // An app's scanned "Play" and "Mute": the app's own commands win.
        let rs = system(&["Play", "mute"]);
        let play = rs
            .iter()
            .find(|r| r.id.as_str() == "media.play_pause")
            .unwrap();
        assert!(!play.triggers.contains(&"play".to_owned()));
        assert!(play.triggers.contains(&"pause".to_owned()));
        let mute = rs.iter().find(|r| r.id.as_str() == "system.mute").unwrap();
        assert!(!mute.triggers.contains(&"mute".to_owned()));
        // Every trigger taken: the routine is left out.
        let taken: HashSet<String> = ["next track", "next song", "skip this song", "skip song"]
            .iter()
            .map(|t| norm(t))
            .collect();
        let rs = system_routines(&taken, &HashSet::new(), &HashSet::new());
        assert!(rs.iter().all(|r| r.id.as_str() != "media.next"));
        // A hand-written routine with the id wins.
        let ids = HashSet::from([RoutineId::from("system.mute")]);
        let rs = system_routines(&HashSet::new(), &ids, &HashSet::new());
        assert!(rs.iter().all(|r| r.id.as_str() != "system.mute"));
        assert_eq!(rs.len(), 8);
    }
}
