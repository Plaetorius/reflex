//! On-demand app lookup with a fake index and a temp folder of fake
//! `.app` bundles. Never runs `mdfind` and never reads the real app folders.

use reflex_store::{
    find_app_in, open_routine_for, AppIndex, AppLookup, AppPlaces, FoundAppAdded, IndexedApp,
    InstalledApp, SqliteStore, Startup, MAX_LOOKUP_RESULTS,
};
use reflex_types::{RoutineId, StepAction, Store};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct FakeIndex(Vec<IndexedApp>);

impl AppIndex for FakeIndex {
    fn application_bundles(&self) -> Vec<IndexedApp> {
        self.0.clone()
    }
}

fn bundle(dir: &Path, rel: &str, name: &str, bundle_id: Option<&str>, extra: &str) -> PathBuf {
    let path = dir.join(rel);
    fs::create_dir_all(path.join("Contents")).unwrap();
    let id = bundle_id
        .map(|b| format!("<key>CFBundleIdentifier</key><string>{b}</string>"))
        .unwrap_or_default();
    let name = name.replace('&', "&amp;").replace('"', "&quot;");
    fs::write(
        path.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>{id}<key>CFBundleName</key><string>{name}</string>{extra}</dict></plist>"#
        ),
    )
    .unwrap();
    path
}

fn one(l: AppLookup) -> InstalledApp {
    match l {
        AppLookup::One(a) => a,
        other => panic!("expected one app, got {other:?}"),
    }
}

/// `dir` trusted, its `Downloads` never searched.
fn places(dir: &Path) -> AppPlaces {
    AppPlaces {
        trusted: vec![dir.to_owned()],
        never: vec![dir.join("Downloads")],
    }
}

fn lookup(query: &str, dir: &Path) -> AppLookup {
    find_app_in(query, &FakeIndex::default(), &places(dir))
}

#[test]
fn an_exact_name_wins_with_qualifiers_folded() {
    let dir = tempfile::tempdir().unwrap();
    bundle(
        dir.path(),
        "T3 Code (Beta).app",
        "T3 Code (Beta)",
        Some("com.t3tools.t3code"),
        "",
    );
    bundle(
        dir.path(),
        "T3 Code Tools.app",
        "T3 Code Tools",
        Some("dev.example.tools"),
        "",
    );
    let a = one(lookup("t3 code", dir.path()));
    assert_eq!(a.bundle_id, "com.t3tools.t3code");
    assert_eq!(a.name, "T3 Code (Beta)");
    assert_eq!(
        one(lookup("T3 Code (Beta)", dir.path())).bundle_id,
        "com.t3tools.t3code"
    );
}

#[test]
fn every_query_word_in_order_then_a_prefix() {
    let dir = tempfile::tempdir().unwrap();
    bundle(
        dir.path(),
        "VSC.app",
        "Visual Studio Code",
        Some("dev.example.vsc"),
        "",
    );
    bundle(
        dir.path(),
        "Obsidian.app",
        "Obsidian",
        Some("md.obsidian"),
        "",
    );
    assert_eq!(
        one(lookup("studio code", dir.path())).bundle_id,
        "dev.example.vsc"
    );
    assert_eq!(
        lookup("code studio", dir.path()),
        AppLookup::None,
        "order counts"
    );
    assert_eq!(one(lookup("obsi", dir.path())).bundle_id, "md.obsidian");
    assert_eq!(lookup("nothing like it", dir.path()), AppLookup::None);
    assert_eq!(lookup("  ", dir.path()), AppLookup::None);
}

