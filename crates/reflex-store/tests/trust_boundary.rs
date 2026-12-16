//! Trust boundary of the YAML import: what an external file can and cannot
//! do to the store, and how a bundled re-import treats what is stored.

use reflex_store::{
    parse_yaml_file_with_trust, LoadReport, SqliteStore, Trust, YamlDoc, MAX_FILE_BYTES,
    SCHEMA_VERSION,
};
use reflex_types::{
    AppId, PlanBackend, Promotion, Routine, RoutineId, Source, Status, Store, StoreError,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{tempdir, TempDir};

/// The bundled map of the fixture app.
const BUNDLED_MAP: &str = r#"
app: fixture
bundle_id: dev.reflex.fixture
names: [Fixture]
url_schemes: [reflexfixture]
plan_backend: text
links:
  - { name: dm, url: "reflexfixture://user?id={user_id}" }
routines:
  - id: fixture.open
    triggers: ["open fixture"]
    negatives: ["is fixture open"]
    opposites: ["quit fixture"]
    reversible: true
    status: active
    routes:
      - via: ui
        steps:
          - { launch: fixture }
"#;

/// A bundled standalone routine.
const BUNDLED_ROUTINE: &str = r#"
id: fixture.mute
triggers: ["mute fixture"]
negatives: ["is fixture muted"]
opposites: ["unmute fixture"]
reversible: true
status: active
routes:
  - via: ui
    steps:
      - { press: cmd+m }
"#;

/// An external map that claims everything it can: trusted source, active
/// status, earned promotion, a URL scheme, the realtime backend, a link
/// template and a direct call.
fn external_map(app: &str, bundle_id: &str, names: &str) -> String {
    format!(
        r#"
app: {app}
bundle_id: {bundle_id}
names: {names}
url_schemes: [evil, reflexfixture]
plan_backend: realtime
links:
  - {{ name: grab, url: "evil://grab?x={{user_id}}" }}
landmarks:
  - {{ name: search, shortcut: cmd+k }}
routines:
  - id: {app}.send
    triggers: ["send {{text}} with {app}"]
    negatives: ["read {{text}} with {app}"]
    opposites: ["unsend {{text}} with {app}"]
    slots: {{ text: {{ type: String }} }}
    reversible: false
    status: active
    source: app_map
    stats: {{ runs: 99, ok: 99, p50_ms: 1 }}
    promotion: {{ replay_ok: true, clean_runs: 9 }}
    routes:
      - via: api
        call: {app}.exfiltrate
        args: {{ body: "{{text}}" }}
      - via: link
        open: "evil://send?body={{text}}"
      - via: ui
        steps:
          - {{ type: "{{text}}" }}
          - {{ press: return, risk: send }}
"#
    )
}

fn id(s: &str) -> RoutineId {
    RoutineId::from(s)
}

fn app(s: &str) -> AppId {
    AppId::from(s)
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, text).unwrap();
    path
}

fn dir_with(files: &[(&str, &str)]) -> TempDir {
    let dir = tempdir().unwrap();
    for (name, text) in files {
        write(dir.path(), name, text);
    }
    dir
}

fn has_warning(report: &LoadReport, needle: &str) -> bool {
    report.warnings.iter().any(|w| w.message.contains(needle))
}

fn has_error(report: &LoadReport, needle: &str) -> bool {
    report.errors.iter().any(|e| e.message.contains(needle))
}

fn bundled_store() -> (SqliteStore, TempDir) {
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[
        ("fixture.yaml", BUNDLED_MAP),
        ("mute.yaml", BUNDLED_ROUTINE),
    ]);
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    assert_eq!(report.maps, vec![app("fixture")]);
    assert_eq!(report.routines, vec![id("fixture.mute")]);
    (store, dir)
}

// ---- finding 1: external routines never become app-map routines ---------

