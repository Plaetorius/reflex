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

/// The open phrasings, in trigger order.
const OPEN_VERBS: [&str; 10] = [
    "open",
    "launch",
    "start",
    "switch to",
    "go to",
    "go back to",
    "back to",
    "show",
    "bring up",
    "focus",
];

/// The generated open triggers of one name: every phrasing, then the name
/// alone.
fn open_triggers(name: &str) -> Vec<String> {
    OPEN_VERBS
        .iter()
        .map(|v| format!("{v} {name}"))
        .chain([name.to_owned()])
        .collect()
}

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
                && e.as_ref().unwrap().file_name() != "phrases.yaml"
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
        app("Vault", "dev.example.vault"),         // also opened by vault.open
        app("Slack", "com.tinyspeck.slackmacgap"), // also by the bundled map
        app("Example Notes Copy", "dev.example.notes2"),
        app("Bad {name}", "dev.example.bad"),
    ];
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert!(report.is_ok(), "{report}");
    assert_eq!(report.generated, 4, "{report}");

    let all = store.all_routines(Some(Status::Active)).unwrap();
    let notes = all
        .iter()
        .find(|r| r.id.as_str() == "open.dev.example.notes")
        .expect("generated routine in all_routines");
    // "notes" is this app's distinct last word; "example" is shared with
    // "Example Notes Copy", so it is nobody's.
    let expected: Vec<String> = ["example notes", "notes"]
        .iter()
        .flat_map(|n| OPEN_VERBS.map(|v| format!("{v} {n}")))
        .chain(["example notes".to_owned(), "notes".to_owned()])
        .collect();
    assert_eq!(notes.triggers, expected);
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
    // vault.open and slack.open are hand-written: the generated opens keep
    // only the phrasings those do not have.
    let vault = all
        .iter()
        .find(|r| r.id.as_str() == "open.dev.example.vault")
        .unwrap();
    assert!(vault.triggers.contains(&"go to vault".to_owned()));
    let slack = all
        .iter()
        .find(|r| r.id.as_str() == "open.com.tinyspeck.slackmacgap")
        .unwrap();
    assert!(!slack.triggers.contains(&"open slack".to_owned()));
    assert!(slack.triggers.contains(&"focus slack".to_owned()));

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
    assert_eq!(out[0].triggers, open_triggers("mail")[1..].to_vec());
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
    // Irreversible, but the step declares no risk: the quit is a graceful
    // terminate (the app asks about unsaved work), so the gate does not
    // confirm it. Still active and valid.
    assert!(!q.reversible);
    assert!(q.validate().iter().all(|i| !i.fatal), "{:?}", q.validate());
    // Goal and check: not running (false for a background app too, so
    // the goal never skips a needed quit), with time for the app to exit.
    let not_running = Predicate::Not(Box::new(Predicate::Running(AppId::from("md.obsidian"))));
    assert_eq!(q.goal_predicate().unwrap().unwrap(), not_running);
    let steps = q.routes[0].steps();
    assert_eq!(steps.len(), 1);
    assert!(!steps[0].always);
    assert_eq!(steps[0].predicate().unwrap().unwrap(), not_running);
    assert_eq!(steps[0].timeout_ms, Some(reflex_store::QUIT_TIMEOUT_MS));
    assert_eq!(reflex_store::QUIT_TIMEOUT_MS, 5_000);
    assert_eq!(
        steps[0].action,
        reflex_types::StepAction::Quit("md.obsidian".into())
    );
    assert_eq!(steps[0].risk, None);
    // The generated open is unchanged: reversible, no risk.
    assert!(o.reversible);
    assert!(o.routes[0].steps().iter().all(|s| s.risk.is_none()));
    assert_eq!(
        q.negatives,
        [
            "open obsidian",
            "launch obsidian",
            "switch to obsidian",
            "go to obsidian"
        ]
    );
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

    // A shadow quit never answers: the generated quit keeps every trigger.
    let mut shadow = quit_routines(&[app("Obsidian", "md.obsidian")], &[]).remove(0);
    shadow.id = RoutineId::from("obsidian.quit");
    shadow.status = Status::Shadow;
    let q = quit_routines(&[app("Obsidian", "md.obsidian")], &[shadow]);
    assert_eq!(
        q[0].triggers,
        ["quit obsidian", "close obsidian", "exit obsidian"]
    );

    // At start, the bundled chrome.quit and mail.quit are shadow: the
    // generated quits answer, and the hand-written ones stay in shadow.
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
    assert_eq!(report.generated_quit, 3, "{report}");
    let all = ids(&store);
    assert!(all.contains(&"chrome.quit".to_owned()));
    let active = store.all_routines(Some(Status::Active)).unwrap();
    for id in [
        "quit.md.obsidian",
        "quit.com.google.chrome",
        "quit.com.apple.mail",
    ] {
        assert!(by_id(&active, id).is_some(), "{id}");
    }
    assert!(by_id(&active, "chrome.quit").is_none());
}

