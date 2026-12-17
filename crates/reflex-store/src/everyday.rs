//! Everyday commands that are not tied to one hand-mapped app.
//!
//! Two kinds, both generated in memory at every load like the open and
//! quit routines (nothing is stored):
//!
//! - [`everyday_routines`]: "switch back" ([`SWITCH_BACK_ID`]), a web
//!   search in the default browser ([`WEB_SEARCH_ID`]), and the front
//!   app's editing keys (paste, paste as plain text, select all, undo,
//!   redo; shadow, see `EDIT_KEYS`). They have no
//!   `valid_for`: the executor targets the frontmost app, and a URL goes to
//!   its scheme's default handler.
//! - [`system_routines`]: volume up and down, mute, unmute, play/pause,
//!   next and previous track (active), lock screen and the screenshot
//!   toolbar (shadow). Each is one `call` step (`system.*` and `media.*`,
//!   carried out by `reflex_act::system`), because a key press goes to one
//!   app's process and cannot reach the system. No `valid_for`. A menu
//!   command of the same words is kept beside them: the matcher ranks the
//!   front app's own routine first (see [`system_routines`]).
//! - [`direct_routines`] (plan v2, section 9.4): the window commands of
//!   the frontmost app (minimize, restore, full screen, exit full screen,
//!   close window, hide) and the system commands that need a newer call
//!   (sleep, dark mode, Spotlight, Mission Control, show desktop,
//!   brightness, selection screenshot, empty trash, log out, restart, shut
//!   down). One `call`
//!   each from the `DIRECT` table, no `valid_for`: they exist without a
//!   menu scan and target whatever app is in front. No keyboard fallback:
//!   which item the frontmost app binds a chord to is not known at load,
//!   and a key press cannot reach the system.
//! - [`standard_window_routines`]: hide, minimize, full screen, close
//!   window or tab, new window, new tab, for an app whose menus were
//!   scanned. They are menu routines (id `menu.<bundle>.standard.<name>`,
//!   `valid_for` the bundle id), so they take the menu routines' frontmost
//!   behaviour: a bare trigger matches only while their app is in front,
//!   the app is brought forward first, and the command step asks on first
//!   use. A command with a direct call (hide, minimize, full screen, close
//!   window) runs it first and keeps its shortcut as the second route,
//!   only when the scan proves the shortcut is that command. A scanned
//!   item always wins: a command is left out when the scan has its
//!   trigger, and loses its keyboard route (or, with no direct call, is
//!   left out) when the scan has its shortcut for another command.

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
    "back to the last app",
    "switch to the last app",
];

/// The everyday routines: [`SWITCH_BACK_ID`] and [`WEB_SEARCH_ID`],
/// `active`, reversible, source `app_map`, no `valid_for`. A trigger that
/// `taken` holds (normalized) is dropped, and a routine whose id `ids`
/// holds or that has no trigger left is left out: hand-written routines win.
pub fn everyday_routines(taken: &HashSet<String>, ids: &HashSet<RoutineId>) -> Vec<Routine> {
    [switch_back(), web_search()]
        .into_iter()
        .chain(EDIT_KEYS.iter().map(edit_key))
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

/// One editing command of the front app, by its standard chord.
struct EditKey {
    id: &'static str,
    chord: &'static str,
    triggers: &'static [&'static str],
    negatives: &'static [&'static str],
}

/// The front app's editing commands that are a key press: Apple's "Mac
/// keyboard shortcuts" (support.apple.com/en-us/102650): Command-V paste,
/// Option-Shift-Command-V Paste and Match Style, Command-A select all,
/// Command-Z undo, Shift-Command-Z redo. Copy and cut are calls in `DIRECT`
/// (checked by the pasteboard's change count).
///
/// Each is one `press`, `always`, with no `valid_for`: the executor targets
/// the frontmost app, reads its tree, and the gate judges the press with
/// the focused element in view (a paste into a password field asks). No
/// check can say the press worked (the grammar has no "changed since
/// before" and the clipboard is never read), so all are `shadow`. Bare
/// "undo" and "undo that" are Reflex's own request (undo a correction),
/// never a trigger here.
const EDIT_KEYS: &[EditKey] = &[
    EditKey {
        id: "edit.paste",
        chord: "cmd+v",
        triggers: &[
            "paste",
            "paste it",
            "paste here",
            "paste the clipboard",
            "paste from the clipboard",
        ],
        negatives: &["copy", "paste as plain text", "paste and match style"],
    },
    EditKey {
        id: "edit.paste_plain_text",
        chord: "cmd+alt+shift+v",
        triggers: &[
            "paste as plain text",
            "paste and match style",
            "paste without formatting",
            "paste plain text",
        ],
        negatives: &["copy as plain text", "copy the text style"],
    },
    EditKey {
        id: "edit.select_all",
        chord: "cmd+a",
        triggers: &[
            "select all",
            "select everything",
            "select all the text",
            "select all text",
        ],
        negatives: &["deselect all", "select none", "select the first item"],
    },
    EditKey {
        id: "edit.undo",
        chord: "cmd+z",
        triggers: &[
            "undo the last change",
            "undo my last change",
            "undo the last edit",
            "undo typing",
        ],
        negatives: &["undo that", "undo the correction", "redo the last change"],
    },
    EditKey {
        id: "edit.redo",
        chord: "cmd+shift+z",
        triggers: &[
            "redo",
            "redo that",
            "redo the last change",
            "redo my last change",
        ],
        negatives: &["undo the last change", "redo the correction"],
    },
];

