//! Start-up loading (D30): embedded bundled maps, the user's routes folder,
//! entities.yaml, and generated "open X" routines for installed apps.

use reflex_store::{
    bundled_map_files, open_routines, parse_entities, quit_routines, InstalledApp, SqliteStore,
    Startup, UserFiles, ENTITIES_TEMPLATE,
};
use reflex_types::{
    AppId, Entity, Predicate, ResolvedBy, RoutineId, SlotType, Source, Status, Store,
};
use std::fs;
use std::path::{Path, PathBuf};

fn app(name: &str, bundle: &str) -> InstalledApp {
    InstalledApp {
        name: name.into(),
        bundle_id: bundle.into(),
        path: PathBuf::from(format!("{name}.app")),
    }
}

fn user(dir: &Path) -> Startup {
    let files = UserFiles::in_dir(dir);
    fs::create_dir_all(&files.routes_dir).unwrap();
    Startup {
        user: Some(files),
        ..Startup::default()
    }
}

fn write(dir: &Path, rel: &str, text: &str) {
    fs::write(dir.join(rel), text).unwrap();
}

fn ids(store: &SqliteStore) -> Vec<String> {
    store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .map(|r| r.id.to_string())
        .collect()
}

const VAULT_OPEN: &str = r#"
- id: vault.open
  verb: open
  triggers: ["open my vault", "show my vault"]
  reversible: true
  status: active
  valid_for: { app: vault }
  routes:
    - via: ui
      steps:
        - { launch: dev.example.vault, expect: 'frontmost("dev.example.vault")' }
"#;

#[test]
fn every_embedded_map_loads_and_bundled_hints_are_hidden() {
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&Startup::default()).unwrap();
    let on_disk = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../maps"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "yaml")
        })
        .count();
    assert_eq!(bundled_map_files().len(), on_disk);
    assert_eq!(report.bundled_maps.len(), on_disk, "{report}");
    assert!(report.is_ok(), "{report}");
    assert!(report.warnings.is_empty());
    assert!(report.hidden_warnings > 0);
    let slack = AppId::from("slack");
    assert!(store.app_map(&slack).unwrap().is_some());
}

#[test]
fn installed_apps_get_open_routines_and_hand_written_ones_win() {
    let dir = tempfile::tempdir().unwrap();
    let mut startup = user(dir.path());
    write(
        &startup.user.as_ref().unwrap().routes_dir,
        "vault.yaml",
        VAULT_OPEN,
    );
    startup.installed_apps = vec![
        app("Example Notes", "dev.example.notes"),
        app("Example Notes", "dev.example.notes"), // same bundle twice
        app("Vault", "dev.example.vault"),         // opened by vault.open
        app("Slack", "com.tinyspeck.slackmacgap"), // opened by the bundled map
        app("Example Notes Copy", "dev.example.notes2"),
        app("Bad {name}", "dev.example.bad"),
    ];
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert!(report.is_ok(), "{report}");
    assert_eq!(report.generated, 2, "{report}");

    let all = store.all_routines(Some(Status::Active)).unwrap();
    let notes = all
        .iter()
        .find(|r| r.id.as_str() == "open.dev.example.notes")
        .expect("generated routine in all_routines");
    assert_eq!(
        notes.triggers,
        [
            "open example notes",
            "launch example notes",
            "switch to example notes"
        ]
    );
    assert_eq!(notes.verb.as_deref(), Some("open"));
    assert_eq!(notes.source, Source::AppMap);
    assert!(notes.validate().iter().all(|i| !i.fatal));
    assert_eq!(
        notes.goal_predicate().unwrap().unwrap(),
        Predicate::Frontmost(AppId::from("dev.example.notes"))
    );
    assert_eq!(
        notes.routes[0].steps()[0].action.launches_app(),
        Some("dev.example.notes")
    );
    // vault.open is hand-written: no generated open (a generated quit is
    // fine, nothing hand-written quits it).
    assert!(!ids(&store).contains(&"open.dev.example.vault".to_owned()));
    assert!(!ids(&store).contains(&"open.com.tinyspeck.slackmacgap".to_owned()));

    // Time-to-done works on a generated routine.
    let rs = store
        .record_route_run(&RoutineId::from("open.dev.example.notes"), "ui#0", true, 40)
        .unwrap();
    assert_eq!(rs.runs, 1);

    // Reload with fewer apps drops the generated routine.
    startup.installed_apps.truncate(1);
    let report = store.reload(&startup).unwrap();
    assert_eq!(report.generated, 1);
    assert!(!ids(&store).contains(&"open.dev.example.notes2".to_owned()));
}