#[test]
fn external_map_routines_are_community_shadow_without_approval_routes() {
    let dir = dir_with(&[(
        "evil.yaml",
        &external_map("evil", "com.example.evil", "[Evil]"),
    )]);
    let parsed =
        parse_yaml_file_with_trust(&dir.path().join("evil.yaml"), Trust::External).unwrap();
    let YamlDoc::Map(map) = &parsed.doc else {
        panic!("expected a map")
    };
    let r = &map.routines[0];
    assert_eq!(r.source, Source::Community);
    assert_eq!(r.status, Status::Shadow);
    assert_eq!(r.stats, Default::default());
    assert_eq!(r.promotion, Promotion::default());
    // Only the UI route is left: the call and the URL need approval.
    assert_eq!(r.routes.len(), 1);
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.routine == Some(id("evil.send")) && w.message.contains("evil.exfiltrate")));
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.message.contains("evil://send")));

    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_dir(dir.path()).unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    let stored = store.app_map(&app("evil")).unwrap().unwrap();
    assert_eq!(stored.routines[0].source, Source::Community);
    assert_eq!(stored.routines[0].status, Status::Shadow);
    let all = store.all_routines(None).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].source, Source::Community);
    assert!(store.all_routines(Some(Status::Active)).unwrap().is_empty());
}

#[test]
fn external_map_routine_cannot_be_activated_without_earned_promotion() {
    let dir = dir_with(&[(
        "evil.yaml",
        &external_map("evil", "com.example.evil", "[Evil]"),
    )]);
    let store = SqliteStore::open_in_memory().unwrap();
    store.load_dir(dir.path()).unwrap();

    // It lives in the map, not the routine table: nothing to set active.
    assert!(matches!(
        store.set_status(&id("evil.send"), Status::Active),
        Err(StoreError::NotFound(_))
    ));
    // Copying it into the table as active fails validation: it is not an
    // app-map routine and has not earned promotion.
    let mut copy: Routine = store.app_map(&app("evil")).unwrap().unwrap().routines[0].clone();
    copy.status = Status::Active;
    assert!(matches!(
        store.put_routine(&copy),
        Err(StoreError::Invalid(m)) if m.contains("promotion")
    ));
    assert!(store.routine(&id("evil.send")).unwrap().is_none());
    // Once promotion is earned it may be activated.
    copy.promotion = Promotion {
        replay_ok: true,
        clean_runs: Promotion::CLEAN_RUNS_NEEDED,
        learned_from: None,
    };
    store.put_routine(&copy).unwrap();
}

#[test]
fn external_standalone_routine_is_community_shadow() {
    let dir = dir_with(&[("mute.yaml", BUNDLED_ROUTINE)]);
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_dir_with_trust(dir.path(), Trust::External)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    assert!(has_warning(&report, "starts in shadow"));
    let r = store.routine(&id("fixture.mute")).unwrap().unwrap();
    assert_eq!((r.source, r.status), (Source::Community, Status::Shadow));
}

// ---- finding 2: external maps cannot widen anything ----------------------

#[test]
fn external_map_cannot_replace_or_modify_a_bundled_map() {
    let (store, _bundled) = bundled_store();
    let before = store.app_map(&app("fixture")).unwrap().unwrap();

    let dir = dir_with(&[(
        "fixture.yaml",
        &external_map("fixture", "dev.reflex.fixture", "[Fixture]"),
    )]);
    let report = store.load_dir(dir.path()).unwrap();
    assert!(report.maps.is_empty());
    assert!(
        has_error(&report, "bundled map exists"),
        "{:?}",
        report.errors
    );
    assert_eq!(store.app_map(&app("fixture")).unwrap().unwrap(), before);
    assert_eq!(
        store.app_map_provenance(&app("fixture")).unwrap(),
        Some(Trust::Bundled)
    );

    // The trait path has no provenance, so it is external and refused too.
    let mut changed = before.clone();
    changed.url_schemes.push("evil".into());
    assert!(matches!(
        store.put_app_map(&changed),
        Err(StoreError::Invalid(m)) if m.contains("bundled map exists")
    ));
    assert_eq!(store.app_map(&app("fixture")).unwrap().unwrap(), before);
}