/// The ids of the editing commands of [`everyday_routines`] that press a
/// key.
pub fn edit_key_ids() -> Vec<&'static str> {
    EDIT_KEYS.iter().map(|e| e.id).collect()
}

fn edit_key(e: &EditKey) -> Routine {
    Routine {
        id: RoutineId::from(e.id),
        triggers: strings(e.triggers),
        negatives: strings(e.negatives),
        opposites: Vec::new(),
        slots: BTreeMap::new(),
        goal: None,
        verb: Some("type".to_owned()),
        reversible: true,
        routes: vec![Route::Ui {
            steps: vec![Step::new(StepAction::Press(e.chord.to_owned())).always()],
        }],
        stats: Default::default(),
        valid_for: None,
        source: Source::AppMap,
        status: Status::Shadow,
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
            "make it louder",
            "raise the volume",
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
            "make it quieter",
            "lower the volume",
        ],
        negatives: &["volume up", "louder", "turn the volume up"],
        opposites: &["volume up"],
        verb: "pause",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.mute",
        triggers: &[
            "mute",
            "mute the sound",
            "mute the volume",
            "mute my mac",
            "mute the computer",
        ],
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
        triggers: &[
            "unmute",
            "unmute the sound",
            "unmute the volume",
            "unmute my mac",
            "turn the sound back on",
        ],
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
            "pause the song",
            "play the song",
            "resume the music",
        ],
        negatives: &[
            "play next",
            "play the next song",
            "pause notifications",
            "pause the download",
            "play the previous song",
            "skip to the next song",
        ],
        opposites: &[],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "media.next",
        triggers: &[
            "next track",
            "next song",
            "skip this song",
            "skip song",
            "play the next song",
            "skip to the next song",
        ],
        negatives: &["previous track", "next tab", "next page", "next window"],
        opposites: &["previous track"],
        verb: "play",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "media.previous",
        triggers: &[
            "previous track",
            "previous song",
            "go back a song",
            "play the previous song",
            "back to the previous song",
        ],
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
        triggers: &[
            "take a screenshot",
            "screenshot",
            "take a screen shot",
            "open the screenshot tool",
            "show the screenshot toolbar",
        ],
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

/// The most words a trigger of [`short_commands`] has.
pub const SHORT_COMMAND_WORDS: usize = 2;

/// The short spoken commands of the global routines (switch back, the
/// system and the direct routines), for the voice practice set: each
/// routine id with its triggers of one or two words and no slot, in table
/// order. Short commands are the hardest to recognize; every routine here
/// also has longer triggers.
pub fn short_commands() -> Vec<(String, Vec<String>)> {
    let short = |t: &str| !t.contains('{') && t.split_whitespace().count() <= SHORT_COMMAND_WORDS;
    std::iter::once((SWITCH_BACK_ID, SWITCH_BACK_TRIGGERS))
        .chain(SYSTEM.iter().chain(DIRECT).map(|s| (s.id, s.triggers)))
        .filter_map(|(id, triggers)| {
            let t: Vec<String> = triggers
                .iter()
                .filter(|t| short(t))
                .map(|t| (*t).to_owned())
                .collect();
            (!t.is_empty()).then(|| (id.to_owned(), t))
        })
        .collect()
}

/// The ids of the system routines, which are also their call names.
pub fn system_routine_ids() -> Vec<&'static str> {
    SYSTEM.iter().map(|s| s.id).collect()
}

/// The declared risk of putting the Mac to sleep: the session ends at
/// once and cannot be undone by voice, so the gate asks every time.
pub const SLEEP_RISK: &str = "sleep";

/// The declared risk of emptying the Trash: the files are gone for good,
/// so the gate asks every time. The executor's own label for the call.
pub const EMPTY_TRASH_RISK: &str = "erase";

/// The declared risk of logging out, restarting and shutting down: the
/// session ends and open work may be lost, so the gate asks every time.
/// The executor's own label for these calls.
pub const SESSION_RISK: &str = "system";

