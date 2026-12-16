//! On-demand app lookup with a fake index and a temp folder of fake
//! `.app` bundles. Never runs `mdfind` and never reads the real app folders.

use reflex_store::{
    find_app_in, open_routine_for, AppIndex, AppLookup, IndexedApp, InstalledApp, SqliteStore,
    Startup, MAX_LOOKUP_RESULTS,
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

fn lookup(query: &str, dir: &Path) -> AppLookup {
    find_app_in(query, &FakeIndex::default(), &[dir.to_owned()])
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
    match find_app_in("foo", &index, &[dir.path().to_owned()]) {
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
    let a = one(find_app_in("zed", &index, &[d.to_owned()]));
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
    let id = store.add_found_app(&found).unwrap();
    assert_eq!(id, Some(RoutineId::from("open.dev.example.late")));
    let all = store.all_routines(None).unwrap();
    let r = all
        .iter()
        .find(|r| r.id.as_str() == "open.dev.example.late")
        .unwrap();
    assert!(r.triggers.contains(&"switch to late comer".to_owned()));
    assert!(all.iter().any(|r| r.id.as_str() == "quit.dev.example.late"));
    // Apps from the start-up load are still there; adding twice is a no-op.
    assert!(all.iter().any(|r| r.id.as_str() == "open.md.obsidian"));
    assert_eq!(store.add_found_app(&found).unwrap(), id);
    let n = store.all_routines(None).unwrap().len();
    assert_eq!(n, all.len());

    // An app a hand-written routine opens still gets the generated open,
    // with the phrasings slack.open does not have.
    let slack = InstalledApp {
        name: "Slack".into(),
        bundle_id: "com.tinyspeck.slackmacgap".into(),
        path: PathBuf::from("Slack.app"),
    };
    let r = open_routine_for(&slack, &store.all_routines(None).unwrap()).unwrap();
    assert!(!r.triggers.contains(&"open slack".to_owned()));
    assert!(r.triggers.contains(&"go to slack".to_owned()));
    let id = store.add_found_app(&slack).unwrap();
    assert_eq!(id, Some(RoutineId::from("open.com.tinyspeck.slackmacgap")));
}
