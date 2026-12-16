//! Routines generated from an app's menu bar.

use reflex_store::{
    menu_routines, menu_routines_with_skipped, InstalledApp, MenuSkip, SqliteStore, Startup,
    MENU_TITLE_ONLY_WORDS, MENU_UNSAFE_WORDS,
};
use reflex_types::{MenuItem, Predicate, Routine, RoutineId, Status, StepAction, Store};
use std::path::PathBuf;

fn notes() -> InstalledApp {
    InstalledApp {
        name: "Example Notes".into(),
        bundle_id: "com.example.Notes".into(),
        path: PathBuf::from("Example Notes.app"),
    }
}

fn item(path: &[&str], shortcut: Option<&str>) -> MenuItem {
    MenuItem {
        path: path.iter().map(|s| (*s).to_owned()).collect(),
        shortcut: shortcut.map(str::to_owned),
        enabled: true,
    }
}

fn menu() -> Vec<MenuItem> {
    let mut undo = item(&["Edit", "Undo"], Some("cmd+z"));
    undo.enabled = false; // a stale snapshot: still generated
    vec![
        item(&["File"], None),
        item(&["File", "New Note"], Some("cmd+n")),
        item(&["View", "Show Sidebar"], Some("cmd+ctrl+s")),
        item(&["Edit", "Find…"], Some("cmd+f")),
        item(&["View", "Find…"], None),
        item(&["View", "Enter Full Screen..."], None),
        undo,
        item(&["File", "Delete Note"], Some("cmd+delete")),
        item(&["File", "Share", "Mail"], None),
        item(&["File", "Print…"], Some("cmd+p")),
        item(&["Example Notes", "Quit Example Notes"], Some("cmd+q")),
        item(&["View", "Close Window"], Some("cmd+shift+w")),
        item(&["View", "Minimize"], Some("cmd+q")),
        item(&["Apple", "Sleep"], None),
        item(&["File", "Open Recent", "Diary.txt"], None),
    ]
}

fn by_id<'a>(rs: &'a [Routine], id: &str) -> &'a Routine {
    rs.iter().find(|r| r.id.as_str() == id).unwrap_or_else(|| {
        panic!(
            "{id} not in {:?}",
            rs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>()
        )
    })
}

fn skip_of(m: &reflex_store::MenuRoutines, title: &str) -> MenuSkip {
    m.skipped
        .iter()
        .find(|(p, _)| p.last().map(String::as_str) == Some(title))
        .unwrap_or_else(|| panic!("{title} not skipped"))
        .1
        .clone()
}

