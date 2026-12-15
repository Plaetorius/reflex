//! Amendment 2: goals and verbs persist, time-to-done is recorded per route
//! and per app, and imports never bring route evidence.

use reflex_store::{AppRouteTimes, SqliteStore, Trust, KEPT_ROUTE_TIMES};
use reflex_types::{AppId, RouteStats, Routine, RoutineId, Source, Store, StoreError};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tempfile::{tempdir, TempDir};

/// A bundled routine with a goal, a verb and three routes: `link#0`,
/// `ui#0` and `ui#1`.
const DM: &str = r#"
id: fixture.dm
triggers: ["message {person} on fixture"]
negatives: ["read messages from {person}"]
opposites: ["close the conversation with {person}"]
slots: { person: { type: Contact, app: fixture } }
goal: 'window.title contains {person.name}'
verb: message
valid_for: { app: fixture }
reversible: true
status: shadow
routes:
  - via: link
    open: "reflexfixture://user?id={person.user_id}"
    expect: 'window.title contains {person.name}'
  - via: ui
    steps:
      - { press: cmd+k, expect: 'focused(role=TextField)' }
      - { type: "{person}" }
      - { press: return, expect: 'window.title contains {person.name}' }
  - via: ui
    steps:
      - { press: cmd+k }
"#;

/// A bundled map whose one routine has a goal and one UI route, `ui#0`.
const MAP: &str = r#"
app: fixture
bundle_id: dev.reflex.fixture
routines:
  - id: fixture.mute
    triggers: ["mute fixture"]
    negatives: ["is fixture muted"]
    opposites: ["unmute fixture"]
    goal: 'exists(role=CheckBox, id=mute)'
    verb: switch
    reversible: true
    status: active
    routes:
      - via: ui
        steps:
          - { press: cmd+m }
"#;

fn id(s: &str) -> RoutineId {
    RoutineId::from(s)
}

fn dm() -> RoutineId {
    id("fixture.dm")
}