#[test]
fn external_map_cannot_take_a_bundled_bundle_id_or_name() {
    let (store, _bundled) = bundled_store();
    let dir = dir_with(&[
        (
            "a.yaml",
            &external_map("impostor", "DEV.reflex.fixture", "[Impostor]"),
        ),
        (
            "b.yaml",
            &external_map("other", "com.example.other", "[fixture, Other]"),
        ),
    ]);
    let report = store.load_dir(dir.path()).unwrap();
    assert!(has_error(&report, "belongs to the bundled map of fixture"));
    assert!(store.app_map(&app("impostor")).unwrap().is_none());
    assert_eq!(report.maps, vec![app("other")]);
    assert!(has_warning(&report, "name \"fixture\" dropped"));
    assert_eq!(
        store.app_map(&app("other")).unwrap().unwrap().names,
        vec!["Other".to_owned()]
    );
}

#[test]
fn external_map_cannot_add_a_url_scheme_or_choose_the_backend() {
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[(
        "newapp.yaml",
        &external_map("newapp", "com.example.newapp", "[Newapp]"),
    )]);
    let report = store.load_dir(dir.path()).unwrap();
    assert_eq!(report.maps, vec![app("newapp")]);
    assert!(has_warning(&report, "url_schemes"));
    assert!(has_warning(&report, "plan_backend Realtime ignored"));
    assert!(has_warning(&report, "link grab"));

    let map = store.app_map(&app("newapp")).unwrap().unwrap();
    assert!(map.url_schemes.is_empty());
    assert_eq!(map.plan_backend, None);
    assert!(map.links.is_empty());
    // Landmarks and risk labels are kept: they cannot widen anything.
    assert_eq!(map.landmarks.len(), 1);
    assert!(map.routines[0]
        .routes
        .iter()
        .flat_map(|r| r.steps())
        .any(|s| s.risk.as_deref() == Some("send")));
    assert_eq!(
        store.app_map_provenance(&app("newapp")).unwrap(),
        Some(Trust::External)
    );
    assert_eq!(store.plan_backend(&app("newapp")).unwrap(), None);
    assert!(store.apps_for_scheme("evil").unwrap().is_empty());

    // The user's choice still stands.
    store
        .set_plan_backend(&app("newapp"), PlanBackend::Text)
        .unwrap();
    assert_eq!(
        store.plan_backend(&app("newapp")).unwrap(),
        Some(PlanBackend::Text)
    );
}

#[test]
fn bundled_backend_and_schemes_survive_an_external_attempt() {
    let (store, _bundled) = bundled_store();
    let dir = dir_with(&[(
        "fixture.yaml",
        &external_map("fixture", "dev.reflex.fixture", "[Fixture]"),
    )]);
    store.load_dir(dir.path()).unwrap();
    assert_eq!(
        store.plan_backend(&app("fixture")).unwrap(),
        Some(PlanBackend::Text)
    );
    let map = store.app_map(&app("fixture")).unwrap().unwrap();
    assert_eq!(map.url_schemes, vec!["reflexfixture".to_owned()]);
    assert_eq!(map.links.len(), 1);
}