#[test]
fn a_menu_becomes_routines_shortcut_route_first() {
    let m = menu_routines_with_skipped(&notes(), &menu());
    let rs = &m.routines;
    let new = by_id(rs, "menu.com.example.notes.file.new_note");
    assert_eq!(new.triggers, ["new note"]);
    assert_eq!(new.verb.as_deref(), Some("new"));
    // Asked before first use: every command step declares risk "menu";
    // validation then needs `reversible: false`.
    assert!(!new.reversible);
    assert_eq!(new.status, Status::Active);
    assert!(
        new.validate().iter().all(|i| !i.fatal),
        "{:?}",
        new.validate()
    );
    let goal = Predicate::Frontmost(reflex_types::AppId::from("com.example.Notes"));
    assert_eq!(new.goal_predicate().unwrap().unwrap(), goal);
    // Route 0: bring the app forward (skipped when it is), press the chord.
    let r0 = new.routes[0].steps();
    assert_eq!(r0[0].action, StepAction::Launch("com.example.Notes".into()));
    assert!(!r0[0].always);
    assert_eq!(r0[1].action, StepAction::Press("cmd+n".into()));
    assert!(r0[1].always);
    assert_eq!(r0[0].risk, None);
    assert_eq!(r0[1].risk.as_deref(), Some(reflex_store::MENU_RISK));
    assert_eq!(new.routes[1].steps()[1].risk.as_deref(), Some("menu"));
    assert_eq!(r0[1].predicate().unwrap().unwrap(), goal);
    // Route 1: the menu item by role and exact title.
    match &new.routes[1].steps()[1].action {
        StepAction::AxPress(s) => {
            assert_eq!(s.role.as_deref(), Some("MenuItem"));
            assert_eq!(s.title.as_deref(), Some("New Note"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        by_id(rs, "menu.com.example.notes.view.show_sidebar")
            .verb
            .as_deref(),
        Some("show")
    );
    assert_eq!(
        by_id(rs, "menu.com.example.notes.view.show_sidebar").triggers,
        ["show sidebar"]
    );
    // No shortcut: the menu-item route only. Ellipsis and dots stripped.
    let full = by_id(rs, "menu.com.example.notes.view.enter_full_screen");
    assert_eq!(full.triggers, ["enter full screen"]);
    assert_eq!(full.routes.len(), 1);
    assert!(matches!(
        full.routes[0].steps()[1].action,
        StepAction::AxPress(_)
    ));
    // Disabled when read: generated all the same.
    assert_eq!(
        by_id(rs, "menu.com.example.notes.edit.undo").triggers,
        ["undo"]
    );
}

#[test]
fn colliding_titles_are_named_by_their_menu() {
    let m = menu_routines_with_skipped(&notes(), &menu());
    // "Find…" twice: "edit find" keeps its shortcut route; the other has no
    // shortcut and its title is not unique, so it is left out.
    let find = by_id(&m.routines, "menu.com.example.notes.edit.find");
    assert_eq!(find.triggers, ["edit find"]);
    assert_eq!(find.routes.len(), 1, "no press-by-title on a shared title");
    assert_eq!(skip_of(&m, "Find…").clone(), MenuSkip::AmbiguousTitle);
    assert!(!m
        .routines
        .iter()
        .any(|r| r.triggers.iter().any(|t| t == "find")));
}

#[test]
fn slugs_are_stable() {
    let a: Vec<String> = menu_routines(&notes(), &menu())
        .iter()
        .map(|r| r.id.to_string())
        .collect();
    let mut shuffled = menu();
    shuffled.reverse();
    let mut b: Vec<String> = menu_routines(&notes(), &shuffled)
        .iter()
        .map(|r| r.id.to_string())
        .collect();
    let mut a_sorted = a.clone();
    a_sorted.sort();
    b.sort();
    assert_eq!(a_sorted, b);
    assert!(a.contains(&"menu.com.example.notes.view.show_sidebar".to_owned()));
}

#[test]
fn unsafe_items_are_never_generated() {
    let m = menu_routines_with_skipped(&notes(), &menu());
    assert!(matches!(
        skip_of(&m, "Delete Note"),
        MenuSkip::Unsafe {
            category: "destroy",
            word: "delete"
        }
    ));
    assert!(matches!(
        skip_of(&m, "Mail"),
        MenuSkip::Unsafe {
            category: "send",
            word: "share"
        }
    ));
    assert!(matches!(
        skip_of(&m, "Print…"),
        MenuSkip::Unsafe {
            category: "leave_machine",
            ..
        }
    ));
    assert!(matches!(
        skip_of(&m, "Quit Example Notes"),
        MenuSkip::Unsafe {
            category: "session",
            ..
        }
    ));
    assert_eq!(skip_of(&m, "Close Window"), MenuSkip::ReservedShortcut);
    assert_eq!(skip_of(&m, "Minimize"), MenuSkip::ReservedShortcut);
    assert_eq!(skip_of(&m, "Sleep"), MenuSkip::SystemMenu);
    assert_eq!(skip_of(&m, "Diary.txt"), MenuSkip::PrivateSubmenu);
    assert_eq!(skip_of(&m, "File"), MenuSkip::NoTitle);
    assert_eq!(
        m.routines.len(),
        5,
        "{:?}",
        m.routines.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
}

#[test]
fn every_unsafe_word_in_every_category_is_filtered() {
    for (category, list) in MENU_UNSAFE_WORDS {
        for word in *list {
            // In the title, and as a parent menu, in any letter case.
            let title = format!("{} Things", word.to_uppercase());
            let items = [
                item(&["Edit", &title], Some("cmd+k")),
                item(&["Tools", &format!("{word} menu"), "Go"], None),
            ];
            let m = menu_routines_with_skipped(&notes(), &items);
            let title_only = MENU_TITLE_ONLY_WORDS.contains(word);
            // A title-only word blocks the title, never a parent menu.
            assert_eq!(
                m.routines.len(),
                usize::from(title_only),
                "{category}: {word}"
            );
            assert_eq!(
                m.skipped.len(),
                2 - usize::from(title_only),
                "{category}: {word}"
            );
            for (_, why) in &m.skipped {
                assert_eq!(
                    why,
                    &MenuSkip::Unsafe { category, word },
                    "{category}: {word}"
                );
            }
        }
    }
    // Whole words only: "Cleared" and "Forwarding" are other words.
    let fine = [item(&["View", "Show Cleared Items"], Some("cmd+k"))];
    assert_eq!(menu_routines(&notes(), &fine).len(), 1);
}

fn store_with_notes(path: &std::path::Path) -> SqliteStore {
    let s = SqliteStore::open(path).unwrap();
    s.load_at_start(&Startup {
        installed_apps: vec![notes()],
        ..Startup::default()
    })
    .unwrap();
    s
}

fn ids(s: &SqliteStore) -> Vec<String> {
    s.all_routines(None)
        .unwrap()
        .into_iter()
        .map(|r| r.id.to_string())
        .collect()
}

#[test]
fn menu_routines_persist_load_at_start_and_a_rescan_replaces_them() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let s = store_with_notes(&db);
    let rs = menu_routines(&notes(), &menu());
    assert_eq!(
        s.add_menu_routines("com.example.Notes", "1.0", &rs)
            .unwrap(),
        rs.len()
    );
    assert!(ids(&s).contains(&"menu.com.example.notes.file.new_note".to_owned()));
    let (version, at) = s.menu_scan_state("COM.EXAMPLE.NOTES").unwrap().unwrap();
    assert_eq!(version, "1.0");
    assert!(at > 0);
    drop(s);

    // A new process: loaded at start.
    let s = SqliteStore::open(&db).unwrap();
    let report = s
        .load_at_start(&Startup {
            installed_apps: vec![notes()],
            ..Startup::default()
        })
        .unwrap();
    assert_eq!(report.generated_menu, rs.len());
    assert!(ids(&s).contains(&"menu.com.example.notes.view.show_sidebar".to_owned()));

    // A rescan replaces every earlier row of the app.
    let fewer = menu_routines(
        &notes(),
        &[item(&["View", "Show Toolbar"], Some("cmd+alt+t"))],
    );
    assert_eq!(
        s.add_menu_routines("com.example.Notes", "1.1", &fewer)
            .unwrap(),
        1
    );
    let now = ids(&s);
    assert!(now.contains(&"menu.com.example.notes.view.show_toolbar".to_owned()));
    assert!(!now.contains(&"menu.com.example.notes.file.new_note".to_owned()));
    assert_eq!(
        s.menu_scan_state("com.example.Notes").unwrap().unwrap().0,
        "1.1"
    );

    // Forget.
    assert!(s.forget_menu_routines("com.example.Notes").unwrap());
    assert!(!ids(&s).iter().any(|i| i.starts_with("menu.")));
    assert_eq!(s.menu_scan_state("com.example.Notes").unwrap(), None);
    assert!(!s.forget_menu_routines("com.example.Notes").unwrap());
}

#[test]
fn only_well_formed_menu_routines_are_stored() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    let rs = menu_routines(&notes(), &menu());
    let good = rs[0].clone();
    let mut risky = rs[1].clone();
    for route in &mut risky.routes {
        if let reflex_types::Route::Ui { steps } = route {
            steps[1].risk = Some("send".into());
        }
    }
    risky.reversible = false;
    let mut other_app = rs[2].clone();
    other_app.id = RoutineId::from("menu.com.other.app.view.x");
    let mut typing = rs[3].clone();
    if let reflex_types::Route::Ui { steps } = &mut typing.routes[0] {
        steps[1].action = StepAction::Type("hello".into());
    }
    let mut unsafe_trigger = rs[0].clone();
    unsafe_trigger.id = RoutineId::from("menu.com.example.notes.file.x");
    unsafe_trigger.triggers = vec!["delete everything".into()];
    let n = s
        .add_menu_routines(
            "com.example.Notes",
            "1",
            &[good, risky, other_app, typing, unsafe_trigger],
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn hand_written_open_and_quit_routines_keep_their_triggers() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    // A user routine that already says "show sidebar".
    let mut mine = menu_routines(
        &notes(),
        &[item(&["View", "Show Sidebar"], Some("cmd+ctrl+s"))],
    )
    .remove(0);
    mine.id = RoutineId::from("mine.sidebar");
    mine.source = reflex_types::Source::Learned;
    mine.status = Status::Shadow;
    mine.routes = menu_routines(
        &notes(),
        &[item(&["View", "Show Sidebar"], Some("cmd+ctrl+s"))],
    )[0]
    .routes
    .clone();
    s.put_routine(&mine).unwrap();
    let items = [
        item(&["View", "Show Sidebar"], Some("cmd+ctrl+s")),
        // The same words as the generated open routine.
        item(&["File", "Open Example Notes"], Some("cmd+alt+o")),
        item(&["View", "Show Toolbar"], Some("cmd+alt+t")),
    ];
    let rs = menu_routines(&notes(), &items);
    assert_eq!(rs.len(), 3);
    s.add_menu_routines("com.example.Notes", "1", &rs).unwrap();
    let all = s.all_routines(None).unwrap();
    let has = |id: &str| all.iter().any(|r| r.id.as_str() == id);
    let says = |id: &str, t: &str| {
        all.iter()
            .any(|r| r.id.as_str() == id && r.triggers.iter().any(|x| x == t))
    };
    // The menu routines keep only the triggers no one else has.
    assert!(
        !says("menu.com.example.notes.view.show_sidebar", "show sidebar"),
        "hand-written wins"
    );
    assert!(says(
        "menu.com.example.notes.view.show_sidebar",
        "show sidebar in example notes"
    ));
    assert!(
        !says(
            "menu.com.example.notes.file.open_example_notes",
            "open example notes"
        ),
        "open wins"
    );
    assert!(has("menu.com.example.notes.view.show_toolbar"));
    let owners: Vec<&str> = all
        .iter()
        .filter(|r| r.triggers.iter().any(|t| t == "open example notes"))
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(owners, ["open.com.example.notes"]);
}

#[test]
fn the_format_menu_is_generated_but_a_format_command_is_not() {
    let items = [
        item(&["Format", "Bold"], Some("cmd+b")),
        item(&["Format", "Font", "Bigger"], Some("cmd+plus")),
        item(&["Format", "Font", "Smaller"], Some("cmd+minus")),
        item(&["File", "Format Disk…"], None),
        item(&["Edit", "Clear History"], None),
        item(&["Edit", "Delete", "Word"], None),
    ];
    let m = menu_routines_with_skipped(&notes(), &items);
    let triggers: Vec<&str> = m.routines.iter().map(|r| r.triggers[0].as_str()).collect();
    assert_eq!(triggers, ["bold", "bigger", "smaller"]);
    assert!(matches!(
        skip_of(&m, "Format Disk…"),
        MenuSkip::Unsafe { word: "format", .. }
    ));
    assert!(matches!(
        skip_of(&m, "Clear History"),
        MenuSkip::Unsafe { word: "clear", .. }
    ));
    // Other words still block at any level.
    assert!(matches!(
        skip_of(&m, "Word"),
        MenuSkip::Unsafe { word: "delete", .. }
    ));
}

#[test]
fn only_format_is_title_only_and_new_words_block_everywhere() {
    assert_eq!(MENU_TITLE_ONLY_WORDS, ["format"]);
    for parent in [
        "Clear", "Update", "Record", "Call", "Order", "Report", "Block", "Accept", "Decline",
        "Reset",
    ] {
        let m = menu_routines_with_skipped(
            &notes(),
            &[item(&["Edit", parent, "Thing"], Some("cmd+k"))],
        );
        assert!(m.routines.is_empty(), "{parent} > Thing let through");
    }
    for word in [
        "push",
        "submit",
        "commit",
        "approve",
        "run",
        "execute",
        "transfer",
        "confirm",
        "lock",
        "sleep",
        "sign",
        "log off",
        "turn off",
        "disable",
        "enable",
        "allow",
        "deny",
        "invite",
        "join",
        "leave",
        "end",
        "stop sharing",
        "pull",
        "deploy",
        "save as",
    ] {
        assert!(
            MENU_UNSAFE_WORDS.iter().any(|(_, l)| l.contains(&word)),
            "{word} missing"
        );
        let m =
            menu_routines_with_skipped(&notes(), &[item(&["Tools", &format!("{word} it")], None)]);
        assert!(m.routines.is_empty(), "{word} let through");
    }
    // "Duplicate" stays allowed.
    assert_eq!(
        menu_routines(
            &notes(),
            &[item(&["File", "Duplicate"], Some("cmd+shift+s"))]
        )
        .len(),
        1
    );
}

#[test]
fn a_menu_step_with_another_risk_or_none_is_not_stored() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    let rs = menu_routines(
        &notes(),
        &[item(&["View", "Show Toolbar"], Some("cmd+alt+t"))],
    );
    let set_risk = |risk: Option<&str>| {
        let mut r = rs[0].clone();
        for route in &mut r.routes {
            if let reflex_types::Route::Ui { steps } = route {
                steps[1].risk = risk.map(str::to_owned);
            }
        }
        r
    };
    assert_eq!(
        s.add_menu_routines("com.example.Notes", "1", &[set_risk(None)])
            .unwrap(),
        0
    );
    assert_eq!(
        s.add_menu_routines("com.example.Notes", "1", &[set_risk(Some("send"))])
            .unwrap(),
        0
    );
    assert_eq!(
        s.add_menu_routines("com.example.Notes", "1", &[set_risk(Some("menu"))])
            .unwrap(),
        1
    );
}

fn brave() -> InstalledApp {
    InstalledApp {
        name: "Brave Browser".into(),
        bundle_id: "com.brave.Browser".into(),
        path: PathBuf::from("Brave Browser.app"),
    }
}

fn plain(path: &[&str]) -> MenuItem {
    item(path, None)
}

#[test]
fn items_of_dynamic_menus_never_become_routines() {
    let mut items = vec![
        item(&["File", "New Tab"], Some("cmd+t")),
        // By name, in several languages, at any depth.
        item(&["Window", "Minimize"], Some("cmd+m")),
        plain(&["Window", "Project Plan — Edited"]),
        item(&["History", "Show Full History"], Some("cmd+y")),
        plain(&["History", "Weekly Report"]),
        plain(&["Bookmarks", "Bookmarks Bar", "Bank"]),
        plain(&["Signets", "Banque"]),
        plain(&["Lesezeichen", "Bank"]),
        plain(&["Marque-pages", "Banque"]),
        plain(&["Fenêtre", "Rapport"]),
        plain(&["Verlauf", "Bericht"]),
        plain(&["Favorites", "Team Site"]),
        plain(&["Tab", "Tabs", "Inbox"]),
        plain(&["Profiles", "Work"]),
        plain(&["People", "Guest"]),
        plain(&["Go", "Recent Folders", "Projects"]),
        plain(&["File", "Open Recent", "Notes"]),
        plain(&["Archivo", "Abrir recientes", "Notas"]),
        // Positional shortcuts, in any menu.
        item(&["Tab", "Select Tab 3"], Some("cmd+3")),
        item(&["View", "Third Thing"], Some("cmd+shift+3")),
        // Titles that are content.
        plain(&["Go", "/Users/someone/Projects"]),
        plain(&["Go", "~/Documents"]),
        plain(&["Go", "https://example.com/page"]),
        plain(&["Go", "someone@example.com"]),
        plain(&["Go", "Quarterly report.pdf"]),
        plain(&["Go", "example.org"]),
        // A fixed command of the Go menu stays.
        item(&["Go", "Home"], Some("cmd+shift+h")),
        item(&["View", "Actual Size"], Some("cmd+0")),
    ];
    // A big submenu of plain items in a language the list does not know.
    for i in 0..16 {
        items.push(plain(&["Fichier", "Zakładki", &format!("Strona {i}")]));
    }
    // A submenu of a few plain items stays.
    items.push(plain(&["View", "Sort By", "Name"]));
    items.push(plain(&["View", "Sort By", "Date"]));
    let m = menu_routines_with_skipped(&brave(), &items);
    let kept: Vec<String> = m.routines.iter().map(|r| r.triggers[0].clone()).collect();
    assert_eq!(kept, ["new tab", "home", "actual size", "name", "date"]);
    for (path, why) in &m.skipped {
        assert_eq!(*why, MenuSkip::PrivateSubmenu, "{path:?}");
    }
    assert_eq!(m.skipped.len(), items.len() - 5);
}

#[test]
fn the_word_filter_is_the_gates_matcher() {
    // The gate's own words block an item, in its other languages too, and
    // a word inside another word does not.
    let items = [
        item(&["Edit", "Supprimer la note"], Some("cmd+k")),
        item(&["Edit", "Senden"], Some("cmd+j")),
        item(&["Account", "Passwords…"], Some("cmd+u")),
        // The gate's joined reading: "S-e-n-d" is "send".
        item(&["Edit", "S-e-n-d Now"], Some("cmd+i")),
        // "Sender" and "Undelete" hold a word, but not as a whole word.
        item(&["View", "Sender"], Some("cmd+1+shift")),
        item(&["View", "Undeleted"], Some("cmd+option+u")),
    ];
    let m = menu_routines_with_skipped(&notes(), &items);
    for title in ["Supprimer la note", "Senden", "Passwords…", "S-e-n-d Now"] {
        assert!(
            matches!(skip_of(&m, title), MenuSkip::Unsafe { .. }),
            "{title}: {:?}",
            m.skipped
        );
    }
    let kept: Vec<&str> = m.routines.iter().map(|r| r.triggers[0].as_str()).collect();
    assert!(kept.contains(&"undeleted"), "{kept:?}");
}

#[test]
fn a_menu_item_is_also_said_with_the_apps_names() {
    let dir = tempfile::tempdir().unwrap();
    let s = SqliteStore::open(dir.path().join("db.sqlite")).unwrap();
    let startup = Startup {
        installed_apps: vec![
            brave(),
            InstalledApp {
                name: "Google Chrome".into(),
                bundle_id: "com.google.Chrome".into(),
                path: PathBuf::from("Google Chrome.app"),
            },
            InstalledApp {
                name: "Google Drive".into(),
                bundle_id: "com.google.drivefs".into(),
                path: PathBuf::from("Google Drive.app"),
            },
        ],
        ..Startup::default()
    };
    s.load_at_start(&startup).unwrap();
    let items = [item(&["File", "New Tab"], Some("cmd+t"))];
    let rs = menu_routines(&brave(), &items);
    s.add_menu_routines("com.brave.Browser", "1", &rs).unwrap();
    let chrome = menu_routines(&startup.installed_apps[1], &items);
    s.add_menu_routines("com.google.Chrome", "1", &chrome)
        .unwrap();
    let all = s.all_routines(Some(Status::Active)).unwrap();
    let triggers = |id: &str| {
        all.iter()
            .find(|r| r.id.as_str() == id)
            .map(|r| r.triggers.clone())
            .unwrap_or_default()
    };
    let b = triggers("menu.com.brave.browser.file.new_tab");
    for t in [
        "new tab",
        "new tab in brave",
        "open a new tab in brave",
        "new tab in brave browser",
        "open a new tab in brave browser",
    ] {
        assert!(b.contains(&t.to_owned()), "{t} missing from {b:?}");
    }
    // Valid for Brave: the matcher prefers the frontmost app's "new tab".
    let r = all
        .iter()
        .find(|r| r.id.as_str() == "menu.com.brave.browser.file.new_tab")
        .unwrap();
    assert_eq!(
        r.valid_for.as_ref().unwrap().app.as_str(),
        "com.brave.Browser"
    );
    let c = triggers("menu.com.google.chrome.file.new_tab");
    assert!(c.contains(&"new tab".to_owned()), "{c:?}");
    assert!(c.contains(&"open a new tab in chrome".to_owned()), "{c:?}");
    // "google" is two apps' word: never a name.
    assert!(!all
        .iter()
        .flat_map(|r| &r.triggers)
        .any(|t| t.ends_with(" in google")));
}

/// The standard window commands (id segments) the store made for Notes.
fn standard_of_notes(s: &SqliteStore) -> Vec<String> {
    let prefix = "menu.com.example.notes.standard.";
    ids(s)
        .into_iter()
        .filter_map(|id| id.strip_prefix(prefix).map(str::to_owned))
        .collect()
}

#[test]
fn a_chord_of_a_skipped_risky_item_is_never_pressed_as_a_standard_command() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    // "Delete Window" on Command-W and "Send Now" on Command-T are left
    // out as unsafe: no routine says the chords are taken, the scan does.
    let scan = menu_routines_with_skipped(
        &notes(),
        &[
            item(&["File", "Delete Window"], Some("cmd+w")),
            item(&["File", "Send Now"], Some("cmd+t")),
            item(&["View", "Show Toolbar"], Some("cmd+alt+t")),
        ],
    );
    assert!(matches!(
        skip_of(&scan, "Delete Window"),
        MenuSkip::Unsafe { .. }
    ));
    s.add_menu_scan("com.example.Notes", "1", &scan).unwrap();
    let got = standard_of_notes(&s);
    for gone in ["close_tab", "new_tab"] {
        assert!(!got.contains(&gone.to_owned()), "{gone} in {got:?}");
    }
    assert!(got.contains(&"minimize".to_owned()), "{got:?}");
    // Close window keeps its direct call; Command-W is never pressed.
    let close = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "menu.com.example.notes.standard.close_window")
        .unwrap();
    let actions: Vec<StepAction> = close
        .routes
        .iter()
        .flat_map(reflex_types::Route::steps)
        .map(|s| s.action)
        .collect();
    assert!(
        actions.iter().all(|a| !matches!(a, StepAction::Press(_))),
        "{actions:?}"
    );
    assert!(actions
        .iter()
        .any(|a| matches!(a, StepAction::Call { name, .. } if name == "window.close")));
}