fn triggers_of(rs: &[reflex_types::Routine], id: &str) -> Vec<String> {
    by_id(rs, id)
        .map(|r| r.triggers.clone())
        .unwrap_or_default()
}

#[test]
fn an_app_with_a_qualifier_answers_to_its_short_name() {
    let apps = [app("T3 Code (Beta)", "com.t3tools.t3code")];
    let open = open_routines(&apps, &[]);
    let quit = quit_routines(&apps, &[]);
    let o = triggers_of(&open, "open.com.t3tools.t3code");
    for t in [
        "open t3 code",
        "switch to t3 code",
        "go to t3 code",
        "show t3 code",
        "bring up t3 code",
        "focus t3 code",
        "start t3 code",
        "open t3 code beta",
        "open t3",
        "go to t3",
    ] {
        assert!(o.contains(&t.to_owned()), "{t} missing from {o:?}");
    }
    // The full name comes first.
    assert_eq!(o[0], "open t3 code beta");
    assert_eq!(
        o.len(),
        33,
        "10 phrasings and the name alone x 3 names (t3 code beta, t3 code, t3)"
    );
    let q = triggers_of(&quit, "quit.com.t3tools.t3code");
    assert!(q.contains(&"quit t3 code".to_owned()));
    assert!(q.contains(&"close t3 code beta".to_owned()));
    // "go to x" is never quit, "close x" never open.
    let qr = by_id(&quit, "quit.com.t3tools.t3code").unwrap();
    assert!(qr.negatives.contains(&"go to t3 code".to_owned()));
    assert!(!q.iter().any(|t| t.starts_with("go to")));
    assert!(!o
        .iter()
        .any(|t| t.starts_with("close") || t.starts_with("quit")));
    assert!(validate_ok(
        by_id(&open, "open.com.t3tools.t3code").unwrap()
    ));
    assert!(validate_ok(qr));
}

fn validate_ok(r: &reflex_types::Routine) -> bool {
    r.validate().iter().all(|i| !i.fatal)
}

#[test]
fn a_shared_short_name_belongs_to_the_app_whose_full_name_it_is() {
    let apps = [
        app("Code", "com.microsoft.VSCode"),
        app("T3 Code (Beta)", "com.t3tools.t3code"),
        app("Code Insiders", "com.microsoft.VSCodeInsiders"),
        app("Xcode", "com.apple.dt.Xcode"),
        app("Xcode 16", "com.apple.dt.Xcode16"),
    ];
    let open = open_routines(&apps, &[]);
    let all: Vec<String> = open.iter().flat_map(|r| r.triggers.clone()).collect();
    // "code" is VS Code's own name; nothing else is ever shortened to it.
    assert!(triggers_of(&open, "open.com.microsoft.vscode").contains(&"open code".to_owned()));
    assert_eq!(all.iter().filter(|t| *t == "open code").count(), 1);
    assert!(triggers_of(&open, "open.com.t3tools.t3code").contains(&"open t3 code".to_owned()));
    // "Xcode 16" would also be "xcode": that is Xcode's full name.
    assert!(triggers_of(&open, "open.com.apple.dt.xcode").contains(&"open xcode".to_owned()));
    assert_eq!(
        triggers_of(&open, "open.com.apple.dt.xcode16"),
        open_triggers("xcode 16")
    );
}