#[test]
fn several_apps_come_back_ranked_and_capped() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = bundle(
        dir.path(),
        "Foo Alpha.app",
        "Foo Alpha",
        Some("dev.example.alpha"),
        "",
    );
    let beta = bundle(
        dir.path(),
        "Foo Beta.app",
        "Foo Beta",
        Some("dev.example.beta"),
        "",
    );
    // The index knows when each was last used: beta more recently.
    let index = FakeIndex(vec![
        IndexedApp {
            path: alpha,
            last_used: Some(100),
        },
        IndexedApp {
            path: beta,
            last_used: Some(200),
        },
    ]);
    match find_app_in("foo", &index, &places(dir.path())) {
        AppLookup::Many(apps) => {
            let ids: Vec<&str> = apps.iter().map(|a| a.bundle_id.as_str()).collect();
            assert_eq!(ids, ["dev.example.beta", "dev.example.alpha"]);
        }
        other => panic!("{other:?}"),
    }
    for i in 0..7 {
        bundle(
            dir.path(),
            &format!("Bar {i}x.app"),
            &format!("Bar Thing{i}"),
            Some(&format!("dev.example.bar{i}")),
            "",
        );
    }
    match lookup("bar", dir.path()) {
        AppLookup::Many(apps) => assert_eq!(apps.len(), MAX_LOOKUP_RESULTS),
        other => panic!("{other:?}"),
    }
}

#[test]
fn helpers_agents_reflex_and_uninstallers_are_never_returned() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let host = bundle(d, "Zed.app", "Zed", Some("dev.example.zed"), "");
    let helper = bundle(
        &host,
        "Contents/Helpers/Zed Helper.app",
        "Zed Helper",
        Some("dev.example.zed.helper"),
        "",
    );
    bundle(
        d,
        "Zed Agent.app",
        "Zed Agent",
        Some("dev.example.agent"),
        "<key>LSUIElement</key><true/>",
    );
    bundle(
        d,
        "Zed Daemon.app",
        "Zed Daemon",
        Some("dev.example.daemon"),
        "<key>LSBackgroundOnly</key><string>1</string>",
    );
    bundle(
        d,
        "Zed Reflex.app",
        "Zed Reflex",
        Some("dev.reflex.app"),
        "",
    );
    bundle(
        d,
        "Zed Uninstaller.app",
        "Zed Uninstaller",
        Some("dev.example.uninstall"),
        "",
    );
    bundle(
        d,
        "Zed Updater.app",
        "Zed Updater",
        Some("dev.example.updater"),
        "",
    );
    bundle(d, "Zed Noid.app", "Zed Noid", None, "");
    fs::create_dir_all(d.join("Zed Empty.app")).unwrap();
    fs::create_dir_all(d.join("Zed Folder")).unwrap();
    let index = FakeIndex(vec![
        IndexedApp {
            path: helper,
            last_used: Some(1),
        },
        IndexedApp {
            path: PathBuf::from("/System/Library/CoreServices/Zed Core.app"),
            last_used: None,
        },
    ]);
    let a = one(find_app_in("zed", &index, &places(d)));
    assert_eq!(a.bundle_id, "dev.example.zed");
}