/// The window and system commands of plan v2, 9.4: loaded with no menu
/// scan, global, and a scan of an app never takes their words: a read
/// "Enter Full Screen" and the standard "minimize" both exist beside the
/// global routines of the same words.
#[test]
fn direct_window_and_system_commands_load_without_a_scan_and_keep_their_words() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    let names = reflex_store::direct_call_names();
    let loaded = |s: &SqliteStore| -> Vec<Routine> {
        s.all_routines(None)
            .unwrap()
            .into_iter()
            .filter(|r| names.contains(&r.id.as_str()))
            .collect()
    };
    let before = loaded(&s);
    assert_eq!(before.len(), names.len());
    // Each trigger is held by that routine only, among everything loaded
    // (the bundled maps, generated open and quit routines included).
    let all = s.all_routines(None).unwrap();
    for r in &before {
        assert!(r.valid_for.is_none(), "{}", r.id);
        for t in &r.triggers {
            let holders: Vec<&str> = all
                .iter()
                .filter(|x| x.triggers.iter().any(|y| y.eq_ignore_ascii_case(t)))
                .map(|x| x.id.as_str())
                .collect();
            assert_eq!(holders, vec![r.id.as_str()], "{t}");
        }
    }
    // A scan gives Notes its standard commands and a read "Enter Full
    // Screen"; the global routines keep every word.
    let scan = menu_routines_with_skipped(
        &notes(),
        &[
            item(&["View", "Enter Full Screen"], Some("ctrl+cmd+f")),
            item(&["View", "Show Toolbar"], Some("cmd+alt+t")),
        ],
    );
    s.add_menu_scan("com.example.Notes", "1", &scan).unwrap();
    assert!(standard_of_notes(&s).contains(&"minimize".to_owned()));
    let after = loaded(&s);
    assert_eq!(after.len(), names.len());
    for r in &after {
        let was = before.iter().find(|b| b.id == r.id).unwrap();
        assert_eq!(r.triggers, was.triggers, "{}", r.id);
    }
    let all = s.all_routines(None).unwrap();
    let holders = |t: &str| -> Vec<String> {
        let mut v: Vec<String> = all
            .iter()
            .filter(|x| x.triggers.iter().any(|y| y.eq_ignore_ascii_case(t)))
            .map(|x| x.id.to_string())
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        holders("minimize"),
        vec![
            "menu.com.example.notes.standard.minimize",
            "window.minimize"
        ]
    );
    let read = holders("enter full screen");
    assert_eq!(read.len(), 2, "{read:?}");
    assert!(read.contains(&"window.full_screen".to_owned()));
    assert!(read
        .iter()
        .any(|id| id.starts_with("menu.com.example.notes.view.")));
}