fn dir_with(files: &[(&str, &str)]) -> TempDir {
    let dir = tempdir().unwrap();
    for (name, text) in files {
        fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

fn load(store: &SqliteStore, dir: &Path, trust: Trust) {
    let report = store.load_dir_with_trust(dir, trust).unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
}

fn bundled() -> (SqliteStore, TempDir) {
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[("dm.yaml", DM), ("map.yaml", MAP)]);
    load(&store, dir.path(), Trust::Bundled);
    (store, dir)
}

fn route(store: &SqliteStore, rid: &RoutineId, key: &str) -> Option<RouteStats> {
    store
        .routine(rid)
        .unwrap()
        .unwrap()
        .stats
        .routes
        .get(key)
        .copied()
}

fn succeed(store: &SqliteStore, rid: &RoutineId, key: &str, times: &[u64]) -> RouteStats {
    let mut last = RouteStats::default();
    for &ms in times {
        last = store.record_route_run(rid, key, true, ms).unwrap();
    }
    last
}

// ---- 1. persistence --------------------------------------------------------

#[test]
fn goal_verb_and_route_stats_round_trip_through_sqlite_and_yaml() {
    let mut r: Routine = serde_yaml_ng::from_str(DM).unwrap();
    r.source = Source::AppMap;
    r.stats.routes = BTreeMap::from([(
        "ui#1".to_owned(),
        RouteStats {
            runs: 4,
            ok: 3,
            done_p50_ms: Some(250),
        },
    )]);
    // YAML.
    let yaml = serde_yaml_ng::to_string(&r).unwrap();
    assert_eq!(serde_yaml_ng::from_str::<Routine>(&yaml).unwrap(), r);
    // SQLite, across a close and reopen.
    let dir = tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    SqliteStore::open(&path).unwrap().put_routine(&r).unwrap();
    let store = SqliteStore::open(&path).unwrap();
    let back = store.routine(&r.id).unwrap().unwrap();
    assert_eq!(back, r);
    assert_eq!(
        back.goal.as_deref(),
        Some("window.title contains {person.name}")
    );
    assert_eq!(back.verb.as_deref(), Some("message"));
    assert_eq!(store.routines(None).unwrap(), vec![r]);
}

#[test]
fn imports_never_bring_route_stats_but_keep_goal_and_verb() {
    let with_stats = format!(
        "{DM}stats: {{ runs: 9, ok: 9, routes: {{ \"ui#0\": {{ runs: 9, ok: 9, done_p50_ms: 1 }} }} }}\n"
    );
    for trust in [Trust::Bundled, Trust::External] {
        let store = SqliteStore::open_in_memory().unwrap();
        let dir = dir_with(&[("dm.yaml", &with_stats)]);
        load(&store, dir.path(), trust);
        let r = store.routine(&dm()).unwrap().unwrap();
        assert!(r.stats.routes.is_empty(), "{trust:?}");
        assert_eq!(r.stats.runs, 0);
        assert_eq!(
            r.goal.as_deref(),
            Some("window.title contains {person.name}")
        );
        assert_eq!(r.verb.as_deref(), Some("message"));
    }
}

#[test]
fn reimport_keeps_records_of_unchanged_routes_and_drops_changed_ones() {
    let (store, dir) = bundled();
    succeed(&store, &dm(), "ui#0", &[100, 110, 120]);
    succeed(&store, &dm(), "ui#1", &[50, 60, 70]);
    store.record_run(&dm(), true, 90).unwrap();
    let mute = id("fixture.mute");
    succeed(&store, &mute, "ui#0", &[10, 20, 30]);

    // Unchanged: everything kept.
    load(&store, dir.path(), Trust::Bundled);
    assert_eq!(route(&store, &dm(), "ui#0").unwrap().ok, 3);
    assert_eq!(route(&store, &dm(), "ui#1").unwrap().ok, 3);
    assert_eq!(store.routine(&dm()).unwrap().unwrap().stats.runs, 1);
    let map_routine = |s: &SqliteStore| {
        s.app_map(&AppId::from("fixture"))
            .unwrap()
            .unwrap()
            .routines[0]
            .clone()
    };
    assert_eq!(map_routine(&store).stats.routes["ui#0"].ok, 3);

    // ui#1 changes in the routine file, the map's ui#0 changes too: those
    // routes prove themselves again; ui#0 of the routine keeps its record.
    fs::write(
        dir.path().join("dm.yaml"),
        DM.replace(
            "      - { press: cmd+k }\n",
            "      - { press: cmd+shift+k }\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("map.yaml"),
        MAP.replace("cmd+m", "cmd+shift+m"),
    )
    .unwrap();
    load(&store, dir.path(), Trust::Bundled);
    assert_eq!(route(&store, &dm(), "ui#0").unwrap().ok, 3);
    assert_eq!(route(&store, &dm(), "ui#1"), None);
    assert_eq!(store.routine(&dm()).unwrap().unwrap().stats.runs, 1);
    assert!(map_routine(&store).stats.routes.is_empty());
}

// ---- 2. recording time-to-done ---------------------------------------------

#[test]
fn a_route_is_proven_after_three_successes_and_then_goes_first() {
    let (store, _dir) = bundled();
    let r = store.routine(&dm()).unwrap().unwrap();
    assert_eq!(r.routes_by_time_to_done(), vec![0, 1, 2]);

    let rs = succeed(&store, &dm(), "ui#1", &[300, 100]);
    assert_eq!((rs.runs, rs.ok, rs.done_p50_ms), (2, 2, None));
    assert_eq!(rs.proven_ms(), None);
    let rs = succeed(&store, &dm(), "ui#1", &[200]);
    assert_eq!((rs.runs, rs.ok, rs.done_p50_ms), (3, 3, Some(200)));
    assert_eq!(rs.proven_ms(), Some(200));

    let r = store.routine(&dm()).unwrap().unwrap();
    assert_eq!(r.stats.routes["ui#1"], rs);
    assert_eq!(r.routes_by_time_to_done(), vec![2, 0, 1]);
}

#[test]
fn a_failure_costs_a_proven_route_its_place_until_three_new_successes() {
    let (store, _dir) = bundled();
    succeed(&store, &dm(), "ui#1", &[100, 100, 100]);
    let rs = store.record_route_run(&dm(), "ui#1", false, 5_000).unwrap();
    assert_eq!((rs.runs, rs.ok, rs.done_p50_ms), (4, 3, None));
    assert_eq!(rs.proven_ms(), None);
    assert_eq!(
        store
            .routine(&dm())
            .unwrap()
            .unwrap()
            .routes_by_time_to_done(),
        vec![0, 1, 2],
        "back to the ladder order"
    );
    // Two successes are not enough; the third proves it again, and only the
    // times since the failure count.
    let rs = succeed(&store, &dm(), "ui#1", &[400, 500]);
    assert_eq!(rs.done_p50_ms, None);
    let rs = succeed(&store, &dm(), "ui#1", &[600]);
    assert_eq!((rs.runs, rs.ok, rs.done_p50_ms), (7, 6, Some(500)));
    assert_eq!(
        store
            .routine(&dm())
            .unwrap()
            .unwrap()
            .routes_by_time_to_done()[0],
        2
    );
}

#[test]
fn only_the_last_successful_times_are_kept() {
    let (store, _dir) = bundled();
    let slow = vec![10_000; 30];
    succeed(&store, &dm(), "link#0", &slow);
    let fast: Vec<u64> = (1..=KEPT_ROUTE_TIMES as u64).collect();
    let rs = succeed(&store, &dm(), "link#0", &fast);
    assert_eq!(rs.ok, 30 + KEPT_ROUTE_TIMES as u64);
    // Median of 1..=50.
    assert_eq!(rs.done_p50_ms, Some(25));
}

#[test]
fn unknown_routine_or_route_is_not_found() {
    let (store, _dir) = bundled();
    assert!(matches!(
        store.record_route_run(&id("ghost"), "ui#0", true, 1),
        Err(StoreError::NotFound(_))
    ));
    for key in ["ui#2", "api#0", "nonsense"] {
        assert!(matches!(
            store.record_route_run(&dm(), key, true, 1),
            Err(StoreError::NotFound(m)) if m.contains(key)
        ));
    }
    assert!(store
        .routine(&dm())
        .unwrap()
        .unwrap()
        .stats
        .routes
        .is_empty());
}

#[test]
fn routines_inside_maps_are_measured_too() {
    let (store, _dir) = bundled();
    let mute = id("fixture.mute");
    // It lives in the map, not the routine table.
    assert!(store.routine(&mute).unwrap().is_none());
    let rs = succeed(&store, &mute, "ui#0", &[30, 10, 20]);
    assert_eq!(rs.proven_ms(), Some(20));
    let in_view = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id == mute)
        .unwrap();
    assert_eq!(in_view.stats.routes["ui#0"], rs);
}

#[test]
fn time_to_done_by_app_and_route_kind() {
    let (store, _dir) = bundled();
    // fixture: link (one route), ui (three routes, two routines).
    succeed(&store, &dm(), "link#0", &[40, 60]);
    succeed(&store, &dm(), "ui#0", &[300]);
    store.record_route_run(&dm(), "ui#1", false, 900).unwrap();
    succeed(&store, &id("fixture.mute"), "ui#0", &[100, 200]);
    // A routine that names no app.
    let mut loose: Routine = serde_yaml_ng::from_str(DM).unwrap();
    loose.id = id("loose");
    loose.valid_for = None;
    store.put_routine(&loose).unwrap();
    succeed(&store, &id("loose"), "ui#0", &[7]);

    let view = store.time_to_done_by_app().unwrap();
    let fixture = Some(AppId::from("fixture"));
    assert_eq!(
        view,
        vec![
            AppRouteTimes {
                app: None,
                kind: "ui".into(),
                routes: 1,
                runs: 1,
                ok: 1,
                done_p50_ms: Some(7),
            },
            AppRouteTimes {
                app: fixture.clone(),
                kind: "link".into(),
                routes: 1,
                runs: 2,
                ok: 2,
                done_p50_ms: Some(50),
            },
            AppRouteTimes {
                app: fixture,
                kind: "ui".into(),
                routes: 3,
                runs: 4,
                ok: 3,
                // 100, 200, 300: the failed route keeps no times.
                done_p50_ms: Some(200),
            },
        ]
    );
}

#[test]
fn deleting_a_routine_forgets_its_route_records() {
    let (store, _dir) = bundled();
    succeed(&store, &dm(), "ui#0", &[1, 2, 3]);
    assert!(store.delete_routine(&dm()).unwrap());
    assert!(store.time_to_done_by_app().unwrap().is_empty());
    let r: Routine = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id("fixture.mute"))
        .unwrap();
    assert!(r.stats.routes.is_empty());
}