#[test]
fn version_digits_and_punctuation_fold_into_spoken_names() {
    let apps = [
        app("iTerm2", "com.googlecode.iterm2"),
        app("Wispr-Flow", "com.electron.wispr-flow"),
        app("Foo for Mac", "dev.example.foo"),
    ];
    let open = open_routines(&apps, &[]);
    let iterm = triggers_of(&open, "open.com.googlecode.iterm2");
    assert!(iterm.contains(&"open iterm2".to_owned()));
    assert!(iterm.contains(&"open iterm".to_owned()));
    assert!(
        triggers_of(&open, "open.com.electron.wispr-flow").contains(&"open wispr flow".to_owned())
    );
    let foo = triggers_of(&open, "open.dev.example.foo");
    assert!(foo.contains(&"open foo for mac".to_owned()));
    assert!(foo.contains(&"open foo".to_owned()));
}

#[test]
fn the_bundle_file_name_is_a_name_too() {
    let mut a = app("Visual Studio Code", "com.example.vscode");
    a.path = PathBuf::from("VS Code.app");
    let open = open_routines(&[a], &[]);
    let o = triggers_of(&open, "open.com.example.vscode");
    assert_eq!(o[0], "open visual studio code");
    assert!(o.contains(&"open vs code".to_owned()));
}

#[test]
fn a_name_two_apps_share_only_by_a_qualifier_is_dropped_for_both() {
    let apps = [
        app("Foo (Beta)", "dev.example.foo.beta"),
        app("Foo (Nightly)", "dev.example.foo.nightly"),
    ];
    let open = open_routines(&apps, &[]);
    let beta = triggers_of(&open, "open.dev.example.foo.beta");
    let nightly = triggers_of(&open, "open.dev.example.foo.nightly");
    assert!(!beta.contains(&"open foo".to_owned()));
    assert!(!nightly.contains(&"open foo".to_owned()));
    assert!(beta.contains(&"open foo beta".to_owned()));
    assert!(nightly.contains(&"open foo nightly".to_owned()));

    // The report counts it; names only when verbose.
    let store = SqliteStore::open_in_memory().unwrap();
    let mut startup = Startup {
        installed_apps: apps.to_vec(),
        ..Startup::default()
    };
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.name_collisions, 1, "{report}");
    assert!(report.collided_names.is_empty());
    startup.verbose = true;
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.collided_names, ["foo"]);
}

#[test]
fn trigger_counts_stay_bounded() {
    assert_eq!(reflex_store::OPEN_PHRASINGS, OPEN_VERBS);
    // A typical app has one name: 11 open and 3 quit triggers.
    let one = [app("Slackish", "dev.example.slackish")];
    assert_eq!(open_routines(&one, &[])[0].triggers.len(), 11);
    assert_eq!(quit_routines(&one, &[])[0].triggers.len(), 3);
    // Never more than MAX_NAME_VARIANTS names per app.
    let mut many = app("Foo Bar 2 (Beta)", "dev.example.many");
    many.path = PathBuf::from("Foo Bar Two Preview.app");
    let open = open_routines(&[many], &[]);
    assert!(open[0].triggers.len() <= 11 * reflex_store::MAX_NAME_VARIANTS);
    // 110 apps: report the total for a typical spread.
    let apps: Vec<InstalledApp> = (0..110)
        .map(|i| {
            let name = if i % 10 == 0 {
                format!("App{i} Beta")
            } else {
                format!("Thing {i}x")
            };
            app(&name, &format!("dev.example.app{i}"))
        })
        .collect();
    let total: usize = open_routines(&apps, &[])
        .iter()
        .chain(&quit_routines(&apps, &[]))
        .map(|r| r.triggers.len())
        .sum();
    assert!(total <= 110 * 11 * 2, "{total}");
    eprintln!("triggers for 110 apps: {total}");
}