#[test]
fn a_chord_of_a_skipped_private_item_is_never_pressed_but_window_minimize_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_with_notes(&dir.path().join("db.sqlite"));
    let scan = menu_routines_with_skipped(
        &notes(),
        &[
            // A file name with Command-N: private, its title is not kept.
            item(&["File", "Open Recent", "Plan.txt"], Some("cmd+n")),
            // The Window menu is dynamic, so private; "Minimize" is
            // exactly the command.
            item(&["Window", "Minimize"], Some("cmd+m")),
            item(&["View", "Show Toolbar"], Some("cmd+alt+t")),
        ],
    );
    assert_eq!(skip_of(&scan, "Plan.txt"), MenuSkip::PrivateSubmenu);
    assert_eq!(skip_of(&scan, "Minimize"), MenuSkip::PrivateSubmenu);
    // Only the chord is kept for a private item, never its title.
    let json = serde_json::to_string(&scan.shortcuts).unwrap();
    assert!(!json.to_lowercase().contains("plan"), "{json}");
    s.add_menu_scan("com.example.Notes", "1", &scan).unwrap();
    let got = standard_of_notes(&s);
    assert!(!got.contains(&"new_window".to_owned()), "{got:?}");
    assert!(got.contains(&"minimize".to_owned()), "{got:?}");
    assert!(got.contains(&"new_tab".to_owned()), "{got:?}");
}

