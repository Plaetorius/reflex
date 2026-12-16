//! Acceptance tests for the public reflex-store interfaces.

use reflex_store::{
    check_doc, parse_yaml, parse_yaml_file, parse_yaml_file_with_trust, SqliteStore, Trust,
    YamlDoc, KEPT_DURATIONS, SCHEMA_VERSION,
};
use reflex_types::{
    AppId, AppMap, Entity, PlanBackend, Promotion, ResolvedBy, Routine, RoutineId, SlotType,
    Source, Status, Store, StoreError, Thresholds,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use tempfile::tempdir;

const SPEC: &str = include_str!("fixtures/spec_routine.yaml");

fn spec() -> Routine {
    serde_yaml_ng::from_str(SPEC).unwrap()
}
fn id(s: &str) -> RoutineId {
    RoutineId::from(s)
}
fn app(s: &str) -> AppId {
    AppId::from(s)
}
fn map(name: &str, bundle: &str) -> AppMap {
    AppMap {
        app: app(name),
        bundle_id: bundle.into(),
        names: vec![],
        versions: None,
        url_schemes: vec![],
        plan_backend: Some(PlanBackend::Text),
        entities: vec![],
        links: vec![],
        landmarks: vec![],
        states: vec![],
        routines: vec![],
    }
}
fn entity(name: &str, app_name: &str, user: &str) -> Entity {
    Entity {
        name: name.into(),
        app: app(app_name),
        kind: SlotType::Contact,
        ids: BTreeMap::from([("user_id".into(), user.into())]),
        resolved_by: ResolvedBy::User,
        last_used: None,
    }
}
fn fatal(mut r: Routine) -> Routine {
    r.thresholds = Thresholds {
        accept: 0.2,
        escalate: 0.9,
    };
    r
}

#[test]
fn routine_trait_methods_validation_status_and_delete() {
    let store = SqliteStore::open_in_memory().unwrap();
    let r = spec();
    // The spec routine predates goals: "no goal" and "no opposite".
    assert_eq!(store.put_routine_checked(&r).unwrap().len(), 2);
    assert!(store.routine(&id("absent")).unwrap().is_none());
    assert_eq!(store.routine(&r.id).unwrap(), Some(r.clone()));
    assert!(matches!(
        store.put_routine(&fatal(r.clone())),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(store.routine(&r.id).unwrap(), Some(r.clone()));
    let mut unearned = r.clone();
    unearned.id = id("unearned");
    unearned.status = Status::Active;
    assert!(matches!(
        store.put_routine(&unearned),
        Err(StoreError::Invalid(_))
    ));
    assert!(store.routine(&unearned.id).unwrap().is_none());
    let mut active = r.clone();
    active.id = id("a.active");
    active.status = Status::Active;
    active.promotion = Promotion {
        replay_ok: true,
        clean_runs: 2,
        learned_from: None,
    };
    let mut demoted = r.clone();
    demoted.id = id("z.demoted");
    demoted.status = Status::Demoted;
    store.put_routine(&active).unwrap();
    store.put_routine(&demoted).unwrap();
    let all = store.routines(None).unwrap();
    assert_eq!(
        all.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
        vec!["a.active", "slack.dm", "z.demoted"]
    );
    assert_eq!(store.routines(Some(Status::Active)).unwrap(), vec![active]);
    store.set_status(&r.id, Status::Demoted).unwrap();
    store
        .set_promotion(
            &r.id,
            Promotion {
                replay_ok: true,
                clean_runs: 2,
                learned_from: None,
            },
        )
        .unwrap();
    let changed = store.routine(&r.id).unwrap().unwrap();
    assert_eq!(changed.status, Status::Demoted);
    assert_eq!(changed.promotion.clean_runs, 2);
    assert!(matches!(
        store.set_status(&id("missing"), Status::Active),
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.set_promotion(&id("missing"), Promotion::default()),
        Err(StoreError::NotFound(_))
    ));
    assert!(store.delete_routine(&r.id).unwrap());
    assert!(!store.delete_routine(&r.id).unwrap());
    assert!(matches!(
        store.record_run(&id("missing"), true, 1),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn file_round_trip_creates_parent_and_schema_migrates_once() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nested/store.sqlite");
    let r = spec();
    {
        let store = SqliteStore::open(&path).unwrap();
        store.put_routine(&r).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }
    {
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.routine(&r.id).unwrap(), Some(r));
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let conn = rusqlite::Connection::open(&path).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }
}

#[test]
fn entities_match_exactly_filter_order_replace_and_touch() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut first = entity("Jack", "slack", "1");
    first.last_used = Some("2025-01-01T00:00:00Z".into());
    let mut second = entity("Jack", "slack", "2");
    second.last_used = Some("2025-02-01T00:00:00Z".into());
    let none = entity("Jack", "slack", "3");
    let other = entity("Jackson", "slack", "4");
    let cross = entity("Jack", "zoom", "5");
    for e in [&first, &second, &none, &other, &cross] {
        store.put_entity(e).unwrap();
    }
    let found = store.find_entities(" jack ", None, None).unwrap();
    assert_eq!(
        found
            .iter()
            .map(|e| e.ids["user_id"].as_str())
            .collect::<Vec<_>>(),
        vec!["2", "1", "3", "5"]
    );
    assert_eq!(store.find_entities("Ja", None, None).unwrap().len(), 0);
    assert_eq!(
        store
            .find_entities("JACK", Some(&app("slack")), Some(SlotType::Contact))
            .unwrap()
            .len(),
        3
    );
    let mut replacement = second.clone();
    replacement.name = " jack ".into();
    replacement.last_used = Some("2026-01-01T00:00:00Z".into());
    store.put_entity(&replacement).unwrap();
    assert_eq!(
        store
            .find_entities("jack", Some(&app("slack")), None)
            .unwrap()
            .len(),
        3
    );
    store.touch_entity(&first, "2026-03-01T00:00:00Z").unwrap();
    assert_eq!(
        store
            .find_entities("jack", Some(&app("slack")), None)
            .unwrap()[0]
            .ids["user_id"],
        "1"
    );
    assert_eq!(
        store
            .find_entities("jack", Some(&app("slack")), None)
            .unwrap()[0]
            .last_used
            .as_deref(),
        Some("2026-03-01T00:00:00Z")
    );
    assert!(matches!(
        store.touch_entity(&entity("nobody", "slack", "0"), "2026-01-01"),
        Err(StoreError::NotFound(_))
    ));
    let entities = store.entities().unwrap();
    assert!(entities
        .windows(2)
        .all(|w| (w[0].app.as_str(), w[0].name.to_lowercase())
            <= (w[1].app.as_str(), w[1].name.to_lowercase())));
    assert_eq!(
        entities
            .iter()
            .find(|e| e.ids["user_id"] == "2")
            .unwrap()
            .name,
        "jack"
    );
}

#[test]
fn run_stats_use_recent_successful_durations() {
    let store = SqliteStore::open_in_memory().unwrap();
    let r = spec();
    let rid = r.id.clone();
    store.put_routine(&r).unwrap();
    for n in 1..=52 {
        store.record_run(&rid, true, n).unwrap();
    }
    store.record_run(&rid, false, 10000).unwrap();
    let got = store.routine(&rid).unwrap().unwrap();
    assert_eq!(got.stats.runs, 53);
    assert_eq!(got.stats.ok, 52);
    assert_eq!(got.stats.p50_ms, Some(27));
    assert_eq!(KEPT_DURATIONS, 50);
}

#[test]
fn app_maps_backends_combined_routines_schemes_and_rejection() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut m = map("slack", "com.slack");
    let mut mapped = spec();
    mapped.id = id("map.only");
    m.routines.push(mapped.clone());
    // A trusted map is stored as written, except that its routines take
    // their source from the import channel (D21).
    store.put_app_map_with_trust(&m, Trust::Bundled).unwrap();
    let mut expected = m.clone();
    expected.routines[0].source = Source::AppMap;
    assert_eq!(store.app_map(&app("slack")).unwrap(), Some(expected));
    assert_eq!(store.app_maps().unwrap()[0].app, app("slack"));
    assert_eq!(
        store.plan_backend(&app("slack")).unwrap(),
        Some(PlanBackend::Text)
    );
    store
        .set_plan_backend(&app("slack"), PlanBackend::Realtime)
        .unwrap();
    assert_eq!(
        store.plan_backend(&app("slack")).unwrap(),
        Some(PlanBackend::Realtime)
    );
    assert_eq!(store.plan_backend(&app("other")).unwrap(), None);
    assert!(store
        .routines(None)
        .unwrap()
        .iter()
        .all(|r| r.id != id("map.only")));
    let mut replacement_map = m.clone();
    replacement_map.bundle_id = "com.slack.updated".into();
    store
        .put_app_map_with_trust(&replacement_map, Trust::Bundled)
        .unwrap();
    assert_eq!(
        store.app_map(&app("slack")).unwrap().unwrap().bundle_id,
        "com.slack.updated"
    );
    assert_eq!(store.all_routines(None).unwrap()[0].source, Source::AppMap);
    // A learned routine can never take the id of a bundled map's routine.
    let mut table = mapped.clone();
    table.status = Status::Demoted;
    assert!(matches!(
        store.put_routine(&table),
        Err(StoreError::Invalid(m)) if m.contains("bundled")
    ));
    assert!(store
        .routines(None)
        .unwrap()
        .iter()
        .all(|r| r.id != id("map.only")));
    // Over an external map's routine, the routine table still wins.
    let mut ext_map = map("ext", "com.ext");
    let mut ext_routine = spec();
    ext_routine.id = id("ext.only");
    ext_map.routines.push(ext_routine.clone());
    store.put_app_map(&ext_map).unwrap();
    let mut table = ext_routine;
    table.status = Status::Demoted;
    store.put_routine(&table).unwrap();
    let combined = store.all_routines(None).unwrap();
    let ext = combined.iter().find(|r| r.id == id("ext.only")).unwrap();
    assert_eq!((ext.source, ext.status), (Source::Learned, Status::Demoted));
    assert!(!store
        .all_routines(Some(Status::Shadow))
        .unwrap()
        .iter()
        .any(|r| r.id == id("ext.only")));
    assert!(matches!(
        store.put_app_map(&AppMap {
            routines: vec![fatal(spec())],
            ..map("bad", "bad.bundle")
        }),
        Err(StoreError::Invalid(_))
    ));
    let schemes = vec!["Slack".into(), "x-scheme".into()];
    store.put_url_schemes("z.bundle", &schemes).unwrap();
    store
        .put_url_schemes("a.bundle", &["slack".into()])
        .unwrap();
    assert_eq!(
        store.apps_for_scheme(" SLACK ").unwrap(),
        vec!["a.bundle", "z.bundle"]
    );
    store.put_url_schemes("z.bundle", &[]).unwrap();
    assert_eq!(store.apps_for_scheme("slack").unwrap(), vec!["a.bundle"]);
}

#[test]
fn yaml_parse_validate_and_load_dir_report_files() {
    for text in [
        "window.title contains {person.name}",
        "focused(role=TextField)",
        "list.count > 0",
    ] {
        assert!(text.parse::<reflex_types::Predicate>().is_ok());
    }
    assert!("cmd+k".parse::<reflex_types::KeyChord>().is_ok());
    assert!("return".parse::<reflex_types::KeyChord>().is_ok());
    let doc = parse_yaml(SPEC).unwrap();
    let (warnings, errors) = check_doc(Path::new("spec.yaml"), &doc);
    assert_eq!(warnings.len(), 2);
    assert!(errors.is_empty());
    let dir = tempdir().unwrap();
    let mut m = map("yamlapp", "org.yamlapp");
    let mut r1 = spec();
    r1.id = id("yaml.one");
    let mut r2 = spec();
    r2.id = id("yaml.two");
    m.routines = vec![r1, r2];
    fs::write(
        dir.path().join("a-map.yaml"),
        serde_yaml_ng::to_string(&m).unwrap(),
    )
    .unwrap();
    let mut single = spec();
    single.id = id("single");
    fs::write(
        dir.path().join("b-single.yaml"),
        serde_yaml_ng::to_string(&single).unwrap(),
    )
    .unwrap();
    let mut list = spec();
    list.id = id("list");
    fs::write(
        dir.path().join("c-list.yaml"),
        serde_yaml_ng::to_string(&vec![list]).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.path().join("d-fatal.yaml"),
        serde_yaml_ng::to_string(&fatal(spec())).unwrap(),
    )
    .unwrap();
    fs::write(dir.path().join("e-bad.yaml"), "not: [valid").unwrap();
    let mut nested = spec();
    nested.id = id("nested");
    fs::create_dir(dir.path().join("nested")).unwrap();
    fs::write(
        dir.path().join("nested/f.yaml"),
        serde_yaml_ng::to_string(&nested).unwrap(),
    )
    .unwrap();
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store.load_dir(dir.path()).unwrap();
    assert_eq!(report.maps, vec![app("yamlapp")]);
    assert_eq!(report.routines.len(), 3);
    assert_eq!(report.files.len(), 4);
    // Ten validation warnings (no opposite, no goal, for five routines), and
    // eleven trust notes: the map's plan backend, and the API and link
    // routes of five routines.
    let validation = report
        .warnings
        .iter()
        .filter(|w| w.message.contains("opposite"))
        .count();
    let dropped_routes = report
        .warnings
        .iter()
        .filter(|w| w.message.contains("route via"))
        .count();
    assert_eq!(validation, 5);
    assert_eq!(dropped_routes, 10);
    assert!(report
        .warnings
        .iter()
        .any(|w| w.message.contains("plan_backend")));
    assert_eq!(report.warnings.len(), 21);
    assert_eq!(report.errors.len(), 2);
    assert!(report
        .errors
        .iter()
        .any(|e| e.file.ends_with("d-fatal.yaml") && e.routine.as_ref() == Some(&id("slack.dm"))));
    assert!(report.errors.iter().any(|e| e.file.ends_with("e-bad.yaml")));
    assert!(store.routine(&id("yaml.one")).unwrap().is_none());
    assert!(matches!(
        store.load_dir(&dir.path().join("missing")),
        Err(StoreError::NotFound(_))
    ));
    let file = dir.path().join("b-single.yaml");
    assert!(parse_yaml_file(&file).is_ok());
    assert!(parse_yaml("not: [valid").is_err());
}

#[test]
fn risky_reversible_routines_are_rejected_by_store_and_file_loader() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut risky = spec();
    risky.id = id("risky.reversible");
    risky.reversible = true;
    assert!(matches!(
        store.put_routine(&risky),
        Err(StoreError::Invalid(_))
    ));
    assert!(store.routine(&risky.id).unwrap().is_none());

    let dir = tempdir().unwrap();
    let path = dir.path().join("risky.yaml");
    fs::write(&path, serde_yaml_ng::to_string(&risky).unwrap()).unwrap();
    let report = store.load_dir(dir.path()).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|issue| issue.file == path
                && issue.routine.as_ref() == Some(&id("risky.reversible")))
    );
    assert!(store.routine(&id("risky.reversible")).unwrap().is_none());
}