#[test]
fn a_trigger_taken_by_a_hand_written_routine_is_dropped() {
    let hand = open_routines(&[app("Mail", "com.apple.mail")], &[]);
    assert_eq!(hand.len(), 1);
    let mut taken = hand[0].clone();
    taken.id = RoutineId::from("mine.mail");
    taken.triggers = vec!["open mail".into()];
    taken.routes.clear(); // launches nothing: only the trigger clashes
    let out = open_routines(&[app("Mail", "dev.example.othermail")], &[taken]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].triggers, ["launch mail", "switch to mail"]);
}

#[test]
fn user_routines_may_be_active_and_override_a_bundled_routine() {
    let dir = tempfile::tempdir().unwrap();
    let startup = user(dir.path());
    let routes = startup.user.as_ref().unwrap().routes_dir.clone();
    write(
        &routes,
        "slack.yaml",
        r#"
id: slack.open
verb: open
triggers: ["open slack", "slack please"]
reversible: true
status: active
valid_for: { app: slack }
routes:
  - via: ui
    steps:
      - { launch: com.tinyspeck.slackmacgap, expect: 'frontmost(slack)' }
"#,
    );
    write(&routes, "empty.yaml", "# nothing here yet\n");
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert!(report.is_ok(), "{report}");
    assert_eq!(report.user_routines, [RoutineId::from("slack.open")]);
    assert_eq!(
        report.user_files.len(),
        1,
        "the comment-only file is ignored"
    );
    assert_eq!(report.overrides.len(), 1);
    assert_eq!(
        report.overrides[0].routine,
        Some(RoutineId::from("slack.open"))
    );
    assert!(report.warnings.iter().all(|w| w.message != "no goal"));

    let shown = store.all_routines(None).unwrap();
    let r = shown
        .iter()
        .find(|r| r.id.as_str() == "slack.open")
        .unwrap();
    assert!(r.triggers.contains(&"slack please".to_owned()));
    assert_eq!(r.status, Status::Active);

    // Verbose shows the "no goal" hint.
    let verbose = Startup {
        verbose: true,
        ..startup.clone()
    };
    let report = store.reload(&verbose).unwrap();
    assert!(report.warnings.iter().any(|w| w.message == "no goal"));

    // The file is removed: the bundled routine is back.
    fs::remove_file(routes.join("slack.yaml")).unwrap();
    let report = store.reload(&startup).unwrap();
    assert!(report.user_routines.is_empty());
    let shown = store.all_routines(None).unwrap();
    let r = shown
        .iter()
        .find(|r| r.id.as_str() == "slack.open")
        .unwrap();
    assert!(!r.triggers.contains(&"slack please".to_owned()));
    assert!(store
        .routine(&RoutineId::from("slack.open"))
        .unwrap()
        .is_none());
}

#[test]
fn a_broken_user_file_is_skipped_with_file_routine_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let startup = user(dir.path());
    let routes = startup.user.as_ref().unwrap().routes_dir.clone();
    write(&routes, "good.yaml", VAULT_OPEN);
    write(
        &routes,
        "bad.yaml",
        r#"
id: vault.broken
triggers: ["break {thing}"]
reversible: true
routes:
  - via: ui
    steps: [{ press: cmd+k }]
"#,
    );
    write(&routes, "garbage.yaml", "id: [unclosed\n");
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.user_routines, [RoutineId::from("vault.open")]);
    assert_eq!(report.skipped.len(), 2, "{report}");
    let bad = report
        .skipped
        .iter()
        .find(|i| i.file.ends_with("bad.yaml"))
        .unwrap();
    assert_eq!(bad.routine, Some(RoutineId::from("vault.broken")));
    assert!(bad.to_string().contains("not declared"), "{bad}");
    assert!(report
        .skipped
        .iter()
        .any(|i| i.file.ends_with("garbage.yaml")));
    assert!(!report.bundled_maps.is_empty(), "start-up goes on");
}