#[test]
fn a_scan_stored_without_its_shortcuts_gets_no_standard_commands() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let s = store_with_notes(&db);
    let items = [item(&["View", "Show Toolbar"], Some("cmd+alt+t"))];
    // As a scan stored before the shortcuts were kept.
    s.add_menu_routines("com.example.Notes", "1", &menu_routines(&notes(), &items))
        .unwrap();
    assert!(ids(&s).contains(&"menu.com.example.notes.view.show_toolbar".to_owned()));
    assert!(standard_of_notes(&s).is_empty());
    drop(s);
    // Also after a restart, until the app is scanned again.
    let s = store_with_notes(&db);
    assert!(standard_of_notes(&s).is_empty());
    s.add_menu_scan(
        "com.example.Notes",
        "2",
        &menu_routines_with_skipped(&notes(), &items),
    )
    .unwrap();
    assert!(!standard_of_notes(&s).is_empty());
}

#[test]
fn a_scan_keeps_each_items_menu_path_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let s = store_with_notes(&db);
    let scan = menu_routines_with_skipped(&notes(), &menu());
    let sidebar = RoutineId::from("menu.com.example.notes.view.show_sidebar");
    assert_eq!(
        scan.paths.get(&sidebar),
        Some(&vec!["View".to_owned(), "Show Sidebar".to_owned()])
    );
    // A path for every routine made, none for an item left out.
    assert_eq!(scan.paths.len(), scan.routines.len());
    assert!(scan.routines.iter().all(|r| scan.paths.contains_key(&r.id)));
    s.add_menu_scan("com.example.Notes", "1", &scan).unwrap();
    let path = |s: &SqliteStore, id: &str| s.menu_item_path(&RoutineId::from(id));
    assert_eq!(
        path(&s, "menu.com.example.notes.view.show_sidebar"),
        Some(vec!["View".to_owned(), "Show Sidebar".to_owned()])
    );
    drop(s);

    // A new process: the path is read back from disk, titles only.
    let s = store_with_notes(&db);
    assert_eq!(
        path(&s, "menu.com.example.notes.view.show_sidebar"),
        Some(vec!["View".to_owned(), "Show Sidebar".to_owned()])
    );
    assert_eq!(
        path(&s, "menu.com.example.notes.file.new_note"),
        Some(vec!["File".to_owned(), "New Note".to_owned()])
    );
    // Not a stored menu routine: an item left out, a standard window
    // command, an unknown id.
    assert_eq!(path(&s, "menu.com.example.notes.file.delete_note"), None);
    assert!(ids(&s)
        .iter()
        .any(|i| i.starts_with("menu.com.example.notes.standard.")));
    assert_eq!(path(&s, "menu.com.example.notes.standard.minimize"), None);
    assert_eq!(path(&s, "no.such.routine"), None);

    // Routines stored without a scan have no path.
    let rs = menu_routines(&notes(), &menu());
    s.add_menu_routines("com.example.Notes", "2", &rs).unwrap();
    assert_eq!(path(&s, "menu.com.example.notes.view.show_sidebar"), None);
    // Forgotten with the app's scan.
    s.add_menu_scan("com.example.Notes", "3", &scan).unwrap();
    assert!(path(&s, "menu.com.example.notes.view.show_sidebar").is_some());
    s.forget_menu_routines("com.example.Notes").unwrap();
    assert_eq!(path(&s, "menu.com.example.notes.view.show_sidebar"), None);
}