#[test]
fn trust_overrides_file_routines_and_validation_runs_after_overrides() {
    let dir = tempdir().unwrap();
    let mut map_file = map("trustapp", "org.trustapp");
    let mut mapped = spec();
    mapped.id = id("trust.map");
    mapped.status = Status::Active;
    mapped.stats = reflex_types::Stats {
        runs: 7,
        ok: 7,
        p50_ms: Some(5),
        // A file cannot bring per-route evidence either.
        routes: BTreeMap::from([(
            "ui#0".to_owned(),
            reflex_types::RouteStats {
                runs: 5,
                ok: 5,
                done_p50_ms: Some(9),
            },
        )]),
    };
    mapped.promotion = Promotion {
        replay_ok: true,
        clean_runs: 9,
        learned_from: None,
    };
    map_file.routines.push(mapped);
    fs::write(
        dir.path().join("a-map.yaml"),
        serde_yaml_ng::to_string(&map_file).unwrap(),
    )
    .unwrap();

    let mut standalone = spec();
    standalone.id = id("trust.standalone");
    standalone.source = Source::Community;
    standalone.status = Status::Active;
    standalone.stats = reflex_types::Stats {
        runs: 7,
        ok: 7,
        p50_ms: Some(5),
        // A file cannot bring per-route evidence either.
        routes: BTreeMap::from([(
            "ui#0".to_owned(),
            reflex_types::RouteStats {
                runs: 5,
                ok: 5,
                done_p50_ms: Some(9),
            },
        )]),
    };
    standalone.promotion = Promotion {
        replay_ok: true,
        clean_runs: 9,
        learned_from: None,
    };
    fs::write(
        dir.path().join("b-single.yaml"),
        serde_yaml_ng::to_string(&standalone).unwrap(),
    )
    .unwrap();

    let mut list_item = spec();
    list_item.id = id("trust.list");
    fs::write(
        dir.path().join("c-list.yaml"),
        serde_yaml_ng::to_string(&vec![list_item]).unwrap(),
    )
    .unwrap();

    let external_store = SqliteStore::open_in_memory().unwrap();
    let report = external_store.load_dir(dir.path()).unwrap();
    assert!(report.errors.is_empty());
    let app_routines = external_store
        .app_map(&app("trustapp"))
        .unwrap()
        .unwrap()
        .routines;
    // An external map does not make its routines app-map routines.
    assert_eq!(app_routines[0].source, Source::Community);
    assert_eq!(app_routines[0].status, Status::Shadow);
    assert_eq!(app_routines[0].stats, reflex_types::Stats::default());
    assert_eq!(app_routines[0].promotion, Promotion::default());
    let combined = external_store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id("trust.map"))
        .unwrap();
    assert_eq!(combined.source, Source::Community);
    for rid in [id("trust.standalone"), id("trust.list")] {
        let routine = external_store.routine(&rid).unwrap().unwrap();
        assert_eq!(routine.source, Source::Community);
        assert_eq!(routine.status, Status::Shadow);
        assert_eq!(routine.stats, reflex_types::Stats::default());
        assert_eq!(routine.promotion, Promotion::default());
    }

    let bundled =
        parse_yaml_file_with_trust(&dir.path().join("b-single.yaml"), Trust::Bundled).unwrap();
    let YamlDoc::Routines(routines) = bundled.doc else {
        panic!("expected a standalone routine")
    };
    assert_eq!(routines[0].status, Status::Active);
    assert_eq!(routines[0].source, Source::AppMap);
    assert_eq!(routines[0].stats, reflex_types::Stats::default());
    assert_eq!(routines[0].promotion, Promotion::default());

    let mut learned_active = spec();
    learned_active.id = id("trust.learned-active");
    learned_active.status = Status::Active;
    let bad = dir.path().join("d-learned.yaml");
    fs::write(&bad, serde_yaml_ng::to_string(&learned_active).unwrap()).unwrap();
    let external = parse_yaml_file_with_trust(&bad, Trust::External).unwrap();
    let YamlDoc::Routines(external_routines) = external.doc else {
        panic!("expected routine")
    };
    assert_eq!(external_routines[0].status, Status::Shadow);
    assert_eq!(external_routines[0].source, Source::Community);
    // A bundled file ships with Reflex, so its source is set to `AppMap`
    // whatever the file declares, and it may be active without promotion.
    let bundled = parse_yaml_file_with_trust(&bad, Trust::Bundled).unwrap();
    let YamlDoc::Routines(bundled_routines) = bundled.doc else {
        panic!("expected routine")
    };
    assert_eq!(bundled_routines[0].source, Source::AppMap);
    assert_eq!(bundled_routines[0].status, Status::Active);
    let bundled_report = SqliteStore::open_in_memory()
        .unwrap()
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert!(!bundled_report.errors.iter().any(|e| e.file == bad));
}