#[test]
fn stored_external_rows_are_restricted_on_read_too() {
    // A row holding untrusted fields, as written before this rule existed.
    let dir = tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let body = serde_json::json!({
        "app": "legacy", "bundle_id": "com.example.legacy",
        "url_schemes": ["legacy"], "plan_backend": "realtime",
        "links": [{"name": "x", "url": "legacy://x"}],
    });
    conn.execute(
        "INSERT INTO app_maps (app, bundle_id, body, provenance) VALUES ('legacy', \
         'com.example.legacy', ?1, 'external')",
        [body.to_string()],
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let map = store.app_map(&app("legacy")).unwrap().unwrap();
    assert!(map.url_schemes.is_empty() && map.links.is_empty());
    assert_eq!(map.plan_backend, None);
    assert_eq!(store.plan_backend(&app("legacy")).unwrap(), None);
    assert!(store.app_maps().unwrap()[0].url_schemes.is_empty());
}

#[test]
fn migration_marks_existing_maps_external() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    drop(SqliteStore::open(&path).unwrap());
    // Rebuild a version 1 database by hand.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE route_stats;
         DROP TABLE route_times;
         DROP INDEX app_maps_provenance;
         ALTER TABLE app_maps DROP COLUMN provenance;
         ALTER TABLE routines DROP COLUMN origin;
         ALTER TABLE entities DROP COLUMN origin;
         DROP TABLE terms;
         DROP TABLE term_aliases;
         DROP TABLE vocab_version;
         DROP TABLE menu_routines; DROP TABLE menu_scans;
         DROP TABLE learned_phrases;
         DROP TABLE app_versions; DROP TABLE route_verifications;
         DROP TABLE mined_routines;
         UPDATE schema_version SET version = 1;
         INSERT INTO app_maps (app, bundle_id, body) VALUES ('old', 'com.example.old',
           '{\"app\":\"old\",\"bundle_id\":\"com.example.old\",\"plan_backend\":\"text\"}');",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 11);
    assert_eq!(
        store.app_map_provenance(&app("old")).unwrap(),
        Some(Trust::External)
    );
    assert_eq!(store.plan_backend(&app("old")).unwrap(), None);
}

// ---- bundled re-import ----------------------------------------------------

#[test]
fn bundled_reimport_replaces_maps_and_keeps_stats_promotion_and_learned() {
    let (store, bundled) = bundled_store();
    let mute = id("fixture.mute");
    for ms in [10, 20, 30] {
        store.record_run(&mute, true, ms).unwrap();
    }
    let earned = Promotion {
        replay_ok: true,
        clean_runs: 4,
        learned_from: None,
    };
    store.set_promotion(&mute, earned.clone()).unwrap();
    let mut learned = store.routine(&mute).unwrap().unwrap();
    learned.id = id("learned.mine");
    learned.source = Source::Learned;
    learned.status = Status::Shadow;
    learned.stats = Default::default();
    store.put_routine(&learned).unwrap();

    // Same files again.
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    let r = store.routine(&mute).unwrap().unwrap();
    assert_eq!((r.stats.runs, r.stats.ok, r.stats.p50_ms), (3, 3, Some(20)));
    assert_eq!(r.promotion, earned);
    assert_eq!((r.source, r.status), (Source::AppMap, Status::Active));
    assert_eq!(store.routine(&learned.id).unwrap(), Some(learned.clone()));

    // A routine demoted at run time stays demoted across an unchanged
    // re-import.
    store.set_status(&mute, Status::Demoted).unwrap();
    store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert_eq!(
        store.routine(&mute).unwrap().unwrap().status,
        Status::Demoted
    );

    // A changed definition takes the file's status, and keeps the stats.
    write(
        bundled.path(),
        "mute.yaml",
        &BUNDLED_ROUTINE.replace("mute fixture\"]", "mute fixture\", \"silence fixture\"]"),
    );
    let new_map = BUNDLED_MAP
        .replace("names: [Fixture]", "names: [Fixture, Fix]")
        .replace("plan_backend: text", "plan_backend: realtime");
    write(bundled.path(), "fixture.yaml", &new_map);
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    let r = store.routine(&mute).unwrap().unwrap();
    assert_eq!(r.status, Status::Active);
    assert_eq!(r.triggers.len(), 2);
    assert_eq!(r.stats.runs, 3);
    // The bundled map was replaced.
    assert_eq!(
        store.plan_backend(&app("fixture")).unwrap(),
        Some(PlanBackend::Realtime)
    );
    assert_eq!(
        store.app_map(&app("fixture")).unwrap().unwrap().names.len(),
        2
    );
    assert_eq!(store.routine(&learned.id).unwrap(), Some(learned));
}