#[test]
fn a_query_is_text_and_never_a_shell_command() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    bundle(
        d,
        "Quote.app",
        r#"Quote "x"; $(touch pwned)"#,
        Some("dev.example.quote"),
        "",
    );
    let q = r#"quote "x"; $(touch pwned)"#;
    assert_eq!(one(lookup(q, d)).bundle_id, "dev.example.quote");
    assert_eq!(lookup(r#"'; rm -rf "$HOME" #`ls`"#, d), AppLookup::None);
    assert!(!d.join("pwned").exists());
    assert!(!Path::new("pwned").exists());
}

#[test]
fn an_app_installed_after_start_is_found_and_joins_the_catalogue() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open_in_memory().unwrap();
    let startup = Startup {
        installed_apps: vec![InstalledApp {
            name: "Obsidian".into(),
            bundle_id: "md.obsidian".into(),
            path: PathBuf::from("Obsidian.app"),
        }],
        ..Startup::default()
    };
    store.load_at_start(&startup).unwrap();
    assert_eq!(lookup("late comer", dir.path()), AppLookup::None);

    bundle(
        dir.path(),
        "Late Comer (Beta).app",
        "Late Comer (Beta)",
        Some("dev.example.late"),
        "",
    );
    let found = one(lookup("late comer", dir.path()));

    // The normal open routine, as the generator makes it.
    let r = open_routine_for(&found, &store.all_routines(None).unwrap()).unwrap();
    assert_eq!(r.id, RoutineId::from("open.dev.example.late"));
    assert_eq!(
        r.routes[0].steps()[0].action,
        StepAction::Launch("dev.example.late".into())
    );

    // Added to the catalogue: the next request matches at tier 1.
    let id = store.add_found_app_in(&found, &places(dir.path())).unwrap();
    assert_eq!(
        id,
        FoundAppAdded::Opens(RoutineId::from("open.dev.example.late"))
    );
    let all = store.all_routines(None).unwrap();
    let r = all
        .iter()
        .find(|r| r.id.as_str() == "open.dev.example.late")
        .unwrap();
    assert!(r.triggers.contains(&"switch to late comer".to_owned()));
    assert!(all.iter().any(|r| r.id.as_str() == "quit.dev.example.late"));
    // Apps from the start-up load are still there; adding twice is a no-op.
    assert!(all.iter().any(|r| r.id.as_str() == "open.md.obsidian"));
    assert_eq!(
        store.add_found_app_in(&found, &places(dir.path())).unwrap(),
        id
    );
    let n = store.all_routines(None).unwrap().len();
    assert_eq!(n, all.len());

    // An app a hand-written routine opens still gets the generated open,
    // with the phrasings slack.open does not have.
    bundle(
        dir.path(),
        "Slack.app",
        "Slack",
        Some("com.tinyspeck.slackmacgap"),
        "",
    );
    let slack = one(lookup("slack", dir.path()));
    let r = open_routine_for(&slack, &store.all_routines(None).unwrap()).unwrap();
    assert!(!r.triggers.contains(&"open slack".to_owned()));
    assert!(r.triggers.contains(&"go to slack".to_owned()));
    assert_eq!(
        store.add_found_app_in(&slack, &places(dir.path())).unwrap(),
        FoundAppAdded::Opens(RoutineId::from("open.com.tinyspeck.slackmacgap"))
    );
}

fn at(path: PathBuf) -> IndexedApp {
    IndexedApp {
        path,
        last_used: None,
    }
}

#[test]
fn a_bundle_in_downloads_is_never_returned() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let down = bundle(d, "Downloads/Notion.app", "Notion", Some("notion.id"), "");
    let index = FakeIndex(vec![at(down.clone())]);
    assert_eq!(find_app_in("notion", &index, &places(d)), AppLookup::None);
    // A trusted copy is found, the downloaded one ignored.
    let real = bundle(d, "Notion.app", "Notion", Some("notion.id"), "");
    let a = one(find_app_in("notion", &index, &places(d)));
    assert_eq!(a.path, real.canonicalize().unwrap());
    // Trash, anywhere, is never searched.
    let trash = bundle(
        d,
        "x/.Trash/Trashy.app",
        "Trashy",
        Some("dev.example.trashy"),
        "",
    );
    assert_eq!(
        find_app_in("trashy", &FakeIndex(vec![at(trash)]), &places(d)),
        AppLookup::None
    );
}