#[test]
fn concurrent_connections_and_shared_store_preserve_all_runs() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SqliteStore>();
    let dir = tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let r = spec();
    let rid = r.id.clone();
    let initial = SqliteStore::open(&path).unwrap();
    initial.put_routine(&r).unwrap();
    drop(initial);
    let a = Arc::new(SqliteStore::open(&path).unwrap());
    let b = SqliteStore::open(&path).unwrap();
    let boxed: Box<dyn Store> = Box::new(SqliteStore::open(&path).unwrap());
    assert_eq!(boxed.routine(&rid).unwrap().unwrap().id, rid);
    let aa = a.clone();
    let t1 = thread::spawn(move || {
        for _ in 0..25 {
            aa.record_run(&rid, true, 10).unwrap();
            let _ = aa.routines(None).unwrap();
        }
    });
    let rid2 = id("slack.dm");
    let t2 = thread::spawn(move || {
        for _ in 0..25 {
            b.record_run(&rid2, true, 20).unwrap();
            let _ = b.routines(None).unwrap();
        }
    });
    t1.join().unwrap();
    t2.join().unwrap();
    assert_eq!(a.routine(&id("slack.dm")).unwrap().unwrap().stats.runs, 50);
}

#[test]
fn newer_schema_is_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("future.sqlite");
    {
        SqliteStore::open(&path).unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE schema_version SET version = ?1",
        [SCHEMA_VERSION + 1],
    )
    .unwrap();
    drop(conn);
    assert!(matches!(
        SqliteStore::open(&path),
        Err(StoreError::Engine(_))
    ));
}