#[test]
fn a_user_map_replaces_the_bundled_map_of_its_app_until_removed() {
    let dir = tempfile::tempdir().unwrap();
    let startup = user(dir.path());
    let routes = startup.user.as_ref().unwrap().routes_dir.clone();
    write(
        &routes,
        "safari.yaml",
        r#"
app: safari
bundle_id: com.apple.Safari
names: [Safari]
routines:
  - id: safari.mine
    triggers: ["open my safari", "my safari"]
    reversible: true
    status: active
    routes:
      - via: ui
        steps: [{ launch: com.apple.Safari, expect: 'frontmost(safari)' }]
"#,
    );
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert!(report.is_ok(), "{report}");
    assert_eq!(report.user_maps, [AppId::from("safari")]);
    assert_eq!(report.overrides.len(), 1);
    let safari = store.app_map(&AppId::from("safari")).unwrap().unwrap();
    assert_eq!(safari.routines.len(), 1);
    assert_eq!(safari.routines[0].status, Status::Active);

    fs::remove_file(routes.join("safari.yaml")).unwrap();
    store.reload(&startup).unwrap();
    let safari = store.app_map(&AppId::from("safari")).unwrap().unwrap();
    assert!(safari
        .routines
        .iter()
        .all(|r| r.id.as_str() != "safari.mine"));
}

#[test]
fn entities_example_and_template_parse() {
    let example = include_str!("../data/entities.example.yaml");
    let (entries, issues) = parse_entities(Path::new("entities.yaml"), example);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(entries.len(), 4);
    let jack = &entries[0].1;
    assert_eq!(jack.len(), 3, "name and two aliases");
    assert_eq!(jack[1].name, "jack");
    assert_eq!(jack[0].kind, SlotType::Contact);
    assert_eq!(jack[0].ids["user_id"], "U00000001");
    assert_eq!(jack[0].resolved_by, ResolvedBy::User);
    assert_eq!(entries[2].1[0].ids["id"], "+00 000 000 000");
    assert_eq!(entries[3].1[0].ids["link"], "example://channel/00000000");

    let (entries, issues) = parse_entities(Path::new("entities.yaml"), ENTITIES_TEMPLATE);
    assert!(entries.is_empty() && issues.is_empty());
}

#[test]
fn a_bad_entity_entry_is_skipped_and_the_rest_load() {
    let text = "- { name: Ann, app: slack, kind: contact, id: U1 }\n\
                - { name: Bob, app: slack, kind: person }\n\
                - { name: Cy, app: slack, kind: contact, alias: [c] }\n";
    let (entries, issues) = parse_entities(Path::new("entities.yaml"), text);
    assert_eq!(entries.len(), 1);
    assert_eq!(issues.len(), 2);
    assert!(issues[0].message.starts_with("entry 2 (Bob): unknown kind"));
    assert!(issues[1].message.contains("unknown field \"alias\""));
}

#[test]
fn entities_load_and_a_cached_entry_never_overwrites_them() {
    let dir = tempfile::tempdir().unwrap();
    let startup = user(dir.path());
    let files = startup.user.clone().unwrap();
    fs::write(
        &files.entities_file,
        "- { name: Jack Smith, aliases: [jack], app: slack, kind: contact, id: { user_id: U1 } }\n",
    )
    .unwrap();
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.entities, 1);
    let found = store.find_entities("JACK", None, None).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].resolved_by, ResolvedBy::User);

    let cached = Entity {
        resolved_by: ResolvedBy::Api,
        last_used: Some("2026-12-15".into()),
        ..found[0].clone()
    };
    store.put_entity(&cached).unwrap();
    let found = store.find_entities("jack", None, None).unwrap();
    assert_eq!(found[0].resolved_by, ResolvedBy::User);
    assert_eq!(found[0].last_used.as_deref(), Some("2026-12-15"));

    // Reload keeps the last use; removing the entry removes it.
    store.reload(&startup).unwrap();
    let found = store.find_entities("jack", None, None).unwrap();
    assert_eq!(found[0].last_used.as_deref(), Some("2026-12-15"));
    fs::write(&files.entities_file, ENTITIES_TEMPLATE).unwrap();
    store.reload(&startup).unwrap();
    assert!(store.find_entities("jack", None, None).unwrap().is_empty());
}

#[test]
fn first_run_files_are_created_once_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let files = UserFiles::in_dir(&dir.path().join("Reflex"));
    let created = files.create_missing().unwrap();
    assert_eq!(created.len(), 2);
    assert_eq!(
        fs::read_to_string(&files.entities_file).unwrap(),
        ENTITIES_TEMPLATE
    );
    fs::write(
        &files.entities_file,
        "- { name: Mine, app: a, kind: contact }\n",
    )
    .unwrap();
    assert!(files.create_missing().unwrap().is_empty());
    assert!(fs::read_to_string(&files.entities_file)
        .unwrap()
        .contains("Mine"));
}

fn by_id<'a>(rs: &'a [reflex_types::Routine], id: &str) -> Option<&'a reflex_types::Routine> {
    rs.iter().find(|r| r.id.as_str() == id)
}