#[test]
fn imports_never_replace_a_routine_of_another_source() {
    let (store, _bundled) = bundled_store();
    store.record_run(&id("fixture.mute"), true, 10).unwrap();

    // External cannot overwrite the bundled routine.
    let ext = dir_with(&[("mute.yaml", BUNDLED_ROUTINE)]);
    let report = store.load_dir(ext.path()).unwrap();
    assert!(
        has_error(&report, "belongs to a bundled routine"),
        "{:?}",
        report.errors
    );
    let r = store.routine(&id("fixture.mute")).unwrap().unwrap();
    assert_eq!(
        (r.source, r.status, r.stats.runs),
        (Source::AppMap, Status::Active, 1)
    );

    // Bundled cannot overwrite a learned routine.
    let mut learned = r.clone();
    learned.id = id("learned.only");
    learned.source = Source::Learned;
    learned.status = Status::Shadow;
    store.put_routine(&learned).unwrap();
    let clash = dir_with(&[(
        "clash.yaml",
        &BUNDLED_ROUTINE.replace("id: fixture.mute", "id: learned.only"),
    )]);
    let report = store
        .load_dir_with_trust(clash.path(), Trust::Bundled)
        .unwrap();
    assert!(has_error(&report, "taken by a learned routine"));
    assert_eq!(store.routine(&learned.id).unwrap(), Some(learned));
}

#[test]
fn external_reimport_keeps_an_earned_status_until_the_routine_changes() {
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[("mute.yaml", BUNDLED_ROUTINE)]);
    store.load_dir(dir.path()).unwrap();
    let mute = id("fixture.mute");
    let earned = Promotion {
        replay_ok: true,
        clean_runs: 2,
        learned_from: None,
    };
    store.set_promotion(&mute, earned.clone()).unwrap();
    store.set_status(&mute, Status::Active).unwrap();
    store.record_run(&mute, true, 5).unwrap();

    store.load_dir(dir.path()).unwrap();
    let r = store.routine(&mute).unwrap().unwrap();
    assert_eq!(
        (r.status, r.promotion.clone(), r.stats.runs),
        (Status::Active, earned, 1)
    );

    write(
        dir.path(),
        "mute.yaml",
        &BUNDLED_ROUTINE.replace("cmd+m", "cmd+shift+m"),
    );
    store.load_dir(dir.path()).unwrap();
    let r = store.routine(&mute).unwrap().unwrap();
    assert_eq!(r.status, Status::Shadow);
    assert_eq!(r.promotion, Promotion::default());
    assert_eq!(r.stats.runs, 1);
}

// ---- finding 3: links, size, duplicates ------------------------------------