#[test]
fn what_a_routine_was_learned_from_is_stored_and_old_bodies_still_load() {
    use reflex_types::{SlotFingerprint, SlotKey};
    let dir = tempdir().unwrap();
    let path = dir.path().join("learned.sqlite");
    let print = SlotFingerprint {
        slots: BTreeMap::from([
            ("person".to_owned(), SlotKey::Entity(u64::MAX - 1)),
            ("text".to_owned(), SlotKey::Words(42)),
        ]),
    };
    let mut r = spec();
    r.promotion.learned_from = Some(print.clone());
    {
        let store = SqliteStore::open(&path).unwrap();
        store.put_routine(&r).unwrap();
        // Progress written later keeps it when the caller passes it on.
        let mut p = r.promotion.clone();
        p.replay_ok = true;
        store.set_promotion(&r.id, p).unwrap();
    }
    let store = SqliteStore::open(&path).unwrap();
    let back = store.routine(&r.id).unwrap().unwrap();
    assert_eq!(back.promotion.learned_from, Some(print));
    assert!(back.promotion.replay_ok);
    drop(store);

    // A body written before the fingerprint was kept: absent, null or the
    // bare number the field once declared. All read as unknown.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let body: String = conn
        .query_row(
            "SELECT body FROM routines WHERE id = ?1",
            [r.id.as_str()],
            |x| x.get(0),
        )
        .unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&body).unwrap();
    for old in [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!(12345u64)),
    ] {
        let p = v["promotion"].as_object_mut().unwrap();
        match old {
            None => {
                p.remove("learned_from");
            }
            Some(x) => {
                p.insert("learned_from".into(), x);
            }
        }
        conn.execute(
            "UPDATE routines SET body = ?1 WHERE id = ?2",
            [v.to_string(), r.id.to_string()],
        )
        .unwrap();
        let store = SqliteStore::open(&path).unwrap();
        let back = store.routine(&r.id).unwrap().unwrap();
        assert_eq!(back.promotion.learned_from, None);
        assert!(back.promotion.replay_ok);
    }
}