#[test]
fn a_hand_written_open_takes_only_its_own_triggers_and_negatives() {
    let store = SqliteStore::open_in_memory().unwrap();
    let startup = Startup {
        installed_apps: vec![
            app("Calendar", "com.apple.iCal"),
            app("Google Chrome", "com.google.Chrome"),
            app("Obsidian", "md.obsidian"),
            app("Notes", "com.apple.Notes"),
        ],
        ..Startup::default()
    };
    store.load_at_start(&startup).unwrap();
    let all = store.all_routines(None).unwrap();
    let cal = triggers_of(&all, "open.com.apple.ical");
    assert!(cal.contains(&"go to calendar".to_owned()), "{cal:?}");
    assert!(!cal.contains(&"open calendar".to_owned()));
    assert!(!cal.contains(&"switch to calendar".to_owned()));
    assert!(triggers_of(&all, "calendar.open").contains(&"open calendar".to_owned()));
    assert!(triggers_of(&all, "open.md.obsidian").contains(&"focus obsidian".to_owned()));
    assert!(triggers_of(&all, "open.com.apple.notes").contains(&"show notes".to_owned()));
    // Every trigger is unique across the active routines.
    let mut seen = std::collections::HashSet::new();
    for r in all.iter().filter(|r| r.status == Status::Active) {
        for t in &r.triggers {
            assert!(seen.insert(t.clone()), "{t} twice");
        }
    }
    // chrome.quit is shadow: it never answers, so the generated quit does.
    assert!(triggers_of(&all, "quit.com.google.chrome").contains(&"close google chrome".to_owned()));
    assert!(triggers_of(&all, "open.com.google.chrome").contains(&"go to google chrome".to_owned()));

    // A negative of the app's hand-written routines is never a generated
    // open trigger.
    let mut mine = open_routines(&[app("Vault", "dev.example.vault")], &[]).remove(0);
    mine.id = RoutineId::from("vault.today");
    mine.triggers = vec!["show today in vault".into()];
    mine.negatives = vec!["focus vault".into()];
    mine.routes.clear();
    mine.valid_for = Some(reflex_types::ValidFor {
        app: AppId::from("vault"),
        versions: None,
    });
    let mut opener = mine.clone();
    opener.id = RoutineId::from("vault.open");
    opener.triggers = vec!["open vault".into()];
    opener.negatives.clear();
    opener.routes = open_routines(&[app("Vault", "dev.example.vault")], &[])[0]
        .routes
        .clone();
    let g = open_routines(&[app("Vault", "dev.example.vault")], &[mine, opener]);
    assert_eq!(g.len(), 1);
    assert!(!g[0].triggers.contains(&"focus vault".to_owned()));
    assert!(!g[0].triggers.contains(&"open vault".to_owned()));
    assert!(g[0].triggers.contains(&"go to vault".to_owned()));
}