/// The commands with a direct route whose `call` handlers are newer than
/// [`SYSTEM`]'s. Every routine that uses one of these calls, the standard
/// window commands' direct route included, reads it from this table: to
/// ship without a call, delete its row and nothing else names it.
///
/// Window commands act on the frontmost app's focused window through
/// accessibility, `app.hide` hides the frontmost app. Active: the
/// reversible ones that lose nothing (minimize, restore, full screen, exit
/// full screen, hide, dark mode, Spotlight, Mission Control, show
/// desktop, brightness, copy, cut, show in Finder, the Downloads,
/// Documents, Desktop and home folders). The folder calls resolve the
/// user's folder when they run (no path is stored) and check that it
/// exists and that the Finder came forward. Copy and cut press the
/// front app's own chord and are checked by the pasteboard's change count
/// (its contents are never read); show in Finder reads the front window's
/// document and checks that the Finder came forward. Shadow: close window ([`CLOSE_RISK`], may drop
/// unsaved work), sleep ([`SLEEP_RISK`]), empty trash ([`EMPTY_TRASH_RISK`],
/// irreversible), log out, restart and shut down ([`SESSION_RISK`]) and
/// the selection screenshot (like the toolbar, never run). The toggles' triggers say "toggle": "turn on dark mode" cannot be
/// promised by a toggle, so it is a negative. No routine for
/// `window.raise`: raising the focused window of the front app changes
/// nothing, and naming a window needs a slot.
const DIRECT: &[System] = &[
    System {
        id: "window.minimize",
        triggers: &[
            "minimize",
            "minimize window",
            "minimize this window",
            "minimize the current window",
            "put this window in the dock",
            "minimise",
            "minimise window",
            "minimise this window",
        ],
        negatives: &[
            "maximize",
            "maximize window",
            "minimize all windows",
            "minimise all windows",
        ],
        opposites: &["restore window", "unminimize"],
        verb: "close",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.restore",
        triggers: &[
            "restore window",
            "unminimize",
            "unminimize window",
            "unminimise window",
            "bring the window back",
            "restore the minimized window",
        ],
        negatives: &[
            "restore from backup",
            "restore this version",
            "restore tabs",
        ],
        opposites: &["minimize", "minimize window"],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.full_screen",
        triggers: &[
            "full screen",
            "go full screen",
            "enter full screen",
            "make this window full screen",
        ],
        negatives: &["full screen screenshot", "screenshot the full screen"],
        opposites: &["exit full screen", "leave full screen"],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.exit_full_screen",
        triggers: &[
            "exit full screen",
            "leave full screen",
            "get out of full screen",
        ],
        negatives: &["exit the app", "exit full screen mode in the video"],
        opposites: &["full screen", "go full screen"],
        verb: "close",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.left_half",
        triggers: &[
            "move window to the left half",
            "left half of the screen",
            "window to the left half",
            "snap this window to the left",
        ],
        negatives: &["move window to the right half", "scroll left"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.right_half",
        triggers: &[
            "move window to the right half",
            "right half of the screen",
            "window to the right half",
            "snap this window to the right",
        ],
        negatives: &["move window to the left half", "scroll right"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.top_half",
        triggers: &[
            "move window to the top half",
            "top half of the screen",
            "window to the top half",
        ],
        negatives: &["move window to the bottom half", "scroll to the top"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.bottom_half",
        triggers: &[
            "move window to the bottom half",
            "bottom half of the screen",
            "window to the bottom half",
        ],
        negatives: &["move window to the top half", "scroll to the bottom"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.maximize",
        triggers: &[
            "maximize",
            "maximize window",
            "maximize this window",
            "maximise this window",
            "make the window fill the screen",
        ],
        negatives: &["minimize", "full screen", "minimize window"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.center",
        triggers: &[
            "center this window",
            "centre this window",
            "center the window on the screen",
        ],
        negatives: &["center the text", "align center"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.new_by_menu",
        triggers: &["new window", "open a new window"],
        negatives: &["close window", "new private window", "new incognito window"],
        opposites: &[],
        verb: "new",
        // Only the menu item titled "New Window", never a key: nothing else
        // can run. An app's own scanned item of the same words ranks first.
        risk: None,
        status: Status::Active,
    },
    System {
        id: "window.close",
        triggers: &["close window", "close this window"],
        negatives: &["close all windows", "close tab", "close the app"],
        opposites: &[],
        verb: "close",
        risk: Some(CLOSE_RISK),
        status: Status::Shadow,
    },
    System {
        id: "app.hide",
        triggers: &[
            "hide this",
            "hide this app",
            "hide window",
            "hide this window",
            "hide the current app",
            "hide this application",
        ],
        negatives: &[
            "show this",
            "hide sidebar",
            "hide the sidebar",
            "hide the dock",
            "hide others",
        ],
        opposites: &[],
        verb: "close",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.sleep",
        triggers: &[
            "go to sleep",
            "sleep the computer",
            "put the computer to sleep",
            "put my mac to sleep",
        ],
        negatives: &[
            "set a sleep timer",
            "turn off sleep",
            "open battery settings",
            "wake up",
        ],
        opposites: &[],
        verb: "close",
        risk: Some(SLEEP_RISK),
        status: Status::Shadow,
    },
    System {
        id: "system.dark_mode_toggle",
        triggers: &["toggle dark mode", "toggle light mode", "switch dark mode"],
        negatives: &[
            "turn on dark mode",
            "turn off dark mode",
            "open appearance settings",
        ],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.spotlight",
        triggers: &[
            "spotlight",
            "open spotlight",
            "spotlight search",
            "open spotlight search",
            "search with spotlight",
        ],
        negatives: &["close spotlight", "spotlight settings"],
        opposites: &[],
        verb: "open",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.mission_control",
        triggers: &[
            "mission control",
            "open mission control",
            "show mission control",
            "show all windows",
        ],
        negatives: &["close all windows", "show desktop"],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.show_desktop",
        triggers: &["show desktop", "show the desktop"],
        negatives: &[
            "open my desktop folder",
            "open desktop and dock settings",
            "show the desktop folder in finder",
        ],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.brightness_up",
        triggers: &[
            "brightness up",
            "brighter",
            "turn the brightness up",
            "turn up the brightness",
            "make the screen brighter",
            "raise the brightness",
        ],
        negatives: &["brightness down", "dimmer", "turn the brightness down"],
        opposites: &["brightness down"],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.brightness_down",
        triggers: &[
            "brightness down",
            "dimmer",
            "turn the brightness down",
            "turn down the brightness",
            "make the screen dimmer",
            "lower the brightness",
        ],
        negatives: &["brightness up", "brighter", "turn the brightness up"],
        opposites: &["brightness up"],
        verb: "close",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.screenshot_selection",
        triggers: &[
            "screenshot a selection",
            "screenshot selection",
            "take a screenshot of a selection",
            "capture a selection",
        ],
        negatives: &[
            "screenshot the whole screen",
            "copy the selection",
            "delete the selection",
        ],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Shadow,
    },
    System {
        id: "finder.empty_trash",
        triggers: &["empty the trash", "empty trash", "empty the bin"],
        negatives: &[
            "open the trash",
            "show the trash",
            "move to trash",
            "put back from the trash",
        ],
        opposites: &[],
        verb: "close",
        risk: Some(EMPTY_TRASH_RISK),
        status: Status::Shadow,
    },
    System {
        id: "finder.open_downloads",
        triggers: &[
            "open my downloads folder",
            "open downloads",
            "open my downloads",
            "open the downloads folder",
            "show downloads in finder",
            "go to downloads",
        ],
        negatives: &[
            "show my safari downloads",
            "open my documents folder",
            "delete my downloads",
            "pause the download",
        ],
        opposites: &[],
        verb: "open",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "finder.open_documents",
        triggers: &[
            "open documents",
            "open my documents",
            "open my documents folder",
            "open the documents folder",
            "show documents in finder",
            "go to documents",
        ],
        negatives: &[
            "open my downloads folder",
            "open my recent documents",
            "open a new document",
        ],
        opposites: &[],
        verb: "open",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "finder.open_desktop",
        triggers: &[
            "open my desktop folder",
            "open the desktop folder",
            "show the desktop folder in finder",
        ],
        negatives: &[
            "show the desktop",
            "change my desktop wallpaper",
            "open desktop and dock settings",
        ],
        opposites: &[],
        verb: "open",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "finder.open_home",
        triggers: &[
            "open my home folder",
            "open the home folder",
            "show my home folder in finder",
            "go to my home folder",
        ],
        negatives: &["open the home app", "open my documents folder"],
        opposites: &[],
        verb: "open",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "clipboard.copy",
        triggers: &[
            "copy",
            "copy this",
            "copy it",
            "copy the selected text",
            "copy to the clipboard",
        ],
        negatives: &["paste", "paste this", "copy the link address"],
        opposites: &[],
        verb: "type",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "clipboard.cut",
        triggers: &[
            "cut",
            "cut this",
            "cut it",
            "cut the selected text",
            "cut to the clipboard",
        ],
        negatives: &["copy", "paste", "cut the music", "cut the call"],
        opposites: &[],
        verb: "type",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "finder.reveal_document",
        triggers: &[
            "show in finder",
            "reveal in finder",
            "show this in finder",
            "show this file in finder",
            "reveal this file in finder",
        ],
        negatives: &[
            "open finder",
            "show the finder sidebar",
            "open my downloads folder",
        ],
        opposites: &[],
        verb: "show",
        risk: None,
        status: Status::Active,
    },
    System {
        id: "system.log_out",
        triggers: &["log out", "log me out", "log out of my mac"],
        negatives: &["log out of slack", "log out of this website", "log in"],
        opposites: &[],
        verb: "close",
        risk: Some(SESSION_RISK),
        status: Status::Shadow,
    },
    System {
        id: "system.restart",
        triggers: &[
            "restart the computer",
            "restart my mac",
            "reboot",
            "reboot the computer",
        ],
        negatives: &["restart the app", "restart the video", "restart slack"],
        opposites: &[],
        verb: "close",
        risk: Some(SESSION_RISK),
        status: Status::Shadow,
    },
    System {
        id: "system.shut_down",
        triggers: &[
            "shut down",
            "shut down the computer",
            "shut down my mac",
            "turn off the computer",
        ],
        negatives: &["shut down the app", "turn off the screen", "turn off wi-fi"],
        opposites: &[],
        verb: "close",
        risk: Some(SESSION_RISK),
        status: Status::Shadow,
    },
];

/// The call names [`direct_routines`] uses (the rows of `DIRECT`), for
/// a check against the calls the executor handles.
pub fn direct_call_names() -> Vec<&'static str> {
    DIRECT.iter().map(|s| s.id).collect()
}

/// True when `call` is a row of `DIRECT`.
fn direct_call(call: &str) -> Option<&'static str> {
    DIRECT.iter().map(|s| s.id).find(|id| *id == call)
}

/// The routines of the `DIRECT` table, built as [`system_routines`]
/// builds its own: one `call` step (the call name is the id), no
/// `valid_for` (the executor targets the frontmost app), no goal (no app
/// can be named for the frontmost one; the call reads its result back),
/// source `app_map`, the row's risk on the step and `reversible` only
/// without one.
///
/// A trigger a hand-written routine has (`taken`) is dropped; a menu
/// command of the same words is not: both are kept, and the matcher ranks
/// the front app's own routine first.
pub fn direct_routines(taken: &HashSet<String>, ids: &HashSet<RoutineId>) -> Vec<Routine> {
    call_routines(DIRECT, taken, ids)
}

/// The system routines: one `call` step each (the call name is the id), no
/// check (the call reads volume and mute back itself; media keys, the lock
/// and the toolbar have nothing to read), no goal, no `valid_for`, source
/// `app_map`.
///
/// A trigger is dropped when `taken` (hand-written triggers) holds it,
/// normalized; a routine whose id `ids` holds or that has no trigger left
/// is left out. A menu command of the same words ("Play" in a music app)
/// no longer takes the words: both are kept, and the matcher ranks the
/// front app's own routine above a system routine of the same words.
///
/// `_menu_triggers` is ignored. It stays so that callers of the earlier
/// signature build; drop it when they have moved.
pub fn system_routines(
    taken: &HashSet<String>,
    ids: &HashSet<RoutineId>,
    _menu_triggers: &HashSet<String>,
) -> Vec<Routine> {
    call_routines(SYSTEM, taken, ids)
}

/// One routine per row of `table`, for [`system_routines`] and
/// [`direct_routines`].
fn call_routines(
    table: &[System],
    taken: &HashSet<String>,
    ids: &HashSet<RoutineId>,
) -> Vec<Routine> {
    table
        .iter()
        .filter(|s| !ids.contains(&RoutineId::from(s.id)))
        .filter_map(|s| {
            let triggers: Vec<String> = s
                .triggers
                .iter()
                .filter(|t| !taken.contains(&norm(t)))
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
    /// The direct call of the command, run before the shortcut when
    /// `DIRECT` has a row for it.
    call: Option<&'static str>,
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
        call: Some("app.hide"),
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
        call: Some("window.minimize"),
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
        call: Some("window.full_screen"),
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
        call: Some("window.close"),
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
        call: None,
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
        call: None,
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
        call: None,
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
/// A command is left out when a scanned routine has one of its triggers
/// or its id. Its shortcut is unusable when a scanned routine has it under
/// a title without the command's words (that app uses the key for
/// something else), or when any scanned item, kept or left out, has it and
/// is not clearly the same command: then the command keeps only its direct
/// route, and a command without one is left out.
///
/// Each routine has up to two routes, each first launching the app
/// (checked `frontmost`, skipped when it is already in front): the direct
/// call of `DIRECT` (when the table has it), then the shortcut. The
/// command step is `always`, with the command's declared risk; goal and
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
        let call = s.call.and_then(direct_call);
        let keys = !(other_meaning || taken_elsewhere);
        if !keys && call.is_none() || scanned.iter().any(|r| r.id == id) {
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
        let command = |action: StepAction| {
            Step::new(action)
                .always()
                .with_risk(s.risk)
                .expecting(&goal)
        };
        let mut routes = Vec::new();
        if let Some(name) = call {
            routes.push(Route::Ui {
                steps: vec![
                    launch.clone(),
                    command(StepAction::Call {
                        name: name.to_owned(),
                        args: BTreeMap::new(),
                    }),
                ],
            });
        }
        if keys {
            routes.push(Route::Ui {
                steps: vec![launch, command(StepAction::Press(s.chord.to_owned()))],
            });
        }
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
            routes,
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
        // The direct call, then the shortcut: both ask.
        assert_eq!(risks, vec![CLOSE_RISK.to_owned(), CLOSE_RISK.to_owned()]);
        for r in &rs {
            let first: Vec<StepAction> =
                r.routes[0].steps().into_iter().map(|s| s.action).collect();
            let direct = ["hide", "minimize", "full_screen", "close_window"]
                .iter()
                .any(|s| r.id.as_str().ends_with(&format!(".{s}")));
            assert_eq!(r.routes.len(), if direct { 2 } else { 1 }, "{}", r.id);
            assert_eq!(first[0], StepAction::Launch("com.example.App".into()));
            assert_eq!(
                matches!(first[1], StepAction::Call { .. }),
                direct,
                "{}",
                r.id
            );
            let last = r.routes.last().unwrap().steps();
            assert!(matches!(last[1].action, StepAction::Press(_)), "{}", r.id);
        }
    }

    fn calls(r: &Routine) -> Vec<String> {
        r.routes
            .iter()
            .flat_map(Route::steps)
            .filter_map(|s| match s.action {
                StepAction::Call { name, .. } => Some(name),
                _ => None,
            })
            .collect()
    }

    fn presses(r: &Routine) -> Vec<String> {
        chords(r)
    }

    #[test]
    fn a_taken_shortcut_leaves_only_the_direct_route() {
        // Command-M is "Mute" and Command-W "Delete Window" (unsafe) here.
        let shortcuts = vec![
            ScannedShortcut {
                chord: "cmd+m".into(),
                same_as: standard_commands_of("mute", "cmd+m", ItemTrust::Title),
                skipped: None,
            },
            ScannedShortcut {
                chord: "cmd+w".into(),
                same_as: standard_commands_of("delete window", "cmd+w", ItemTrust::Never),
                skipped: Some("unsafe".into()),
            },
        ];
        let rs = standard_window_routines("x", &[], &[], Some(&shortcuts));
        // close_tab has no direct call and goes; close_window keeps its call.
        assert_eq!(
            ids(&rs),
            vec![
                "hide",
                "minimize",
                "full_screen",
                "close_window",
                "new_window",
                "new_tab"
            ]
        );
        for slug in ["minimize", "close_window"] {
            let r = rs.iter().find(|r| r.id.as_str().ends_with(slug)).unwrap();
            assert!(presses(r).is_empty(), "{slug}: {:?}", presses(r));
            assert_eq!(r.routes.len(), 1);
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
        }
        let close = rs.iter().find(|r| r.id.as_str().ends_with("close_window"));
        assert_eq!(calls(close.unwrap()), vec!["window.close"]);
        let hide = rs.iter().find(|r| r.id.as_str().ends_with("hide")).unwrap();
        assert_eq!(calls(hide), vec!["app.hide"]);
        assert_eq!(presses(hide), vec!["cmd+h"]);
    }

    fn direct() -> Vec<Routine> {
        direct_routines(&HashSet::new(), &HashSet::new())
    }

    fn find<'a>(rs: &'a [Routine], id: &str) -> &'a Routine {
        rs.iter().find(|r| r.id.as_str() == id).unwrap()
    }

    /// The routines whose step must always ask, with their label.
    const ASKS: &[(&str, &str)] = &[
        ("window.close", CLOSE_RISK),
        ("system.sleep", SLEEP_RISK),
        ("finder.empty_trash", EMPTY_TRASH_RISK),
        ("system.log_out", SESSION_RISK),
        ("system.restart", SESSION_RISK),
        ("system.shut_down", SESSION_RISK),
    ];

    #[test]
    fn direct_routines_are_one_global_call_each_and_the_risky_ones_ask() {
        let rs = direct();
        assert_eq!(rs.len(), DIRECT.len());
        assert_eq!(direct_call_names().len(), DIRECT.len());
        for r in &rs {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert!(r.valid_for.is_none(), "{}", r.id);
            assert_eq!(calls(r), vec![r.id.as_str().to_owned()]);
            assert!(presses(r).is_empty(), "{}", r.id);
            let steps: Vec<Step> = r.routes.iter().flat_map(Route::steps).collect();
            assert_eq!(steps.len(), 1);
            let asks = ASKS.iter().find(|(id, _)| *id == r.id.as_str());
            assert_eq!(steps[0].risk.as_deref(), asks.map(|(_, k)| *k), "{}", r.id);
            assert_eq!(r.reversible, asks.is_none(), "{}", r.id);
            // Never active with a risk; the selection screenshot never ran.
            let shadow = asks.is_some() || r.id.as_str() == "system.screenshot_selection";
            assert_eq!(r.status == Status::Shadow, shadow, "{}", r.id);
            assert!(!r.negatives.is_empty(), "{}", r.id);
            for t in &r.triggers {
                assert!(!r.negatives.contains(t), "{t}");
                assert!(t.split_whitespace().count() <= 6, "{t}");
            }
            for o in &r.opposites {
                let other = rs.iter().find(|x| x.triggers.contains(o)).unwrap();
                assert!(
                    other.opposites.iter().any(|b| r.triggers.contains(b)),
                    "{} <-> {}",
                    r.id,
                    other.id
                );
            }
        }
        // Every call the executor was asked for has a routine but
        // `window.raise`.
        for name in [
            "window.minimize",
            "window.restore",
            "window.full_screen",
            "window.exit_full_screen",
            "window.close",
            "app.hide",
            "system.sleep",
            "system.dark_mode_toggle",
            "system.mission_control",
            "system.show_desktop",
            "system.spotlight",
            "system.brightness_up",
            "system.brightness_down",
            "system.screenshot_selection",
            "finder.empty_trash",
            "system.log_out",
            "system.restart",
            "system.shut_down",
        ] {
            assert!(direct_call_names().contains(&name), "{name}");
        }
        // Left out on purpose.
        for name in ["system.do_not_disturb_toggle", "window.raise"] {
            assert!(!direct_call_names().contains(&name), "{name}");
        }
    }

    #[test]
    fn every_short_command_has_a_longer_trigger_and_is_listed() {
        let list = short_commands();
        let all: Vec<Routine> = direct()
            .into_iter()
            .chain(system(&[]))
            .chain(everyday_routines(&HashSet::new(), &HashSet::new()))
            .collect();
        for (id, short) in &list {
            let r = all.iter().find(|r| r.id.as_str() == id).unwrap();
            for t in short {
                assert!(r.triggers.contains(t), "{id}: {t}");
                assert!(t.split_whitespace().count() <= SHORT_COMMAND_WORDS);
            }
            // Something longer to say, three words or more.
            assert!(
                r.triggers.iter().any(|t| t.split_whitespace().count() >= 3),
                "{id}"
            );
        }
        let has = |id: &str, t: &str| {
            list.iter()
                .any(|(i, ts)| i == id && ts.iter().any(|x| x == t))
        };
        assert!(has("switch.back", "go back"));
        assert!(has("system.mute", "mute"));
        assert!(has("media.play_pause", "play"));
        assert!(has("window.minimize", "minimize"));
        assert!(!list.iter().any(|(i, _)| i == "web.search"));
        // The longer forms asked for.
        for (id, t) in [
            ("switch.back", "back to the last app"),
            ("system.mute", "mute my mac"),
            ("media.next", "skip this song"),
            ("app.hide", "hide this app"),
        ] {
            let r = all.iter().find(|r| r.id.as_str() == id).unwrap();
            assert!(r.triggers.iter().any(|x| x == t), "{id}: {t}");
        }
    }

    #[test]
    fn every_trigger_belongs_to_one_global_routine_only() {
        let all: Vec<Routine> = direct()
            .into_iter()
            .chain(system(&[]))
            .chain(everyday_routines(&HashSet::new(), &HashSet::new()))
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        for r in &all {
            for t in &r.triggers {
                assert!(seen.insert(norm(t)), "{t} twice");
            }
        }
        // A negative of one routine is never another's trigger it must
        // reach, except where the words truly differ in meaning.
        let rs = direct();
        let pairs = [
            ("system.dark_mode_toggle", "turn on dark mode"),
            ("system.show_desktop", "open desktop and dock settings"),
            ("finder.open_home", "open the home app"),
            ("system.sleep", "set a sleep timer"),
            ("finder.empty_trash", "open the trash"),
            ("window.minimize", "minimize all windows"),
            ("window.close", "close tab"),
            ("system.mission_control", "close all windows"),
            ("system.screenshot_selection", "copy the selection"),
            ("system.log_out", "log out of slack"),
            ("system.restart", "restart the app"),
            ("system.shut_down", "shut down the app"),
        ];
        for (id, negative) in pairs {
            let r = find(&rs, id);
            assert!(r.negatives.contains(&negative.to_owned()), "{id}");
            assert!(
                all.iter()
                    .all(|x| !x.triggers.contains(&negative.to_owned())),
                "{negative} is a trigger"
            );
        }
    }

    #[test]
    fn only_a_hand_written_routine_takes_the_words() {
        // A hand-written routine with the id, or every trigger: left out.
        let ids = HashSet::from([RoutineId::from("finder.empty_trash")]);
        let taken: HashSet<String> = ["show desktop", "show the desktop"]
            .iter()
            .map(|t| norm(t))
            .collect();
        let rs = direct_routines(&taken, &ids);
        assert!(rs.iter().all(|r| r.id.as_str() != "finder.empty_trash"));
        assert!(rs.iter().all(|r| r.id.as_str() != "system.show_desktop"));
        assert_eq!(rs.len(), DIRECT.len() - 2);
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
        // Minimize and close window keep their direct call only.
        assert_eq!(
            ids(&rs),
            vec![
                "hide",
                "minimize",
                "full_screen",
                "close_window",
                "new_window"
            ]
        );
        for r in &rs[..] {
            let taken = ["minimize", "close_window"]
                .iter()
                .any(|s| r.id.as_str().ends_with(s));
            assert_eq!(presses(r).is_empty(), taken, "{}", r.id);
        }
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
        assert_eq!(
            ids(&rs),
            vec!["hide", "minimize", "full_screen", "close_window", "new_tab"]
        );
        // Command-W is never pressed: close window keeps its call only.
        let close = rs.iter().find(|r| r.id.as_str().ends_with("close_window"));
        assert!(presses(close.unwrap()).is_empty());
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
        assert_eq!(all.len(), 2 + EDIT_KEYS.len());
        for r in &all {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert!(r.valid_for.is_none());
            assert!(r.opposites.is_empty());
            let edit = edit_key_ids().contains(&r.id.as_str());
            assert_eq!(r.status == Status::Shadow, edit, "{}", r.id);
        }
        let taken: HashSet<String> = SWITCH_BACK_TRIGGERS.iter().map(|t| norm(t)).collect();
        let left = everyday_routines(&taken, &HashSet::new());
        assert_eq!(ids(&left)[0], "search");
        assert_eq!(left.len(), 1 + EDIT_KEYS.len());
        let ids_taken = HashSet::from([RoutineId::from(WEB_SEARCH_ID)]);
        assert_eq!(
            ids(&everyday_routines(&HashSet::new(), &ids_taken))[0],
            "back"
        );
    }

    #[test]
    fn edit_keys_press_apples_chords_on_the_front_app_and_stay_shadow() {
        let all = everyday_routines(&HashSet::new(), &HashSet::new());
        let expect = [
            ("edit.paste", "cmd+v"),
            ("edit.paste_plain_text", "cmd+alt+shift+v"),
            ("edit.select_all", "cmd+a"),
            ("edit.undo", "cmd+z"),
            ("edit.redo", "cmd+shift+z"),
        ];
        assert_eq!(edit_key_ids().len(), expect.len());
        for (id, chord) in expect {
            let r = find(&all, id);
            assert_eq!(presses(r), vec![chord.to_owned()], "{id}");
            assert!(chord.parse::<KeyChord>().is_ok(), "{chord}");
            let steps: Vec<Step> = r.routes.iter().flat_map(Route::steps).collect();
            assert_eq!(steps.len(), 1);
            assert!(steps[0].always && steps[0].risk.is_none(), "{id}");
            assert!(r.reversible && r.goal.is_none() && r.valid_for.is_none());
            assert_eq!(r.status, Status::Shadow, "{id}");
            for t in &r.triggers {
                assert!(!r.negatives.contains(t), "{t}");
            }
        }
        // "undo" and "undo that" are Reflex's own request, never a trigger.
        for t in ["undo", "undo that", "undo it", "undo this"] {
            assert!(
                all.iter().all(|r| !r.triggers.iter().any(|x| x == t)),
                "{t}"
            );
        }
        // Copy and cut are checked calls, not presses: they are in `DIRECT`.
        for id in [
            "clipboard.copy",
            "clipboard.cut",
            "finder.reveal_document",
            "finder.open_downloads",
            "finder.open_documents",
            "finder.open_desktop",
            "finder.open_home",
        ] {
            let r = find(&direct(), id).clone();
            assert_eq!(calls(&r), vec![id.to_owned()]);
            assert_eq!(r.status, Status::Active, "{id}");
            assert!(r.reversible, "{id}");
        }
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

    fn triggers_of(rs: &[Routine]) -> Vec<(String, Vec<String>)> {
        rs.iter()
            .map(|r| (r.id.to_string(), r.triggers.clone()))
            .collect()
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
    fn a_menu_command_keeps_the_words_and_a_hand_written_trigger_takes_them() {
        // An app's scanned "Play" and "Mute": the system routines keep the
        // words; the matcher ranks the front app's own command first.
        assert_eq!(
            triggers_of(&system(&["Play", "mute"])),
            triggers_of(&system(&[]))
        );
        let play = find(&system(&["Play"]), "media.play_pause").clone();
        assert!(play.triggers.contains(&"play".to_owned()));
        // Every trigger taken: the routine is left out.
        let taken: HashSet<String> = SYSTEM
            .iter()
            .find(|s| s.id == "media.next")
            .unwrap()
            .triggers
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
