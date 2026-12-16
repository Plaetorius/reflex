//! Schema and migrations.
//!
//! `schema_version` holds one row with the number of migrations applied.
//! Opening a database applies the missing ones, in order, inside one
//! immediate transaction, so two processes opening the same file at once
//! cannot both migrate. To change the schema, append a migration to
//! [`MIGRATIONS`]; never edit one that has shipped.

use crate::sqlite::engine;
use reflex_types::StoreError;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// Migration 1: the initial schema.
const V1: &str = "
CREATE TABLE routines (
    id     TEXT PRIMARY KEY NOT NULL,
    status TEXT NOT NULL,
    app    TEXT,
    body   TEXT NOT NULL
);
CREATE INDEX routines_status ON routines (status);
CREATE INDEX routines_app ON routines (app);

CREATE TABLE run_durations (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id TEXT NOT NULL,
    elapsed_ms INTEGER NOT NULL
);
CREATE INDEX run_durations_routine ON run_durations (routine_id, seq);

CREATE TABLE entities (
    seq       INTEGER PRIMARY KEY AUTOINCREMENT,
    name_key  TEXT NOT NULL,
    app       TEXT NOT NULL,
    kind      TEXT NOT NULL,
    ids_key   TEXT NOT NULL,
    last_used TEXT,
    body      TEXT NOT NULL,
    UNIQUE (name_key, app, kind, ids_key)
);
CREATE INDEX entities_last_used ON entities (last_used);

CREATE TABLE app_maps (
    app       TEXT PRIMARY KEY NOT NULL,
    bundle_id TEXT NOT NULL,
    body      TEXT NOT NULL
);
CREATE INDEX app_maps_bundle ON app_maps (bundle_id);

CREATE TABLE plan_backends (
    app     TEXT PRIMARY KEY NOT NULL,
    backend TEXT NOT NULL
);

CREATE TABLE url_schemes (
    scheme    TEXT NOT NULL,
    bundle_id TEXT NOT NULL,
    PRIMARY KEY (scheme, bundle_id)
);
CREATE INDEX url_schemes_bundle ON url_schemes (bundle_id);
";

/// Migration 2: provenance of every app map, `bundled` or `external`.
///
/// Rows written before this migration cannot be told apart, so they become
/// `external`: the restrictive reading. Re-importing the bundled maps marks
/// them `bundled` again.
const V2: &str = "
ALTER TABLE app_maps ADD COLUMN provenance TEXT NOT NULL DEFAULT 'external';
CREATE INDEX app_maps_provenance ON app_maps (provenance);
";

/// Migration 3 (amendment 2): time-to-done per route.
///
/// `route_stats` holds the counters and median of each route of a routine,
/// keyed by routine id and `Routine::route_key`, with the app and route kind
/// for the per-app view. `route_times` keeps the time-to-done of the last
/// successful runs of each route since its last failure, from which the
/// median is computed. Both are keyed by routine id, so routines that live
/// inside app maps are measured too.
const V3: &str = "
CREATE TABLE route_stats (
    routine_id  TEXT NOT NULL,
    route_key   TEXT NOT NULL,
    app         TEXT,
    kind        TEXT NOT NULL,
    runs        INTEGER NOT NULL,
    ok          INTEGER NOT NULL,
    done_p50_ms INTEGER,
    PRIMARY KEY (routine_id, route_key)
);
CREATE INDEX route_stats_app ON route_stats (app, kind);

CREATE TABLE route_times (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id TEXT NOT NULL,
    route_key  TEXT NOT NULL,
    done_ms    INTEGER NOT NULL
);
CREATE INDEX route_times_route ON route_times (routine_id, route_key, seq);
";

/// Version 4 (D30): where a row came from when that is a user's file.
/// `routines.origin` is `user` for a routine from the user's routes folder,
/// `entities.origin` is `file` for an entry of the user's `entities.yaml`.
/// `NULL` otherwise.
const V4: &str = "
ALTER TABLE routines ADD COLUMN origin TEXT;
ALTER TABLE entities ADD COLUMN origin TEXT;
";

/// Version 5 (D35): the vocabulary. One `terms` row per (canonical,
/// source); `spoken_forms` and `projects` (hashes of project directories,
/// never paths) are JSON lists; `extra_forms` is 1 once a background job
/// added forms; `stale` is 1 for a term its source no longer has but that
/// is kept for its learned aliases or use. `term_aliases` maps each heard
/// string to one canonical. `vocab_version` counts changes.
const V5: &str = "
CREATE TABLE terms (
    canonical    TEXT NOT NULL,
    source       TEXT NOT NULL,
    spoken_forms TEXT NOT NULL DEFAULT '[]',
    extra_forms  INTEGER NOT NULL DEFAULT 0,
    last_used    INTEGER,
    stale        INTEGER NOT NULL DEFAULT 0,
    projects     TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (canonical, source)
);
CREATE TABLE term_aliases (
    heard      TEXT PRIMARY KEY,
    canonical  TEXT NOT NULL,
    confidence REAL NOT NULL,
    origin     TEXT NOT NULL
);
CREATE INDEX term_aliases_canonical ON term_aliases (canonical);
CREATE TABLE vocab_version (version INTEGER NOT NULL);
INSERT INTO vocab_version (version) VALUES (0);
";