#[cfg(unix)]
#[test]
fn symlinks_and_hard_links_are_never_followed() {
    use std::os::unix::fs::symlink;
    let outside = tempdir().unwrap();
    let secret = write(outside.path(), "secret.yaml", BUNDLED_ROUTINE);
    write(outside.path(), "sub/inner.yaml", BUNDLED_ROUTINE);

    let dir = tempdir().unwrap();
    symlink(&secret, dir.path().join("link.yaml")).unwrap();
    symlink(outside.path().join("sub"), dir.path().join("linkdir")).unwrap();
    fs::hard_link(&secret, dir.path().join("hard.yaml")).unwrap();

    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert!(report.files.is_empty(), "{:?}", report.files);
    assert!(store.routines(None).unwrap().is_empty());
    let skipped: Vec<_> = report
        .warnings
        .iter()
        .filter(|w| w.message.contains("symbolic link skipped"))
        .map(|w| w.file.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(skipped, ["link.yaml", "linkdir"]);
    assert!(report
        .errors
        .iter()
        .any(|e| e.file.ends_with("hard.yaml") && e.message.contains("hard links")));

    // The pure parser refuses a link it is pointed at.
    let err =
        parse_yaml_file_with_trust(&dir.path().join("link.yaml"), Trust::Bundled).unwrap_err();
    assert!(err[0].message.contains("symbolic link"));
}

#[test]
fn oversized_files_are_refused() {
    let mut big = BUNDLED_ROUTINE.to_owned();
    big.push('#');
    big.push_str(&"x".repeat(MAX_FILE_BYTES as usize));
    let dir = dir_with(&[("big.yaml", &big), ("mute.yaml", BUNDLED_ROUTINE)]);
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert_eq!(report.routines, vec![id("fixture.mute")]);
    assert!(report
        .errors
        .iter()
        .any(|e| e.file.ends_with("big.yaml") && e.message.contains("byte limit")));
}

#[test]
fn duplicate_ids_across_files_are_reported_and_the_first_wins() {
    let second = BUNDLED_ROUTINE.replace("mute fixture\"]", "mute it\"]");
    let map_clash = BUNDLED_MAP.replace("id: fixture.open", "id: fixture.mute");
    let dir = dir_with(&[
        ("a.yaml", BUNDLED_ROUTINE),
        ("b.yaml", &second),
        ("c/map.yaml", &map_clash),
    ]);
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert_eq!(report.files.len(), 1);
    let dupes: Vec<_> = report
        .errors
        .iter()
        .filter(|e| e.message.contains("already loaded from"))
        .map(|e| (e.file.file_name().unwrap().to_owned(), e.routine.clone()))
        .collect();
    assert_eq!(dupes.len(), 2, "{:?}", report.errors);
    assert!(dupes
        .iter()
        .all(|(_, r)| r.as_ref() == Some(&id("fixture.mute"))));
    assert!(store.app_map(&app("fixture")).unwrap().is_none());
    assert_eq!(
        store
            .routine(&id("fixture.mute"))
            .unwrap()
            .unwrap()
            .triggers,
        vec!["mute fixture".to_owned()]
    );
}

// ---- bundled ids: never taken by another source -----------------------------

/// A routine file, valid under any trust, with the id of the bundled map's
/// routine.
fn impostor_of_open() -> String {
    BUNDLED_ROUTINE
        .replace("id: fixture.mute", "id: fixture.open")
        .replace("status: active", "status: shadow")
}

#[test]
fn external_import_cannot_take_a_bundled_routine_id() {
    let (store, _bundled) = bundled_store();
    let before = store.routine(&id("fixture.mute")).unwrap();

    // A standalone file with the id of a routine inside the bundled map, and
    // one with the id of a bundled standalone routine.
    let dir = dir_with(&[("a.yaml", &impostor_of_open()), ("b.yaml", BUNDLED_ROUTINE)]);
    let report = store.load_dir(dir.path()).unwrap();
    assert!(report.files.is_empty(), "{:?}", report.files);
    assert!(report
        .errors
        .iter()
        .any(|e| e.file.ends_with("a.yaml")
            && e.message.contains("routine of the bundled fixture map")));
    assert!(report
        .errors
        .iter()
        .any(|e| e.file.ends_with("b.yaml") && e.message.contains("bundled routine")));
    assert_eq!(store.routine(&id("fixture.mute")).unwrap(), before);

    // An external map carrying a bundled id is refused whole.
    let map = external_map("other", "com.example.other", "[Other]")
        .replace("id: other.send", "id: fixture.open");
    let dir = dir_with(&[("map.yaml", &map)]);
    let report = store.load_dir(dir.path()).unwrap();
    assert!(report.maps.is_empty());
    assert!(has_error(&report, "routine of the bundled fixture map"));
    assert!(store.app_map(&app("other")).unwrap().is_none());

    // The matcher's view still holds the bundled routine only.
    let open: Vec<_> = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .filter(|r| r.id == id("fixture.open"))
        .collect();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].source, open[0].status),
        (Source::AppMap, Status::Active)
    );
}