#[test]
fn matches_only_outside_the_app_folders_are_elsewhere_and_never_added() {
    let dir = tempfile::tempdir().unwrap();
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();
    let build = bundle(
        dir.path(),
        "Projects/build/Foo.app",
        "Foo",
        Some("dev.example.foo"),
        "",
    );
    let index = FakeIndex(vec![at(build.clone())]);
    let found = match find_app_in("foo", &index, &places(&apps)) {
        AppLookup::Elsewhere(list) => {
            assert_eq!(list.len(), 1);
            list.into_iter().next().unwrap()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(found.path, build.canonicalize().unwrap());
    let store = SqliteStore::open_in_memory().unwrap();
    assert!(matches!(
        store.add_found_app_in(&found, &places(&apps)).unwrap(),
        FoundAppAdded::Refused(_)
    ));
    assert!(!store
        .all_routines(None)
        .unwrap()
        .iter()
        .any(|r| r.id.as_str() == "open.dev.example.foo"));
    // A trusted match wins over any elsewhere match.
    bundle(
        &apps,
        "Foo Two.app",
        "Foo Two",
        Some("dev.example.foo2"),
        "",
    );
    assert_eq!(
        one(find_app_in("foo", &index, &places(&apps))).bundle_id,
        "dev.example.foo2"
    );
}

#[test]
fn a_symlink_in_the_app_folder_is_judged_by_where_it_points() {
    let dir = tempfile::tempdir().unwrap();
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();
    let away = bundle(
        dir.path(),
        "Projects/Evil.app",
        "Evil",
        Some("dev.example.evil"),
        "",
    );
    std::os::unix::fs::symlink(&away, apps.join("Evil.app")).unwrap();
    match lookup("evil", &apps) {
        AppLookup::Elsewhere(list) => assert_eq!(list[0].path, away.canonicalize().unwrap()),
        other => panic!("{other:?}"),
    }
    // Pointing into Downloads: not returned at all.
    let places = AppPlaces {
        trusted: vec![apps.clone()],
        never: vec![dir.path().join("Downloads")],
    };
    let down = bundle(
        dir.path(),
        "Downloads/Sly.app",
        "Sly",
        Some("dev.example.sly"),
        "",
    );
    std::os::unix::fs::symlink(&down, apps.join("Sly.app")).unwrap();
    assert_eq!(
        find_app_in("sly", &FakeIndex::default(), &places),
        AppLookup::None
    );
    // Through the symlinked path, add_found_app refuses too.
    let forged = InstalledApp {
        name: "Evil".into(),
        bundle_id: "dev.example.evil".into(),
        path: apps.join("Evil.app"),
    };
    let store = SqliteStore::open_in_memory().unwrap();
    assert!(matches!(
        store.add_found_app_in(&forged, &places).unwrap(),
        FoundAppAdded::Refused(_)
    ));
}

#[test]
fn a_bundle_id_already_held_by_another_copy_is_not_added() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let first = bundle(d, "Twin.app", "Twin", Some("dev.example.twin"), "");
    let second = bundle(
        d,
        "Utilities/Twin Copy.app",
        "Twin Copy",
        Some("dev.example.twin"),
        "",
    );
    let store = SqliteStore::open_in_memory().unwrap();
    let startup = Startup {
        installed_apps: vec![InstalledApp {
            name: "Twin".into(),
            bundle_id: "dev.example.twin".into(),
            path: first.clone(),
        }],
        ..Startup::default()
    };
    store.load_at_start(&startup).unwrap();
    let copy = InstalledApp {
        name: "Twin Copy".into(),
        bundle_id: "dev.example.twin".into(),
        path: second,
    };
    assert!(matches!(
        store.add_found_app_in(&copy, &places(d)).unwrap(),
        FoundAppAdded::Refused(_)
    ));
    // The same copy again is fine.
    let same = InstalledApp {
        name: "Twin".into(),
        bundle_id: "dev.example.twin".into(),
        path: first,
    };
    assert_eq!(
        store.add_found_app_in(&same, &places(d)).unwrap(),
        FoundAppAdded::Opens(RoutineId::from("open.dev.example.twin"))
    );
    // A bundle id that does not match the bundle on disk is refused.
    let lying = InstalledApp {
        bundle_id: "com.apple.mail".into(),
        ..same
    };
    assert!(matches!(
        store.add_found_app_in(&lying, &places(d)).unwrap(),
        FoundAppAdded::Refused(_)
    ));
}