/// Version 6: `TermSource::ProjectName` (a project's own names and its
/// non-registry dependencies, which never leave the machine). Rows stored
/// as `project` before it cannot tell a public dependency from a private
/// name, so all become `project_name`, the strict reading; the next
/// `set_project_terms` adds the public dependencies again as `project`.
const V6: &str = "
UPDATE terms SET source = 'project_name' WHERE source = 'project';
";

/// Version 7 (D38): phrases learned for existing routines, keyed by the
/// normalized phrase. Bundled phrases are not stored here: they ship in the
/// binary.
const V7: &str = "
CREATE TABLE learned_phrases (
    phrase    TEXT PRIMARY KEY NOT NULL,
    routine   TEXT NOT NULL,
    origin    TEXT NOT NULL,
    template  INTEGER NOT NULL,
    successes INTEGER NOT NULL DEFAULT 0,
    failures  INTEGER NOT NULL DEFAULT 0,
    last_used INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX learned_phrases_routine ON learned_phrases (routine);
";

/// Version 8: routines generated from apps' menu bars, by bundle id
/// (lowercased), and when each app's menus were last read.
const V8: &str = "
CREATE TABLE menu_routines (
    bundle_id TEXT NOT NULL,
    id        TEXT NOT NULL,
    body      TEXT NOT NULL,
    PRIMARY KEY (bundle_id, id)
);
CREATE TABLE menu_scans (
    bundle_id  TEXT PRIMARY KEY NOT NULL,
    version    TEXT NOT NULL,
    scanned_ms INTEGER NOT NULL
);
";

/// Version 9: the shortcuts of every scanned menu item, kept or left out
/// (JSON, `ScannedShortcut`), so a chord bound to a skipped item is
/// never taken for free. `NULL` for a scan stored before: that app gets no
/// standard window commands until it is scanned again.
const V9: &str = "
ALTER TABLE menu_scans ADD COLUMN shortcuts TEXT;
";

/// Version 10 (plan v2, 14: the route registry, offline parts). The
/// version of each app as last reported (`app_versions`, opaque text, the
/// same notion as `menu_scans.version`); the last verification of each
/// route per world (`route_verifications`: `fake` or `live`, `pass`,
/// `fail` or `unchecked`, the app and version it ran against); and
/// routines mined from an app's declared URL schemes or accessibility
/// landmarks (`mined_routines`, `community`/`shadow`, never matched).
const V10: &str = "
CREATE TABLE app_versions (
    bundle_id TEXT PRIMARY KEY NOT NULL,
    version   TEXT NOT NULL,
    seen_ms   INTEGER NOT NULL
);
CREATE TABLE route_verifications (
    routine_id  TEXT NOT NULL,
    route_key   TEXT NOT NULL,
    world       TEXT NOT NULL,
    bundle_id   TEXT,
    app_version TEXT,
    result      TEXT NOT NULL,
    detail      TEXT,
    verified_ms INTEGER NOT NULL,
    done_ms     INTEGER,
    PRIMARY KEY (routine_id, route_key, world)
);
CREATE INDEX route_verifications_bundle ON route_verifications (bundle_id);
CREATE TABLE mined_routines (
    bundle_id   TEXT NOT NULL,
    id          TEXT NOT NULL,
    kind        TEXT NOT NULL,
    app_version TEXT,
    mined_ms    INTEGER NOT NULL,
    body        TEXT NOT NULL,
    PRIMARY KEY (bundle_id, id)
);
";

/// Version 11: the menu path of each stored menu routine (JSON, titles
/// from the top-level menu down to the item, e.g. `["View", "Zoom In"]`;
/// never positions). `NULL` for a routine stored before, or stored without
/// a scan's paths.
const V11: &str = "
ALTER TABLE menu_routines ADD COLUMN path TEXT;
";

/// Every migration, in order. Migration `i` takes the schema from version
/// `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11];

/// The schema version this build creates and understands.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// Brings the database up to [`SCHEMA_VERSION`]. Returns the version found
/// before migrating.
pub(crate) fn migrate(conn: &mut Connection) -> Result<i64, StoreError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(engine)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)")
        .map_err(engine)?;
    let found: Option<i64> = tx
        .query_row("SELECT version FROM schema_version", [], |r| r.get(0))
        .optional()
        .map_err(engine)?;
    let found = match found {
        Some(v) => v,
        None => {
            tx.execute("INSERT INTO schema_version (version) VALUES (0)", [])
                .map_err(engine)?;
            0
        }
    };
    if found > SCHEMA_VERSION {
        return Err(StoreError::Engine(format!(
            "database schema version {found} is newer than this build ({SCHEMA_VERSION})"
        )));
    }
    for (done, sql) in MIGRATIONS.iter().enumerate().skip(found.max(0) as usize) {
        tx.execute_batch(sql).map_err(engine)?;
        tx.execute("UPDATE schema_version SET version = ?1", [done as i64 + 1])
            .map_err(engine)?;
    }
    tx.commit().map_err(engine)?;
    Ok(found)
}