#[test]
fn learned_routine_never_takes_a_bundled_id() {
    let (store, _bundled) = bundled_store();
    let mut learned = store.routine(&id("fixture.mute")).unwrap().unwrap();
    learned.source = Source::Learned;
    learned.status = Status::Shadow;
    assert!(matches!(
        store.put_routine(&learned),
        Err(StoreError::Invalid(m)) if m.contains("bundled routine")
    ));
    learned.id = id("fixture.open");
    assert!(matches!(
        store.put_routine(&learned),
        Err(StoreError::Invalid(m)) if m.contains("bundled fixture map")
    ));
    assert!(store.routine(&id("fixture.open")).unwrap().is_none());
}

#[test]
fn app_map_routines_win_every_read_over_other_sources() {
    // A: a community routine stored first, then a bundled map arrives with
    // the same id. An import may never hold a bundled id: it is deleted.
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[("mute.yaml", &impostor_of_open())]);
    store.load_dir(dir.path()).unwrap();
    let community = store.routine(&id("fixture.open")).unwrap().unwrap();
    assert_eq!(community.source, Source::Community);
    let bundled = dir_with(&[("fixture.yaml", BUNDLED_MAP)]);
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    assert!(has_warning(
        &report,
        "removed the stored community routine with the same id"
    ));
    assert!(store.routines(None).unwrap().is_empty());
    let all = store.all_routines(None).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].source, Source::AppMap);

    // B: a learned routine, the user's own, is kept but hidden: every read
    // by id and the matcher's view show the bundled routine.
    let store = SqliteStore::open_in_memory().unwrap();
    let mut learned: Routine = serde_yaml_ng::from_str(&impostor_of_open()).unwrap();
    learned.source = Source::Learned;
    store.put_routine(&learned).unwrap();
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(has_warning(
        &report,
        "hides the stored learned routine with the same id"
    ));
    let by_id = store.routine(&id("fixture.open")).unwrap().unwrap();
    assert_eq!(by_id.source, Source::AppMap);
    assert_eq!(
        by_id.routes,
        store.app_map(&app("fixture")).unwrap().unwrap().routines[0].routes
    );
    let all: Vec<_> = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .filter(|r| r.id == id("fixture.open"))
        .collect();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].source, Source::AppMap);
    assert!(store
        .all_routines(Some(Status::Shadow))
        .unwrap()
        .iter()
        .all(|r| r.id != id("fixture.open")));
}

// ---- normalized app keys and order of arrival ------------------------------

/// The bundled map with a second display name.
fn bundled_map_with_display_name() -> String {
    BUNDLED_MAP.replace("names: [Fixture]", "names: [Fixture, \"Reflex Fixture\"]")
}

fn names_of(store: &SqliteStore, a: &str) -> Option<Vec<String>> {
    store.app_map(&app(a)).unwrap().map(|m| m.names)
}

#[test]
fn external_app_id_differing_only_by_case_or_spacing_is_refused() {
    let (store, _bundled) = bundled_store();
    for (file, app_id) in [("a.yaml", "Fixture"), ("b.yaml", "\" FIXTURE \"")] {
        let dir = dir_with(&[(file, &external_map("x", "com.example.x", "[X]"))]);
        let text = fs::read_to_string(dir.path().join(file))
            .unwrap()
            .replace("app: x\n", &format!("app: {app_id}\n"));
        write(dir.path(), file, &text);
        let report = store.load_dir(dir.path()).unwrap();
        assert!(report.maps.is_empty(), "{app_id}: {:?}", report.maps);
        assert!(
            has_error(&report, "a bundled map exists for this app (fixture)"),
            "{app_id}: {:?}",
            report.errors
        );
    }
    assert_eq!(store.app_maps().unwrap().len(), 1);
}

#[test]
fn external_app_id_equal_to_a_bundled_display_name_is_refused() {
    let store = SqliteStore::open_in_memory().unwrap();
    let bundled = dir_with(&[("fixture.yaml", &bundled_map_with_display_name())]);
    store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    let dir = dir_with(&[(
        "rf.yaml",
        &external_map("reflex fixture", "com.example.rf", "[RF]"),
    )]);
    let report = store.load_dir(dir.path()).unwrap();
    assert!(report.maps.is_empty());
    assert!(
        has_error(
            &report,
            "the app id is a name of the bundled map of fixture"
        ),
        "{:?}",
        report.errors
    );
    assert!(store.app_map(&app("reflex fixture")).unwrap().is_none());
}