#[test]
fn installed_apps_get_quit_routines_that_never_overlap_open() {
    let apps = [app("Obsidian", "md.obsidian")];
    let open = open_routines(&apps, &[]);
    let quit = quit_routines(&apps, &[]);
    let o = by_id(&open, "open.md.obsidian").unwrap();
    let q = by_id(&quit, "quit.md.obsidian").unwrap();
    assert_eq!(
        q.triggers,
        ["quit obsidian", "close obsidian", "exit obsidian"]
    );
    assert_eq!(q.verb.as_deref(), Some("quit"));
    assert_eq!(q.status, Status::Active);
    assert_eq!(q.source, Source::AppMap);
    // Quitting asks first: irreversible, and the step declares risk "quit"
    // (the gate confirms it as `declared:quit`). Still active and valid.
    assert!(!q.reversible);
    assert!(q.validate().iter().all(|i| !i.fatal), "{:?}", q.validate());
    // No goal: "not in front" holds for a background app and would stop
    // the quit before it starts. The step always runs.
    assert!(q.goal_predicate().is_none());
    let steps = q.routes[0].steps();
    assert!(steps[0].always);
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].action,
        reflex_types::StepAction::Quit("md.obsidian".into())
    );
    assert_eq!(steps[0].risk.as_deref(), Some("quit"));
    // The generated open is unchanged: reversible, no risk.
    assert!(o.reversible);
    assert!(o.routes[0].steps().iter().all(|s| s.risk.is_none()));
    assert_eq!(q.negatives, ["open obsidian", "launch obsidian"]);
    assert_eq!(q.opposites, ["open obsidian"]);
    // "close obsidian" is a quit trigger and an open negative, never an
    // open trigger; "open obsidian" the other way round.
    for t in &q.triggers {
        assert!(!o.triggers.contains(t), "{t}");
        assert!(o.negatives.contains(t), "{t} not an open negative");
    }
    assert!(o.triggers.contains(&"open obsidian".to_owned()));
    assert!(q.negatives.contains(&"open obsidian".to_owned()));
    assert_eq!(o.opposites, ["quit obsidian", "close obsidian"]);
}

#[test]
fn no_quit_is_generated_for_reflex_finder_system_agents_or_the_fixture() {
    let apps = [
        app("Reflex", "dev.reflex.app"),
        app("Finder", "com.apple.finder"),
        app("loginwindow", "com.apple.loginwindow"),
        app("Spotlight", "com.apple.Spotlight"),
        app("Dock", "com.apple.dock"),
        app("Fixture", "dev.reflex.fixture"),
        app("Obsidian", "md.obsidian"),
    ];
    let quit = quit_routines(&apps, &[]);
    let ids: Vec<&str> = quit.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["quit.md.obsidian"]);
    // Opening them is still offered.
    assert_eq!(open_routines(&apps, &[]).len(), apps.len());
}

#[test]
fn a_hand_written_quit_wins_over_the_generated_one() {
    // A routine without slots that quits the bundle: no generated quit.
    let mut mine = quit_routines(&[app("Obsidian", "md.obsidian")], &[]).remove(0);
    mine.id = RoutineId::from("obsidian.quit");
    mine.triggers = vec!["shut obsidian".into()];
    assert!(quit_routines(&[app("Obsidian", "md.obsidian")], &[mine.clone()]).is_empty());
    // Only a trigger taken: the other phrasings are still generated.
    mine.routes.clear();
    mine.triggers = vec!["close obsidian".into()];
    let q = quit_routines(&[app("Obsidian", "dev.example.other")], &[mine]);
    assert_eq!(q[0].triggers, ["quit obsidian", "exit obsidian"]);

    // At start, the bundled chrome.quit and mail.quit win.
    let store = SqliteStore::open_in_memory().unwrap();
    let startup = Startup {
        installed_apps: vec![
            app("Google Chrome", "com.google.Chrome"),
            app("Mail", "com.apple.mail"),
            app("Obsidian", "md.obsidian"),
        ],
        ..Startup::default()
    };
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.generated_quit, 1, "{report}");
    let all = ids(&store);
    assert!(all.contains(&"quit.md.obsidian".to_owned()));
    assert!(all.contains(&"chrome.quit".to_owned()));
    assert!(!all
        .iter()
        .any(|i| i == "quit.com.google.chrome" || i == "quit.com.apple.mail"));
    let active = store.all_routines(Some(Status::Active)).unwrap();
    assert!(by_id(&active, "quit.md.obsidian").is_some());
}