#[test]
fn short_names_drop_generic_words_and_use_distinct_words() {
    let mut code = app("Code", "com.microsoft.VSCode");
    code.path = PathBuf::from("Visual Studio Code.app");
    let apps = [
        app("Brave Browser", "com.brave.Browser"),
        app("Google Chrome", "com.google.Chrome"),
        app("Google Drive", "com.google.drivefs"),
        app("T3 Code (Beta)", "com.t3tools.t3code"),
        code,
        app("Obsidian", "md.obsidian"),
    ];
    let open = open_routines(&apps, &[]);
    let quit = quit_routines(&apps, &[]);
    let owner = |rs: &[reflex_types::Routine], t: &str| -> Vec<String> {
        rs.iter()
            .filter(|r| r.triggers.iter().any(|x| x == t))
            .map(|r| r.id.to_string())
            .collect()
    };
    assert_eq!(owner(&quit, "close brave"), ["quit.com.brave.browser"]);
    assert_eq!(owner(&open, "open brave"), ["open.com.brave.browser"]);
    assert_eq!(owner(&quit, "quit chrome"), ["quit.com.google.chrome"]);
    assert_eq!(owner(&open, "open drive"), ["open.com.google.drivefs"]);
    assert_eq!(owner(&quit, "close t3 code"), ["quit.com.t3tools.t3code"]);
    assert_eq!(owner(&open, "open code"), ["open.com.microsoft.vscode"]);
    assert_eq!(
        owner(&open, "open visual studio code"),
        ["open.com.microsoft.vscode"]
    );
    // Shared by two apps and the full name of neither: nobody's.
    assert!(owner(&open, "open google").is_empty());
    assert!(owner(&quit, "quit google").is_empty());
    // A first word with a digit, of one app only, names it alone.
    assert_eq!(owner(&open, "open t3"), ["open.com.t3tools.t3code"]);
    // Generic: never a name alone.
    assert!(owner(&open, "open browser").is_empty());
    // A hand-written trigger keeps its routine.
    let mut mine = open_routines(&[app("Brave Browser", "com.brave.Browser")], &[]).remove(0);
    mine.id = RoutineId::from("mine.brave");
    mine.triggers = vec!["open brave".into()];
    mine.routes.clear();
    let open = open_routines(&apps, &[mine]);
    assert!(owner(&open, "open brave").is_empty());
    assert_eq!(owner(&open, "go to brave"), ["open.com.brave.browser"]);
}

/// The active routines that answer `phrase`: it is one of their triggers
/// and none of their negatives.
fn answering<'a>(rs: &'a [reflex_types::Routine], phrase: &str) -> Vec<&'a str> {
    rs.iter()
        .filter(|r| r.status == Status::Active)
        .filter(|r| r.triggers.iter().any(|t| t == phrase))
        .filter(|r| !r.negatives.iter().any(|n| n == phrase))
        .map(|r| r.id.as_str())
        .collect()
}