// ---- 3. goals at import ------------------------------------------------------

#[test]
fn a_bundled_routine_without_a_goal_is_a_warning_not_an_error() {
    let no_goal = DM.replace("goal: 'window.title contains {person.name}'\n", "");
    for trust in [Trust::Bundled, Trust::External] {
        let store = SqliteStore::open_in_memory().unwrap();
        let dir = dir_with(&[("dm.yaml", &no_goal)]);
        let report = store.load_dir_with_trust(dir.path(), trust).unwrap();
        assert!(report.is_ok(), "{trust:?}: {:?}", report.errors);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.message == "no goal" && w.routine == Some(dm())),
            "{trust:?}: {:?}",
            report.warnings
        );
        assert!(store.routine(&dm()).unwrap().is_some());
    }
    // With a goal there is no such warning.
    let store = SqliteStore::open_in_memory().unwrap();
    let dir = dir_with(&[("dm.yaml", DM)]);
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert!(!report.warnings.iter().any(|w| w.message == "no goal"));
    // A goal that does not parse is fatal.
    let bad = DM.replace(
        "window.title contains {person.name}'\nverb",
        "nonsense('\nverb",
    );
    let dir = dir_with(&[("dm.yaml", &bad)]);
    let report = store
        .load_dir_with_trust(dir.path(), Trust::Bundled)
        .unwrap();
    assert!(report
        .errors
        .iter()
        .any(|e| e.message.starts_with("goal") && e.routine == Some(dm())));
}

