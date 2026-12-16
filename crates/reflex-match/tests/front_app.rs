//! Plan v2, section 7.4: the frontmost app's routes are the specific ones.
//!
//! - A system route and a routine of the frontmost app (hand-written or
//!   generated from its menu) with the same words: the frontmost app's
//!   routine wins, unless the request names another app. With no app in
//!   front, or a front app without such a command, the system route wins.
//! - A request may name the app instead: `<app> <command>`, `<command>
//!   in <app>`, by any name, typo or sound-alike of it, on the final only.
//! - App-level navigation (one link, no slot: a System Settings pane) is
//!   global.
mod common;

use common::*;
use reflex_match::{Decision, Frames, MatchConfig, Matcher, Stage, StaticCandidates};
use reflex_store::{SqliteStore, Startup};
use reflex_types::{AppId, MenuItem, Routine, Status, Store};
use std::sync::Arc;

const MUSIC: &str = "com.apple.Music";
const NOTES: &str = "com.apple.Notes";
const BRAVE: &str = "com.brave.Browser";

/// Routines from catalog JSON (the shape of `data/routines.json`).
fn routines(json: &str) -> Vec<Routine> {
    reflex_match::bench::parse_routines(&format!(r#"{{"note": "", "routines": [{json}]}}"#))
        .expect("routines")
}

/// A system media key and a system minimize, both with the bare words.
fn system_routes() -> Vec<Routine> {
    routines(
        r#"
        {"id": "test.system_play", "triggers": ["play", "pause"], "negatives": [],
         "opposites": [], "slots": {}, "reversible": true,
         "routes": [{"via": "api", "call": "media.play_pause"}],
         "source": "app_map", "status": "active", "verb": "play"},
        {"id": "test.system_minimize", "triggers": ["minimize", "minimize window"],
         "negatives": [], "opposites": [], "slots": {}, "reversible": true,
         "routes": [{"via": "api", "call": "window.minimize"}],
         "source": "app_map", "status": "active", "verb": "close",
         "valid_for": {"app": "system"}}
        "#,
    )
}

/// Music with a scanned menu ("Controls > Play", "Window > Minimize"),
/// Brave scanned without either, Notes not scanned; plus `extra`.
fn matcher(extra: Vec<Routine>) -> Matcher {
    let apps = vec![
        app("Music", MUSIC),
        app("Brave Browser", BRAVE),
        app("Notes", NOTES),
    ];
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: apps.clone(),
            verbose: false,
        })
        .expect("load");
    let item = |path: &[&str], key: &str| MenuItem {
        path: path.iter().map(|p| (*p).to_owned()).collect(),
        shortcut: Some(key.to_owned()),
        enabled: true,
    };
    let music = [
        item(&["Controls", "Play"], "space"),
        item(&["Window", "Minimize"], "cmd+m"),
    ];
    let brave = [item(&["File", "New Tab"], "cmd+t")];
    for (a, items) in [(&apps[0], &music[..]), (&apps[1], &brave[..])] {
        let scan = reflex_store::menu_routines_with_skipped(a, items);
        store
            .add_menu_scan(&a.bundle_id, "1", &scan)
            .expect("menus");
    }
    // Every routine of the store that is no system route of these words,
    // so the test owns the system side.
    let mut all: Vec<Routine> = store
        .all_routines(None)
        .expect("routines")
        .into_iter()
        .filter(|r| {
            r.valid_for
                .as_ref()
                .is_some_and(|v| v.app.as_str() != "system")
                || !r
                    .triggers
                    .iter()
                    .any(|t| ["play", "pause", "minimize", "minimize window"].contains(&t.as_str()))
        })
        .map(|mut r| {
            // The menu routines are tried here as if proven.
            if r.id.as_str().starts_with("menu.com.apple.music.") {
                r.status = Status::Active;
            }
            r
        })
        .collect();
    all.extend(extra);
    let cands = StaticCandidates(
        apps.iter()
            .map(|a| reflex_match::CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    Matcher::build(
        all,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher")
}

/// The menu routine of Music whose trigger is `words`.
fn music_menu(m: &Matcher, words: &str) -> String {
    m.tier1()
        .routines()
        .find(|r| {
            r.id.as_str().starts_with("menu.com.apple.music.")
                && r.triggers.iter().any(|t| t == words)
        })
        .unwrap_or_else(|| panic!("no Music menu routine {words:?}"))
        .id
        .to_string()
}

fn say(m: &mut Matcher, front: Option<&str>, text: &str) -> Vec<Decision> {
    m.set_frontmost_app(front.map(AppId::from));
    feed(m, &utterance(text))
}

/// Nothing fires before the final, and nothing before it names a menu
/// routine.
fn quiet_before_final(ds: &[Decision], what: &str) {
    for d in ds.iter().filter(|d| d.stage != Stage::Final) {
        assert!(
            !d.fires()
                && !d
                    .routine
                    .as_ref()
                    .is_some_and(|r| r.as_str().starts_with("menu.")),
            "{what}: {d:#?}"
        );
    }
}

#[test]
fn the_front_apps_command_beats_a_system_route_of_the_same_words() {
    let mut m = matcher(system_routes());
    for (words, system) in [
        ("play", "test.system_play"),
        ("minimize", "test.system_minimize"),
    ] {
        let menu = music_menu(&m, words);
        // Music in front: its own command, on the final only.
        let ds = say(&mut m, Some(MUSIC), words);
        assert_eq!(fired(&ds), [menu.as_str()], "{words}");
        quiet_before_final(&ds, words);
        // Another app in front, without that command: the system route.
        let ds = say(&mut m, Some(NOTES), words);
        assert_eq!(fired(&ds), [system], "{words} with Notes");
        // No app in front: the system route.
        let ds = say(&mut m, None, words);
        assert_eq!(fired(&ds), [system], "{words} with nothing in front");
    }
    // Brave in front: Music's menu is no candidate, the system route runs.
    let ds = say(&mut m, Some(BRAVE), "play");
    assert_eq!(fired(&ds), ["test.system_play"], "{ds:#?}");
    // Music in front but without a "Pause" item: the system route.
    let ds = say(&mut m, Some(MUSIC), "pause");
    assert_eq!(fired(&ds), ["test.system_play"], "{ds:#?}");
}

#[test]
fn a_hand_written_routine_of_the_front_app_beats_its_menu_and_the_system() {
    let mine = routines(
        r#"
        {"id": "test.music_play", "triggers": ["play"], "negatives": [],
         "opposites": [], "slots": {}, "reversible": true,
         "routes": [{"via": "api", "call": "music.play"}],
         "source": "app_map", "status": "active", "verb": "play",
         "valid_for": {"app": "com.apple.Music"}}
        "#,
    );
    let mut extra = system_routes();
    extra.extend(mine);
    let mut m = matcher(extra);
    assert_eq!(
        fired(&say(&mut m, Some(MUSIC), "play")),
        ["test.music_play"]
    );
    assert_eq!(
        fired(&say(&mut m, Some(NOTES), "play")),
        ["test.system_play"]
    );
}

/// With the store's own window routines (a global minimize and the
/// app's scanned or standard one), a scanned app in front gets its own.
#[test]
fn minimize_with_a_scanned_app_in_front_is_that_apps() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let apps = vec![app("Music", MUSIC), app("Notes", NOTES)];
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: apps.clone(),
            verbose: false,
        })
        .expect("load");
    let items = [MenuItem {
        path: vec!["Window".into(), "Minimize".into()],
        shortcut: Some("cmd+m".into()),
        enabled: true,
    }];
    let scan = reflex_store::menu_routines_with_skipped(&apps[0], &items);
    store.add_menu_scan(MUSIC, "1", &scan).expect("menus");
    let mut all = store.all_routines(None).expect("routines");
    for r in &mut all {
        if r.id.as_str().starts_with("menu.com.apple.music.") {
            r.status = Status::Active;
        }
    }
    let cands = StaticCandidates(
        apps.iter()
            .map(|a| reflex_match::CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    let mut m = Matcher::build(
        all,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher");
    let ds = say(&mut m, Some(MUSIC), "minimize");
    let got = fired(&ds);
    assert_eq!(got.len(), 1, "{ds:#?}");
    assert!(got[0].starts_with("menu.com.apple.music."), "{got:?}");
    quiet_before_final(&ds, "minimize");
    // Whatever the store ships for other apps, Music's is never run for
    // them.
    let ds = say(&mut m, Some(NOTES), "minimize");
    assert!(
        !fired(&ds)
            .iter()
            .any(|r| r.starts_with("menu.com.apple.music.")),
        "{ds:#?}"
    );
}

#[test]
fn partials_commit_nothing_new() {
    let mut m = matcher(system_routes());
    // Music in front: the system play is held back for the final.
    m.set_frontmost_app(Some(MUSIC.into()));
    let ds = feed(&mut m, &[partial("play", T0), eou(T0 + 60)]);
    assert!(ds.iter().all(|d| !d.fires()), "{ds:#?}");
    // Nothing in front: committed at the end of the utterance as before.
    let mut m = matcher(system_routes());
    let ds = feed(&mut m, &[partial("play", T0), eou(T0 + 60)]);
    assert_eq!(fired(&ds), ["test.system_play"]);
}

fn calendar() -> Matcher {
    with_apps(&[
        ("Calendar", "com.apple.iCal"),
        ("Brave Browser", BRAVE),
        ("Notes", NOTES),
    ])
}

#[test]
fn naming_the_app_reaches_its_command_from_anywhere() {
    let mut m = calendar();
    let week = "calendar.view_week";
    for front in [None, Some(BRAVE)] {
        for text in [
            "calendar week view",
            "week view in calendar",
            "week view on calendar",
            "week view calendar",
            "week view in the calendar",
            "calender week view",
            "week view in calender",
        ] {
            assert_eq!(fired(&say(&mut m, front, text)), [week], "{front:?} {text}");
        }
        // Without the app: nothing.
        assert!(fired(&say(&mut m, front, "week view")).is_empty());
    }
    // The bench catalog: commands whose triggers do not name their app.
    let mut m = tier1_only();
    for (text, want) in [
        ("new tab in safari", "safari.new_tab"),
        ("safari new tab", "safari.new_tab"),
        ("next song on music", "music.next"),
        ("zoom mute my mic", "zoom.mute_mic"),
    ] {
        assert_eq!(fired(&say(&mut m, None, text)), [want], "{text}");
    }
    // An irreversible routine never loses an app qualifier.
    assert!(fired(&say(&mut m, None, "dm jack smith on slack")).is_empty());
}

#[test]
fn an_app_named_by_sound_shows_the_correction() {
    let mut m = tier1_only();
    let ds = say(&mut m, None, "next song in muse ick");
    let d = ds.iter().find(|d| d.fires()).expect("fires");
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "music.next");
    assert_eq!(d.stage, Stage::Final);
    let c = d.correction.as_ref().expect("correction shown");
    assert_eq!(c.text, "next song in Music");
    // Never on a partial or the end of the utterance.
    quiet_before_final(&ds, "muse ick");
    // A typo of the name is matched as names are elsewhere.
    assert_eq!(
        fired(&say(&mut m, None, "new tab in safary")),
        ["safari.new_tab"]
    );
    // A negation or correction word: nothing.
    for text in ["no next song in muse ick", "don't open a new tab in safari"] {
        assert!(fired(&say(&mut m, None, text)).is_empty(), "{text}");
    }
}

/// A synthetic voice heard "in" as "and": the view command runs, not the
/// mere opening of the app.
#[test]
fn a_command_and_its_app_name_run_the_command_not_the_app() {
    let mut m = calendar();
    for front in [None, Some(BRAVE)] {
        for text in [
            "week view and calendar",
            "week view and open calendar",
            "open calendar and week view",
        ] {
            assert_eq!(
                fired(&say(&mut m, front, text)),
                ["calendar.view_week"],
                "{front:?} {text}"
            );
        }
    }
    // The app alone still opens it.
    assert_eq!(
        fired(&say(&mut m, None, "open calendar")),
        ["calendar.open"]
    );
}

#[test]
fn a_settings_pane_opens_from_any_app_but_a_link_with_a_slot_stays_scoped() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let apps = vec![
        app("System Settings", "com.apple.systempreferences"),
        app("Brave Browser", BRAVE),
    ];
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: apps.clone(),
            verbose: false,
        })
        .expect("load");
    // The pane routines ship active (plan v2, 9.4).
    let all = store.all_routines(None).expect("routines");
    let cands = StaticCandidates(
        apps.iter()
            .map(|a| reflex_match::CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    let mut m = Matcher::build(
        all,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher");
    for front in [Some(BRAVE), None] {
        assert_eq!(
            fired(&say(&mut m, front, "open sound settings")),
            ["system_settings.sound"],
            "{front:?}"
        );
    }
    // The bench's Slack DM opens a link too, but takes a slot: scoped.
    let m = tier1_only();
    let words: Vec<String> = ["dm", "john"].iter().map(|w| (*w).to_owned()).collect();
    assert!(!m
        .tier1()
        .in_scope(&reflex_types::RoutineId::from("slack.dm"), &words));
    assert!(m
        .tier1()
        .in_scope(&reflex_types::RoutineId::from("slack.dm"), &{
            let mut w = words.clone();
            w.push("slack".into());
            w
        }));
}

/// The System Settings panes shipped as system routes, with the triggers
/// each must answer (plan v2, 9.4).
const PANES: &[(&str, &[&str])] = &[
    (
        "wifi",
        &[
            "open wifi settings",
            "wifi settings",
            "open wi-fi settings",
            "open settings for wifi",
        ],
    ),
    (
        "bluetooth",
        &[
            "open bluetooth settings",
            "bluetooth settings",
            "open settings for bluetooth",
        ],
    ),
    (
        "network",
        &[
            "open network settings",
            "network settings",
            "open settings for network",
        ],
    ),
    (
        "sound",
        &[
            "open sound settings",
            "sound settings",
            "open settings for sound",
        ],
    ),
    (
        "displays",
        &[
            "open display settings",
            "display settings",
            "open settings for displays",
        ],
    ),
    (
        "notifications",
        &[
            "open notification settings",
            "notification settings",
            "open settings for notifications",
        ],
    ),
    (
        "focus",
        &[
            "open focus settings",
            "focus settings",
            "do not disturb",
            "open do not disturb settings",
        ],
    ),
    (
        "battery",
        &[
            "open battery settings",
            "battery settings",
            "open settings for battery",
        ],
    ),
    (
        "keyboard",
        &[
            "open keyboard settings",
            "keyboard settings",
            "open settings for keyboard",
        ],
    ),
    (
        "trackpad",
        &[
            "open trackpad settings",
            "trackpad settings",
            "open settings for trackpad",
        ],
    ),
    (
        "appearance",
        &[
            "open appearance settings",
            "appearance settings",
            "open settings for appearance",
        ],
    ),
    (
        "privacy_security",
        &[
            "open privacy and security settings",
            "privacy settings",
            "open settings for privacy and security",
        ],
    ),
    (
        "general",
        &[
            "open general settings",
            "general settings",
            "open settings for general",
        ],
    ),
    (
        "accessibility",
        &[
            "open accessibility settings",
            "accessibility settings",
            "open settings for accessibility",
        ],
    ),
];

#[test]
fn every_settings_pane_opens_by_its_triggers_from_any_app_and_nothing_else_does() {
    let mut m = with_apps(&[
        ("System Settings", "com.apple.systempreferences"),
        ("Brave Browser", BRAVE),
        ("Notes", NOTES),
    ]);
    for (pane, triggers) in PANES {
        let id = format!("system_settings.{pane}");
        let r = m.tier1().routine(&id.as_str().into()).expect("loaded");
        assert_eq!(r.status, Status::Active, "{id}");
        for text in *triggers {
            for front in [Some(BRAVE), Some(NOTES), None] {
                assert_eq!(
                    fired(&say(&mut m, front, text)),
                    [id.as_str()],
                    "{text:?} with {front:?} in front"
                );
            }
        }
    }
    // Asking to change a setting opens nothing: a pane is not the switch.
    for text in [
        "turn on do not disturb",
        "turn off do not disturb",
        "turn off wi-fi",
        "turn on bluetooth",
    ] {
        let ds = say(&mut m, Some(BRAVE), text);
        assert!(
            !fired(&ds).iter().any(|f| f.starts_with("system_settings.")),
            "{text}: {:?}",
            fired(&ds)
        );
    }
}