#[test]
fn every_mapped_app_has_one_active_quit_answer() {
    // Every app of the repo's maps folder, installed under its first name.
    let maps = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../maps");
    let mut apps = Vec::new();
    for entry in std::fs::read_dir(&maps).unwrap() {
        let path = entry.unwrap().path();
        let is_yaml = path.extension().is_some_and(|e| e == "yaml");
        if !is_yaml || path.file_name().is_some_and(|n| n == "phrases.yaml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let map: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
        let bundle = map["bundle_id"].as_str().unwrap().to_owned();
        let name = map["names"][0].as_str().unwrap().to_owned();
        apps.push((name, bundle));
    }
    assert!(apps.len() >= 8, "{apps:?}");
    let store = SqliteStore::open_in_memory().unwrap();
    let startup = Startup {
        installed_apps: apps.iter().map(|(n, b)| app(n, b)).collect(),
        ..Startup::default()
    };
    let report = store.load_at_start(&startup).unwrap();
    assert!(report.is_ok(), "{report}");
    let all = store.all_routines(None).unwrap();
    let mut checked = 0;
    for (name, bundle) in &apps {
        if reflex_store::NO_GENERATED_QUIT.contains(&bundle.to_lowercase().as_str()) {
            continue;
        }
        let name = name.to_lowercase();
        for verb in ["quit", "close", "exit"] {
            let phrase = format!("{verb} {name}");
            let who = answering(&all, &phrase);
            assert_eq!(who.len(), 1, "{phrase}: {who:?}");
        }
        checked += 1;
    }
    // Slack, Safari, Mail, Chrome and System Settings have a shadow quit.
    assert!(checked >= 8, "{checked}");
    for (phrase, id) in [
        ("close slack", "quit.com.tinyspeck.slackmacgap"),
        ("quit slack", "quit.com.tinyspeck.slackmacgap"),
        ("close safari", "quit.com.apple.safari"),
        ("close mail", "quit.com.apple.mail"),
        ("close chrome", "quit.com.google.chrome"),
        ("close system settings", "quit.com.apple.systempreferences"),
    ] {
        assert_eq!(answering(&all, phrase), [id], "{phrase}");
    }
    // The shadow quits are kept, still shadow.
    let slack_quit = by_id(&all, "slack.quit").unwrap();
    assert_eq!(slack_quit.status, Status::Shadow);
}

#[test]
fn an_active_hand_written_quit_still_suppresses_the_generated_one() {
    let mut mine = quit_routines(&[app("Slack", "com.tinyspeck.slackmacgap")], &[]).remove(0);
    mine.id = RoutineId::from("slack.quit");
    mine.status = Status::Active;
    // slack.open's negatives do not touch the generated quit.
    let mut open = open_routines(&[app("Slack", "com.tinyspeck.slackmacgap")], &[]).remove(0);
    open.id = RoutineId::from("slack.open");
    open.negatives = vec!["quit slack".into(), "close slack".into()];
    let apps = [app("Slack", "com.tinyspeck.slackmacgap")];
    let q = quit_routines(&apps, std::slice::from_ref(&open));
    assert_eq!(q[0].triggers, ["quit slack", "close slack", "exit slack"]);
    assert!(quit_routines(&apps, &[open, mine]).is_empty());
}

#[test]
fn open_answers_to_go_back_to_and_to_the_name_alone() {
    let apps = [
        app("Slack", "com.tinyspeck.slackmacgap"),
        app("T3 Code (Beta)", "com.t3tools.t3code"),
    ];
    let open = open_routines(&apps, &[]);
    let slack = triggers_of(&open, "open.com.tinyspeck.slackmacgap");
    for t in [
        "go to slack",
        "go back to slack",
        "back to slack",
        "show slack",
        "slack",
    ] {
        assert!(slack.contains(&t.to_owned()), "{t} missing from {slack:?}");
    }
    let t3 = triggers_of(&open, "open.com.t3tools.t3code");
    for t in ["t3 code", "t3 code beta", "back to t3 code"] {
        assert!(t3.contains(&t.to_owned()), "{t} missing from {t3:?}");
    }
    // Quit never answers to the name alone.
    for r in quit_routines(&apps, &[]) {
        assert!(
            r.triggers.iter().all(|t| t.contains(' ')),
            "{:?}",
            r.triggers
        );
    }
    // A hand-written trigger of the same words wins over the name alone.
    let mut mine = open
        .iter()
        .find(|r| r.id.as_str().contains("slack"))
        .unwrap()
        .clone();
    mine.id = RoutineId::from("mine.slack");
    mine.triggers = vec!["slack".into()];
    mine.routes.clear();
    let open = open_routines(&apps, &[mine]);
    let slack = triggers_of(&open, "open.com.tinyspeck.slackmacgap");
    assert!(!slack.contains(&"slack".to_owned()), "{slack:?}");
    assert!(slack.contains(&"go back to slack".to_owned()));
}

#[test]
fn itunes_opens_and_quits_music_unless_an_itunes_is_installed() {
    let music = app("Music", "com.apple.Music");
    let apps = [music.clone(), app("Obsidian", "md.obsidian")];
    let open = open_routines(&apps, &[]);
    let quit = quit_routines(&apps, &[]);
    assert_eq!(answering(&open, "open itunes"), ["open.com.apple.music"]);
    assert_eq!(answering(&open, "itunes"), ["open.com.apple.music"]);
    assert_eq!(answering(&quit, "quit itunes"), ["quit.com.apple.music"]);
    assert_eq!(answering(&quit, "close itunes"), ["quit.com.apple.music"]);
    assert_eq!(answering(&open, "open music"), ["open.com.apple.music"]);

    let apps = [music, app("iTunes", "com.apple.iTunes")];
    let open = open_routines(&apps, &[]);
    let quit = quit_routines(&apps, &[]);
    assert_eq!(answering(&open, "open itunes"), ["open.com.apple.itunes"]);
    assert_eq!(answering(&quit, "quit itunes"), ["quit.com.apple.itunes"]);
}

#[test]
fn a_distinctive_first_word_names_one_app_and_a_shared_one_nobody() {
    let owner = |rs: &[reflex_types::Routine], t: &str| -> Vec<String> {
        rs.iter()
            .filter(|r| r.triggers.iter().any(|x| x == t))
            .map(|r| r.id.to_string())
            .collect()
    };
    // "T3 Code" alone: "t3" is its name ("go back to t3", "open t3").
    let apps = [
        app("T3 Code", "com.example.t3code"),
        app("Google Chrome", "com.google.Chrome"),
        app("The Unarchiver", "com.example.unarchiver"),
        app("Microsoft Word", "com.microsoft.Word"),
    ];
    let open = open_routines(&apps, &[]);
    assert_eq!(owner(&open, "open t3"), ["open.com.example.t3code"]);
    assert_eq!(owner(&open, "switch to t3"), ["open.com.example.t3code"]);
    // Vendor and common first words are never a name; last words still are.
    assert!(owner(&open, "open google").is_empty());
    assert!(owner(&open, "open the").is_empty());
    assert!(owner(&open, "open microsoft").is_empty());
    assert_eq!(owner(&open, "open chrome"), ["open.com.google.chrome"]);
    assert_eq!(
        owner(&open, "open unarchiver"),
        ["open.com.example.unarchiver"]
    );

    // Two apps share the first word: neither gets it.
    let apps = [
        app("T3 Code", "com.example.t3code"),
        app("T3 Chat", "com.example.t3chat"),
    ];
    let open = open_routines(&apps, &[]);
    assert!(owner(&open, "open t3").is_empty());
    assert_eq!(owner(&open, "open t3 code"), ["open.com.example.t3code"]);
    assert_eq!(owner(&open, "open t3 chat"), ["open.com.example.t3chat"]);

    // A number alone is never a name.
    let open = open_routines(&[app("2048 Game", "com.example.game")], &[]);
    assert!(owner(&open, "open 2048").is_empty());
}

/// A fixture `.app` bundle in `dir` whose `Info.plist` holds `extra`.
fn fixture_bundle(dir: &Path, name: &str, bundle_id: &str, extra: &str) -> InstalledApp {
    let path = dir.join(format!("{name}.app"));
    fs::create_dir_all(path.join("Contents")).unwrap();
    fs::write(
        path.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{bundle_id}</string><key>CFBundleName</key><string>{name}</string>{extra}</dict></plist>"#
        ),
    )
    .unwrap();
    InstalledApp {
        name: name.into(),
        bundle_id: bundle_id.into(),
        path,
    }
}