// ---- 4. a bundled map arriving after an external one ------------------------

#[test]
fn a_later_bundled_map_deletes_the_external_routine_with_its_id() {
    let store = SqliteStore::open_in_memory().unwrap();
    let ext = r#"
app: other
bundle_id: com.example.other
routines:
  - id: fixture.mute
    triggers: ["silence other"]
    negatives: ["is other silent"]
    opposites: ["unsilence other"]
    goal: 'exists(role=Window)'
    reversible: true
    routes:
      - via: ui
        steps:
          - { press: cmd+m }
  - id: other.keep
    triggers: ["poke other"]
    negatives: ["was other poked"]
    opposites: ["unpoke other"]
    goal: 'exists(role=Window)'
    reversible: true
    routes:
      - via: ui
        steps:
          - { press: cmd+p }
"#;
    let dir = dir_with(&[("other.yaml", ext)]);
    load(&store, dir.path(), Trust::External);
    // Records made under the external routine.
    succeed(&store, &id("fixture.mute"), "ui#0", &[5, 5, 5]);

    let bundled = dir_with(&[("map.yaml", MAP)]);
    let report = store
        .load_dir_with_trust(bundled.path(), Trust::Bundled)
        .unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    assert!(report.warnings.iter().any(|w| w.routine == Some(id("fixture.mute"))
        && w.message
            == "external map other: routine fixture.mute removed: the id belongs to a bundled routine"));

    // Deleted at write time from the stored external map, not only hidden.
    let other = store.app_map(&AppId::from("other")).unwrap().unwrap();
    let ids: Vec<&str> = other.routines.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["other.keep"]);
    // The bundled routine starts with no records.
    let mute = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id("fixture.mute"))
        .unwrap();
    assert_eq!(mute.source, Source::AppMap);
    assert!(mute.stats.routes.is_empty());
}