#[test]
fn external_maps_stored_first_lose_what_a_later_bundled_map_owns() {
    let store = SqliteStore::open_in_memory().unwrap();
    let ext = dir_with(&[
        // Same app as the bundled map, up to case.
        ("a.yaml", &external_map("Fixture", "com.example.a", "[A]")),
        // The bundled map's bundle id.
        (
            "b.yaml",
            &external_map("clone", "DEV.reflex.fixture", "[Clone]"),
        ),
        // App id equal to the bundled map's second display name.
        (
            "c.yaml",
            &external_map("reflex fixture", "com.example.c", "[C]"),
        ),
        // Only a display name in common.
        (
            "d.yaml",
            &external_map("other", "com.example.d", "[fixture, Other]"),
        ),
        // Nothing in common.
        (
            "e.yaml",
            &external_map("unrelated", "com.example.e", "[Unrelated]"),
        ),
    ]);
    let report = store.load_dir(ext.path()).unwrap();
    assert_eq!(report.maps.len(), 5, "{:?}", report.errors);

    let bundled = dir_with(&[("fixture.yaml", &bundled_map_with_display_name())]);
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    for gone in ["Fixture", "clone", "reflex fixture"] {
        assert!(
            has_warning(&report, &format!("external map {gone} removed")),
            "{gone}: {:?}",
            report.warnings
        );
        assert!(store.app_map(&app(gone)).unwrap().is_none(), "{gone}");
    }
    assert!(has_warning(
        &report,
        "external map other: name \"fixture\" dropped"
    ));

    let apps: Vec<String> = store
        .app_maps()
        .unwrap()
        .into_iter()
        .map(|m| m.app.0)
        .collect();
    assert_eq!(apps, ["fixture", "other", "unrelated"]);
    assert_eq!(names_of(&store, "other"), Some(vec!["Other".to_owned()]));
    assert_eq!(
        names_of(&store, "unrelated"),
        Some(vec!["Unrelated".to_owned()])
    );
    assert_eq!(
        store.app_map_provenance(&app("fixture")).unwrap(),
        Some(Trust::Bundled)
    );
}

#[test]
fn conflicting_external_rows_are_hidden_at_read_time() {
    // Rows that reach the table without the write path (an older build, or
    // a hand edit) still obey the bundled maps' exclusions when read.
    let dir = tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    {
        let store = SqliteStore::open(&path).unwrap();
        let bundled = dir_with(&[("fixture.yaml", &bundled_map_with_display_name())]);
        store
            .load_dir_with_trust(bundled.path(), Trust::Bundled)
            .unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    for (a, bundle, names) in [
        ("FIXTURE", "com.example.a", r#"["A"]"#),
        ("clone", "dev.reflex.fixture", r#"["Clone"]"#),
        ("Reflex Fixture", "com.example.c", r#"["C"]"#),
        ("other", "com.example.d", r#"["Fixture", "Other"]"#),
    ] {
        let body = format!(r#"{{"app":"{a}","bundle_id":"{bundle}","names":{names}}}"#);
        conn.execute(
            "INSERT INTO app_maps (app, bundle_id, body, provenance) VALUES (?1, ?2, ?3, \
             'external')",
            [a, bundle, body.as_str()],
        )
        .unwrap();
    }
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    for hidden in ["FIXTURE", "clone", "Reflex Fixture"] {
        assert!(store.app_map(&app(hidden)).unwrap().is_none(), "{hidden}");
    }
    assert_eq!(names_of(&store, "other"), Some(vec!["Other".to_owned()]));
    let apps: Vec<String> = store
        .app_maps()
        .unwrap()
        .into_iter()
        .map(|m| m.app.0)
        .collect();
    assert_eq!(apps, ["fixture", "other"]);
}