#[test]
fn a_scan_saved_before_paths_were_kept_still_loads_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let s = store_with_notes(&db);
    let scan = menu_routines_with_skipped(&notes(), &menu());
    let n = s.add_menu_scan("com.example.Notes", "1", &scan).unwrap();
    drop(s);
    // Back to schema 10: the menu routines as an older build saved them.
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "ALTER TABLE menu_routines DROP COLUMN path;
         UPDATE schema_version SET version = 10;",
    )
    .unwrap();
    drop(conn);

    let s = SqliteStore::open(&db).unwrap();
    let report = s
        .load_at_start(&Startup {
            installed_apps: vec![notes()],
            ..Startup::default()
        })
        .unwrap();
    assert_eq!(report.generated_menu, n);
    assert!(ids(&s).contains(&"menu.com.example.notes.view.show_sidebar".to_owned()));
    assert_eq!(
        s.menu_item_path(&RoutineId::from("menu.com.example.notes.view.show_sidebar")),
        None
    );
    // The next scan stores it.
    s.add_menu_scan("com.example.Notes", "2", &scan).unwrap();
    assert_eq!(
        s.menu_item_path(&RoutineId::from("menu.com.example.notes.view.show_sidebar")),
        Some(vec!["View".to_owned(), "Show Sidebar".to_owned()])
    );
}