#[test]
fn agent_and_background_only_apps_get_no_open_or_quit() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let startup = Startup {
        installed_apps: vec![
            fixture_bundle(d, "Plain", "dev.example.plain", ""),
            fixture_bundle(
                d,
                "Off",
                "dev.example.off",
                "<key>LSUIElement</key><false/><key>LSBackgroundOnly</key><string>NO</string>",
            ),
            fixture_bundle(
                d,
                "Agent",
                "dev.example.agent",
                "<key>LSUIElement</key><true/>",
            ),
            fixture_bundle(
                d,
                "Agent One",
                "dev.example.agentone",
                "<key>LSUIElement</key><string>1</string>",
            ),
            fixture_bundle(
                d,
                "Agent Yes",
                "dev.example.agentyes",
                "<key>LSUIElement</key><string>YES</string>",
            ),
            fixture_bundle(
                d,
                "Agent Int",
                "dev.example.agentint",
                "<key>LSUIElement</key><integer>1</integer>",
            ),
            fixture_bundle(
                d,
                "Daemon",
                "dev.example.daemon",
                "<key>LSBackgroundOnly</key><true/>",
            ),
            fixture_bundle(
                d,
                "Daemon Yes",
                "dev.example.daemonyes",
                "<key>LSBackgroundOnly</key><string>yes</string>",
            ),
            // No bundle on disk: the caller's list stands.
            app("Elsewhere", "dev.example.elsewhere"),
        ],
        ..Startup::default()
    };
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_at_start(&startup).unwrap();
    assert_eq!(report.generated, 3, "{report}");
    assert_eq!(report.generated_quit, 3, "{report}");
    let mut app_ids: Vec<String> = store
        .generated_routines()
        .into_iter()
        .map(|r| r.id.to_string())
        .filter(|id| id.starts_with("open.dev.example.") || id.starts_with("quit.dev.example."))
        .collect();
    app_ids.sort();
    assert_eq!(
        app_ids,
        [
            "open.dev.example.elsewhere",
            "open.dev.example.off",
            "open.dev.example.plain",
            "quit.dev.example.elsewhere",
            "quit.dev.example.off",
            "quit.dev.example.plain",
        ]
    );
}

