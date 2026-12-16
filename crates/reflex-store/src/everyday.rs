//! Everyday commands that are not tied to one hand-mapped app.
//!
//! Two kinds, both generated in memory at every load like the open and
//! quit routines (nothing is stored):
//!
//! - [`everyday_routines`]: "switch back" ([`SWITCH_BACK_ID`]) and a web
//!   search in the default browser ([`WEB_SEARCH_ID`]). They have no
//!   `valid_for`: the executor targets the frontmost app, and a URL goes to
//!   its scheme's default handler.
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

/// The standard window routines of one app whose menus were scanned:
/// `bundle` its bundle id, `names` its spoken names (for the negatives
/// "close <name>" and "quit <name>"), `scanned` its stored menu routines.
///
/// A command is left out when a scanned routine has one of its triggers,
/// its id, or its shortcut under a title without the command's words (that
/// app uses the key for something else). Each routine: launch the app
/// (checked `frontmost`, skipped when it is already in front), then press
/// the shortcut, `always`, with the command's declared risk; goal and
/// check `frontmost("<bundle>")`, or `!frontmost` for hide. Not reversible
/// (a step declares a risk), source `app_map`, `valid_for` the bundle.
pub fn standard_window_routines(
    bundle: &str,
    names: &[String],
    scanned: &[Routine],
) -> Vec<Routine> {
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
        if other_meaning || scanned.iter().any(|r| r.id == id) {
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
        let mut r = standard_window_routines("com.example.app", &[], &[])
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
        let rs = standard_window_routines("com.example.App", &["app".into()], &[]);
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
        let rs = standard_window_routines("x", &[], &scanned);
        assert_eq!(ids(&rs), vec!["hide", "full_screen", "new_window"]);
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
}