/// A phrase lowered, punctuation a word break, spaces single.
fn fold(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn settings_panes_load_as_active_system_routes_without_risk_or_collision() {
    let panes = [
        "wifi",
        "bluetooth",
        "network",
        "sound",
        "displays",
        "notifications",
        "focus",
        "battery",
        "keyboard",
        "trackpad",
        "appearance",
        "privacy_security",
        "general",
        "accessibility",
    ];
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_at_start(&Startup {
            installed_apps: vec![app("System Settings", "com.apple.systempreferences")],
            ..Startup::default()
        })
        .unwrap();
    assert!(report.is_ok(), "{report}");
    let all = store.all_routines(None).unwrap();
    let front = Predicate::Frontmost(AppId::from("system_settings"));
    for pane in panes {
        let id = format!("system_settings.{pane}");
        let r = by_id(&all, &id).unwrap_or_else(|| panic!("{id} not loaded"));
        assert_eq!(r.status, Status::Active, "{id}");
        assert!(r.reversible, "{id}");
        assert!(r.slots.is_empty(), "{id}");
        // The goal names the pane by the window title, after System
        // Settings in front: "in front" alone holds whichever pane is open.
        match r.goal_predicate().unwrap().unwrap() {
            Predicate::All(parts) => {
                assert_eq!(parts[0], front, "{id}");
                assert!(format!("{:?}", parts[1]).contains("WindowTitle"), "{id}");
            }
            other => panic!("{id}: {other:?}"),
        }
        assert!(
            r.validate().iter().all(|i| !i.fatal),
            "{id}: {:?}",
            r.validate()
        );
        // One link to a System Settings pane, no other step, no risk.
        assert_eq!(r.routes.len(), 1, "{id}");
        match &r.routes[0] {
            reflex_types::Route::Link { open, then, .. } => {
                assert!(
                    open.starts_with("x-apple.systempreferences:com.apple."),
                    "{id}: {open}"
                );
                assert!(then.is_empty(), "{id}");
            }
            other => panic!("{id}: {other:?}"),
        }
        assert!(r.routes[0].steps().iter().all(|s| s.risk.is_none()), "{id}");
        // No other routine has one of its triggers.
        for t in &r.triggers {
            let n = fold(t);
            let others: Vec<&str> = all
                .iter()
                .filter(|o| o.id != r.id)
                .filter(|o| o.triggers.iter().any(|ot| fold(ot) == n))
                .map(|o| o.id.as_str())
                .collect();
            assert!(others.is_empty(), "{id}: {t:?} also in {others:?}");
        }
    }
    // "do not disturb" opens the Focus pane; turning it on or off is a
    // negative, never a trigger.
    let focus = by_id(&all, "system_settings.focus").unwrap();
    assert!(focus.triggers.iter().any(|t| t == "do not disturb"));
    for n in ["turn on do not disturb", "turn off do not disturb"] {
        assert!(focus.negatives.iter().any(|x| x == n), "{n}");
        assert!(
            all.iter().all(|r| !r.triggers.iter().any(|t| t == n)),
            "{n}"
        );
    }
}
