//! The SQLite implementation of [`Store`].

use crate::schema;
use crate::yaml::{trust_map, Trust, TrustNote};
use reflex_types::{
    AppId, AppMap, Entity, PlanBackend, Promotion, Route, RouteStats, Routine, RoutineId, SlotType,
    Source, Stats, Status, Store, StoreError, ValidationIssue,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// How many durations of passing runs are kept per routine for the median.
pub const KEPT_DURATIONS: usize = 50;

/// How many successful time-to-done values are kept per route, since its
/// last failure, for the median in [`RouteStats::done_p50_ms`].
pub const KEPT_ROUTE_TIMES: usize = 50;

/// Median time-to-done of one route kind in one app, for reports. See
/// [`SqliteStore::time_to_done_by_app`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRouteTimes {
    /// The app: the map's app for a map routine, `valid_for` for a stored
    /// routine, `None` when the routine names no app.
    pub app: Option<AppId>,
    /// The route kind: `api`, `link` or `ui`.
    pub kind: String,
    /// How many routes of this kind have records.
    pub routes: usize,
    /// Runs of those routes.
    pub runs: u64,
    /// Successful runs of those routes.
    pub ok: u64,
    /// Median of the kept successful times of those routes (each route's
    /// times since its last failure), in milliseconds. `None` when none are
    /// kept.
    pub done_p50_ms: Option<u64>,
}

/// How long a write waits for another connection's lock before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The default database file:
/// `~/Library/Application Support/Reflex/reflex.sqlite`.
///
/// `None` when `HOME` is not set. Nothing is created.
pub fn default_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Reflex")
            .join("reflex.sqlite"),
    )
}

/// Wraps any engine-level failure.
pub(crate) fn engine(e: impl Display) -> StoreError {
    StoreError::Engine(e.to_string())
}

/// The local store on one SQLite connection.
///
/// The connection sits behind a mutex, so one store can be shared between
/// threads. Several stores (or processes) may open the same file: file
/// databases use WAL and a busy timeout, and every write runs in an
/// immediate transaction.
pub struct SqliteStore {
    conn: Mutex<Connection>,
    /// The generated "open X" routines of installed apps, kept in memory
    /// only. See [`SqliteStore::load_at_start`].
    pub(crate) generated: Mutex<BTreeMap<RoutineId, Routine>>,
    /// The installed apps the generated routines were made from: the last
    /// load's, plus any added with [`SqliteStore::add_found_app`].
    pub(crate) installed: Mutex<Vec<crate::InstalledApp>>,
    /// The bundled phrases: the embedded `maps/phrases.yaml` unless
    /// replaced with [`SqliteStore::set_bundled_phrases`].
    pub(crate) bundled_phrases: Mutex<Vec<crate::ExportedPhrase>>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").finish_non_exhaustive()
    }
}

impl SqliteStore {
    /// Opens or creates the database at `path`, creating parent directories,
    /// and applies any missing migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| engine(format!("cannot create {}: {e}", parent.display())))?;
        }
        let conn = Connection::open(path).map_err(engine)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(engine)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(engine)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::Engine(format!(
                "cannot enable WAL, journal mode is {mode}"
            )));
        }
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(engine)?;
        Self::init(conn)
    }

    /// Opens a private, empty database in memory.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory().map_err(engine)?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        schema::migrate(&mut conn)?;
        Ok(SqliteStore {
            conn: Mutex::new(conn),
            generated: Mutex::new(BTreeMap::new()),
            installed: Mutex::new(Vec::new()),
            bundled_phrases: Mutex::new(crate::phrases::embedded_phrases()),
        })
    }

    /// The connection. A panic in another thread cannot leave a transaction
    /// open (it rolls back on drop), so a poisoned lock is safe to reuse.
    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` in an immediate transaction and commits when it succeeds.
    pub(crate) fn write<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(engine)?;
        let out = f(&tx)?;
        tx.commit().map_err(engine)?;
        Ok(out)
    }

    /// The schema version of the open database.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        self.conn()
            .query_row("SELECT version FROM schema_version", [], |r| r.get(0))
            .map_err(engine)
    }

    /// Like [`Store::put_routine`], and returns the non-fatal validation
    /// issues as warnings.
    pub fn put_routine_checked(
        &self,
        routine: &Routine,
    ) -> Result<Vec<ValidationIssue>, StoreError> {
        let warnings = check_routine(routine)?;
        self.write(|c| {
            guard_app_map_id(c, routine)?;
            write_routine(c, routine)
        })?;
        Ok(warnings)
    }

    /// Stores routines read from files, in one transaction: all or none.
    /// The routines should already have been through
    /// [`crate::apply_trust`] with the same `trust`.
    ///
    /// An import never replaces a routine of another source: a learned
    /// routine, or a bundled one under an external import, is kept and the
    /// import fails with `Invalid`. Replacing a routine of the same source
    /// (a re-import) keeps its measured `stats`, so they are never
    /// downgraded, and:
    ///
    /// - external: when the definition is unchanged, keeps status and
    ///   promotion; when it changed, the routine starts again in shadow with
    ///   no promotion, since what was earned was earned by other routes.
    /// - bundled: keeps promotion; the file can always lower the status, and
    ///   can raise it only together with a changed definition, so a routine
    ///   demoted at run time stays demoted across restarts until it is fixed.
    pub fn put_imported_routines(
        &self,
        routines: &[Routine],
        trust: Trust,
    ) -> Result<(), StoreError> {
        for r in routines {
            check_routine(r)?;
        }
        self.write(|c| store_routines(c, routines, trust))
    }

    /// Stores an app map with the given provenance, after applying the trust
    /// rules of [`crate::apply_trust`] to it. Returns what was changed or
    /// dropped. [`Store::put_app_map`] is this with [`Trust::External`].
    ///
    /// An external map is refused with `Invalid` when a bundled map exists
    /// for the same app, or when a bundled map of another app has the same
    /// bundle identifier. Its display names that a bundled map already uses
    /// (as a name or an app id) are dropped, so it cannot capture "open
    /// Slack". An external map for an app with no bundled map is stored as
    /// external, with those limits.
    pub fn put_app_map_with_trust(
        &self,
        map: &AppMap,
        trust: Trust,
    ) -> Result<Vec<TrustNote>, StoreError> {
        self.write(|c| store_map(c, map, trust))
    }

    /// Records one run of one route of a routine (amendment 2): `route_key`
    /// as [`Routine::route_key`] gives it, `ok` when every check passed and
    /// the goal held, and the time-to-done in milliseconds. Returns the
    /// route's updated stats. Not on the [`Store`] trait.
    ///
    /// Works for routines in the routine table and inside app maps (the
    /// routine a by-id read shows). `NotFound` for an unknown routine or a
    /// key that names none of its routes.
    ///
    /// `runs` and `ok` count every run. `done_p50_ms` is the median of the
    /// last [`KEPT_ROUTE_TIMES`] successful times **since the route's last
    /// failure**, and stays `None` until there are
    /// [`RouteStats::PROVEN_AFTER`] of them. A failure therefore clears the
    /// kept times: a proven route loses its place at once and must succeed
    /// three times in a row again before its time can put it ahead of the
    /// ladder order ([`RouteStats::proven_ms`]).
    pub fn record_route_run(
        &self,
        id: &RoutineId,
        route_key: &str,
        ok: bool,
        done_ms: u64,
    ) -> Result<RouteStats, StoreError> {
        self.write(|c| {
            let generated = || {
                let g = self.generated.lock().unwrap_or_else(|e| e.into_inner());
                g.get(id)
                    .map(|r| (r.clone(), r.valid_for.as_ref().map(|v| v.app.clone())))
            };
            let (routine, app) = resolve_routine(c, id)?
                .or_else(generated)
                .ok_or_else(|| not_found_routine(id))?;
            if !route_keys(&routine).iter().any(|(k, _)| k == route_key) {
                return Err(StoreError::NotFound(format!(
                    "route {route_key} of routine {id}"
                )));
            }
            let mut rs = all_route_stats(c)?
                .get(id)
                .and_then(|m| m.get(route_key).copied())
                .unwrap_or_default();
            rs.runs += 1;
            if ok {
                rs.ok += 1;
                c.execute(
                    "INSERT INTO route_times (routine_id, route_key, done_ms) VALUES (?1, ?2, ?3)",
                    params![
                        id.as_str(),
                        route_key,
                        i64::try_from(done_ms).unwrap_or(i64::MAX)
                    ],
                )
                .map_err(engine)?;
                c.execute(
                    "DELETE FROM route_times WHERE routine_id = ?1 AND route_key = ?2
                     AND seq NOT IN (SELECT seq FROM route_times
                         WHERE routine_id = ?1 AND route_key = ?2 ORDER BY seq DESC LIMIT ?3)",
                    params![id.as_str(), route_key, KEPT_ROUTE_TIMES as i64],
                )
                .map_err(engine)?;
                let times = route_times(c, id, route_key)?;
                rs.done_p50_ms = if times.len() as u64 >= RouteStats::PROVEN_AFTER {
                    median(times)
                } else {
                    None
                };
            } else {
                c.execute(
                    "DELETE FROM route_times WHERE routine_id = ?1 AND route_key = ?2",
                    params![id.as_str(), route_key],
                )
                .map_err(engine)?;
                rs.done_p50_ms = None;
            }
            upsert_route_stats(c, id, route_key, app.as_ref().map(AppId::as_str), &rs)?;
            Ok(rs)
        })
    }

    /// Median time-to-done per app and route kind, for reports, ordered by
    /// app (`None` first) then kind. Not on the [`Store`] trait.
    pub fn time_to_done_by_app(&self) -> Result<Vec<AppRouteTimes>, StoreError> {
        let conn = self.conn();
        let groups: Vec<(Option<String>, String, i64, i64, i64)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT app, kind, count(*), sum(runs), sum(ok) FROM route_stats
                     GROUP BY app, kind ORDER BY app, kind",
                )
                .map_err(engine)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(engine)?;
            rows.collect::<Result<_, _>>().map_err(engine)?
        };
        let mut out = Vec::new();
        for (app, kind, routes, runs, ok) in groups {
            let mut stmt = conn
                .prepare(
                    "SELECT t.done_ms FROM route_times t JOIN route_stats s
                     ON s.routine_id = t.routine_id AND s.route_key = t.route_key
                     WHERE s.app IS ?1 AND s.kind = ?2",
                )
                .map_err(engine)?;
            let times = stmt
                .query_map(params![app, kind], |r| r.get::<_, i64>(0))
                .map_err(engine)?
                .map(|v| v.map(|v| v.max(0) as u64).map_err(engine))
                .collect::<Result<Vec<u64>, _>>()?;
            out.push(AppRouteTimes {
                app: app.map(AppId::from),
                kind,
                routes: routes.max(0) as usize,
                runs: runs.max(0) as u64,
                ok: ok.max(0) as u64,
                done_p50_ms: median(times),
            });
        }
        Ok(out)
    }

    /// Whether the stored map of this app is bundled or external.
    pub fn app_map_provenance(&self, app: &AppId) -> Result<Option<Trust>, StoreError> {
        let text: Option<String> = self
            .conn()
            .query_row(
                "SELECT provenance FROM app_maps WHERE app = ?1",
                [app.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(engine)?;
        Ok(text.as_deref().map(Trust::from_stored))
    }

    fn modify_routine(
        &self,
        id: &RoutineId,
        f: impl FnOnce(&mut Routine),
    ) -> Result<(), StoreError> {
        self.write(|c| {
            let mut r = read_routine(c, id)?.ok_or_else(|| not_found_routine(id))?;
            f(&mut r);
            write_routine(c, &r)
        })
    }
}

/// Stores imported routines on `c`. See
/// [`SqliteStore::put_imported_routines`].
pub(crate) fn store_routines(
    c: &Connection,
    routines: &[Routine],
    trust: Trust,
) -> Result<(), StoreError> {
    for r in routines {
        guard_app_map_id(c, r)?;
        let stored = read_routine(c, &r.id)?;
        let merged = merge_import(stored.clone(), r.clone(), trust)?;
        check_routine(&merged)?;
        if stored.is_none() {
            // A routine that starts overriding a map routine of the same id
            // keeps only the records of the routes they share.
            if let Some((_, mapped)) = bundled_map_routines(c)?.get(&r.id) {
                drop_changed_routes(c, mapped, Some(&merged))?;
            }
        }
        write_routine(c, &merged)?;
    }
    Ok(())
}

/// Stores an app map on `c`. See [`SqliteStore::put_app_map_with_trust`].
pub(crate) fn store_map(
    c: &Connection,
    map: &AppMap,
    trust: Trust,
) -> Result<Vec<TrustNote>, StoreError> {
    let mut map = map.clone();
    let mut notes = trust_map(&mut map, trust);
    validate_map(&map)?;
    if trust == Trust::External {
        restrict_external_map(c, &mut map, &mut notes)?;
    } else {
        settle_table_routines(c, &map, &mut notes)?;
    }
    let old_map: Option<String> = c
        .query_row(
            "SELECT body FROM app_maps WHERE app = ?1",
            [map.app.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(engine)?;
    if let Some(old) = old_map {
        let old: AppMap = from_json(&old)?;
        for r in &old.routines {
            let new = map.routines.iter().find(|n| n.id == r.id);
            drop_changed_routes(c, r, new)?;
        }
    }
    for r in &mut map.routines {
        r.stats.routes.clear();
    }
    c.execute(
        "INSERT INTO app_maps (app, bundle_id, body, provenance) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (app) DO UPDATE
         SET bundle_id = excluded.bundle_id, body = excluded.body,
             provenance = excluded.provenance",
        params![
            map.app.as_str(),
            map.bundle_id,
            to_json(&map)?,
            trust.as_str()
        ],
    )
    .map_err(engine)?;
    if trust != Trust::External {
        reevaluate_external_maps(c, &mut notes)?;
    }
    Ok(notes)
}

/// Deletes a stored map and the route records of its routines that no other
/// routine still uses.
pub(crate) fn delete_map(c: &Connection, app: &str) -> Result<(), StoreError> {
    let body: Option<String> = c
        .query_row("SELECT body FROM app_maps WHERE app = ?1", [app], |r| {
            r.get(0)
        })
        .optional()
        .map_err(engine)?;
    let Some(body) = body else { return Ok(()) };
    c.execute("DELETE FROM app_maps WHERE app = ?1", [app])
        .map_err(engine)?;
    let map: AppMap = from_json(&body)?;
    let still_used = all_map_routines(c)?;
    for r in &map.routines {
        if !still_used.contains_key(&r.id) && read_routine(c, &r.id)?.is_none() {
            forget_routine_routes(c, &r.id)?;
        }
    }
    Ok(())
}

/// Deletes a routine-table entry with its durations. Its route records are
/// kept for a map routine of the same id, minus the routes it defines
/// differently.
pub(crate) fn delete_table_routine(c: &Connection, id: &RoutineId) -> Result<bool, StoreError> {
    let old = read_routine(c, id)?;
    c.execute(
        "DELETE FROM run_durations WHERE routine_id = ?1",
        [id.as_str()],
    )
    .map_err(engine)?;
    let n = c
        .execute("DELETE FROM routines WHERE id = ?1", [id.as_str()])
        .map_err(engine)?;
    if n > 0 {
        match all_map_routines(c)?.remove(id) {
            Some((_, mapped)) => {
                if let Some(old) = &old {
                    drop_changed_routes(c, old, Some(&mapped))?;
                }
            }
            None => forget_routine_routes(c, id)?,
        }
    }
    Ok(n > 0)
}

/// The kept successful times of one route.
fn route_times(c: &Connection, id: &RoutineId, key: &str) -> Result<Vec<u64>, StoreError> {
    let mut stmt = c
        .prepare("SELECT done_ms FROM route_times WHERE routine_id = ?1 AND route_key = ?2")
        .map_err(engine)?;
    let rows = stmt
        .query_map(params![id.as_str(), key], |r| r.get::<_, i64>(0))
        .map_err(engine)?;
    rows.map(|v| v.map(|v| v.max(0) as u64).map_err(engine))
        .collect()
}

fn not_found_routine(id: &RoutineId) -> StoreError {
    StoreError::NotFound(format!("routine {id}"))
}

pub(crate) fn to_json<T: Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(engine)
}

pub(crate) fn from_json<T: DeserializeOwned>(s: &str) -> Result<T, StoreError> {
    serde_json::from_str(s).map_err(|e| engine(format!("corrupt record: {e}")))
}

/// The serde name of a unit enum variant, for example `shadow` or `Contact`.
fn enum_text<T: Serialize>(v: &T) -> Result<String, StoreError> {
    match serde_json::to_value(v).map_err(engine)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn enum_from_text<T: DeserializeOwned>(s: String) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(s))
        .map_err(|e| engine(format!("corrupt record: {e}")))
}

/// The lookup key of a name: trimmed and lowercased.
pub(crate) fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The identity of an entity row: name key, app, kind and identifiers. The
/// identifiers are a sorted map, so their JSON is canonical.
pub(crate) fn entity_key(e: &Entity) -> Result<(String, String, String, String), StoreError> {
    Ok((
        name_key(&e.name),
        e.app.as_str().to_owned(),
        enum_text(&e.kind)?,
        to_json(&e.ids)?,
    ))
}

/// Validates a routine and returns its non-fatal issues, or `Invalid` with
/// every fatal message.
pub(crate) fn check_routine(r: &Routine) -> Result<Vec<ValidationIssue>, StoreError> {
    let (fatal, warnings): (Vec<_>, Vec<_>) = r.validate().into_iter().partition(|i| i.fatal);
    if fatal.is_empty() {
        Ok(warnings)
    } else {
        let messages: Vec<String> = fatal.into_iter().map(|i| i.message).collect();
        Err(StoreError::Invalid(format!(
            "routine {:?}: {}",
            r.id.as_str(),
            messages.join("; ")
        )))
    }
}

/// Writes a routine to the routine table. Its per-route stats go to the
/// `route_stats` table, not the body: the evidence of a route whose
/// definition changed since the stored version is dropped (a changed route
/// proves itself again), and the entries `r` carries are stored as given.
fn write_routine(c: &Connection, r: &Routine) -> Result<(), StoreError> {
    if let Some(old) = read_routine(c, &r.id)? {
        drop_changed_routes(c, &old, Some(r))?;
    }
    let app = r.valid_for.as_ref().map(|v| v.app.as_str().to_owned());
    let keys: HashSet<String> = route_keys(r).into_iter().map(|(k, _)| k).collect();
    for (key, rs) in r.stats.routes.iter().filter(|(k, _)| keys.contains(*k)) {
        upsert_route_stats(c, &r.id, key, app.as_deref(), rs)?;
    }
    let mut body = r.clone();
    body.stats.routes.clear();
    let r = &body;
    c.execute(
        "INSERT INTO routines (id, status, app, body) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (id) DO UPDATE
         SET status = excluded.status, app = excluded.app, body = excluded.body",
        params![
            r.id.as_str(),
            enum_text(&r.status)?,
            r.valid_for.as_ref().map(|v| v.app.as_str()),
            to_json(r)?
        ],
    )
    .map_err(engine)?;
    Ok(())
}

/// Every route of `r` with its key in [`Stats::routes`].
fn route_keys(r: &Routine) -> Vec<(String, &Route)> {
    (0..r.routes.len())
        .filter_map(|i| r.route_key(i).map(|k| (k, &r.routes[i])))
        .collect()
}

/// The kind of a route key: `ui` for `ui#1`.
fn route_kind(key: &str) -> &str {
    key.split('#').next().unwrap_or(key)
}

fn forget_route(c: &Connection, id: &RoutineId, key: &str) -> Result<(), StoreError> {
    for table in ["route_stats", "route_times"] {
        c.execute(
            &format!("DELETE FROM {table} WHERE routine_id = ?1 AND route_key = ?2"),
            params![id.as_str(), key],
        )
        .map_err(engine)?;
    }
    Ok(())
}

/// Forgets every route record of a routine id.
fn forget_routine_routes(c: &Connection, id: &RoutineId) -> Result<(), StoreError> {
    for table in ["route_stats", "route_times"] {
        c.execute(
            &format!("DELETE FROM {table} WHERE routine_id = ?1"),
            [id.as_str()],
        )
        .map_err(engine)?;
    }
    Ok(())
}

/// Drops the records of every route of `old` that `new` lacks or defines
/// differently under the same key.
fn drop_changed_routes(
    c: &Connection,
    old: &Routine,
    new: Option<&Routine>,
) -> Result<(), StoreError> {
    let kept: HashMap<String, &Route> = new
        .map(route_keys)
        .unwrap_or_default()
        .into_iter()
        .collect();
    for (key, route) in route_keys(old) {
        if kept.get(&key) != Some(&route) {
            forget_route(c, &old.id, &key)?;
        }
    }
    Ok(())
}

fn upsert_route_stats(
    c: &Connection,
    id: &RoutineId,
    key: &str,
    app: Option<&str>,
    rs: &RouteStats,
) -> Result<(), StoreError> {
    let int = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    c.execute(
        "INSERT INTO route_stats (routine_id, route_key, app, kind, runs, ok, done_p50_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (routine_id, route_key) DO UPDATE
         SET app = excluded.app, kind = excluded.kind, runs = excluded.runs,
             ok = excluded.ok, done_p50_ms = excluded.done_p50_ms",
        params![
            id.as_str(),
            key,
            app,
            route_kind(key),
            int(rs.runs),
            int(rs.ok),
            rs.done_p50_ms.map(int)
        ],
    )
    .map_err(engine)?;
    Ok(())
}

/// Every stored route record, by routine id then route key.
fn all_route_stats(
    c: &Connection,
) -> Result<HashMap<RoutineId, BTreeMap<String, RouteStats>>, StoreError> {
    let mut stmt = c
        .prepare("SELECT routine_id, route_key, runs, ok, done_p50_ms FROM route_stats")
        .map_err(engine)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })
        .map_err(engine)?;
    let mut out: HashMap<RoutineId, BTreeMap<String, RouteStats>> = HashMap::new();
    for row in rows {
        let (id, key, runs, ok, p50) = row.map_err(engine)?;
        out.entry(RoutineId::from(id)).or_default().insert(
            key,
            RouteStats {
                runs: runs.max(0) as u64,
                ok: ok.max(0) as u64,
                done_p50_ms: p50.map(|v| v.max(0) as u64),
            },
        );
    }
    Ok(out)
}

/// Puts the stored route records into the routine's `stats.routes`.
fn overlay_routes(r: &mut Routine, all: &HashMap<RoutineId, BTreeMap<String, RouteStats>>) {
    if let Some(routes) = all.get(&r.id) {
        for (key, rs) in routes {
            r.stats.routes.insert(key.clone(), *rs);
        }
    }
}

/// Every routine inside a stored map that reads would show, by id, with the
/// map's app: bundled maps first, then external ones (after their limits).
fn all_map_routines(c: &Connection) -> Result<BTreeMap<RoutineId, (AppId, Routine)>, StoreError> {
    let mut out = bundled_map_routines(c)?;
    let idx = BundledIndex::load(c)?;
    let rows: Vec<(String, String)> = {
        let mut stmt = c
            .prepare(
                "SELECT body, provenance FROM app_maps WHERE provenance NOT IN ('bundled', 'user') ORDER BY app",
            )
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)?
    };
    for (body, prov) in rows {
        if let Some(map) = stored_map(&body, &prov, &idx)? {
            for r in map.routines {
                out.entry(r.id.clone()).or_insert((map.app.clone(), r));
            }
        }
    }
    Ok(out)
}

/// The routine a by-id read shows, with the app its route records belong
/// to: the routine-table entry, except that a bundled map's routine wins
/// over a non-app-map entry; otherwise a map routine.
fn resolve_routine(
    c: &Connection,
    id: &RoutineId,
) -> Result<Option<(Routine, Option<AppId>)>, StoreError> {
    let table = read_routine(c, id)?;
    if let Some(r) = &table {
        if r.source == Source::AppMap {
            let app = r.valid_for.as_ref().map(|v| v.app.clone());
            return Ok(Some((r.clone(), app)));
        }
        if let Some((app, m)) = bundled_map_routines(c)?.remove(id) {
            return Ok(Some((m, Some(app))));
        }
        let app = r.valid_for.as_ref().map(|v| v.app.clone());
        return Ok(Some((r.clone(), app)));
    }
    Ok(all_map_routines(c)?
        .remove(id)
        .map(|(app, r)| (r, Some(app))))
}

pub(crate) fn read_routine(c: &Connection, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
    let body: Option<String> = c
        .query_row(
            "SELECT body FROM routines WHERE id = ?1",
            [id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(engine)?;
    body.as_deref().map(from_json).transpose()
}

fn bodies<T: DeserializeOwned>(
    c: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>, StoreError> {
    let mut stmt = c.prepare(sql).map_err(engine)?;
    let rows = stmt
        .query_map(params, |r| r.get::<_, String>(0))
        .map_err(engine)?;
    rows.map(|b| from_json(&b.map_err(engine)?)).collect()
}

/// The median of the values, the mean of the two middle ones when the count
/// is even (rounded down). `None` when empty.
fn median(mut values: Vec<u64>) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        let (a, b) = (values[mid - 1], values[mid]);
        Some(a / 2 + b / 2 + (a % 2 + b % 2) / 2)
    }
}

/// The part of a routine an author writes: everything but the trust fields.
fn definition(r: &Routine) -> Routine {
    Routine {
        stats: Stats::default(),
        promotion: Promotion::default(),
        status: Status::default(),
        ..r.clone()
    }
}

/// Merges an imported routine with the stored one of the same id. See
/// [`SqliteStore::put_imported_routines`].
fn merge_import(
    stored: Option<Routine>,
    mut incoming: Routine,
    trust: Trust,
) -> Result<Routine, StoreError> {
    let Some(old) = stored else {
        return Ok(incoming);
    };
    if old.source != incoming.source {
        return Err(StoreError::Invalid(format!(
            "routine {:?}: the id is taken by a {} routine, which an import never replaces",
            incoming.id.as_str(),
            enum_text(&old.source)?
        )));
    }
    let unchanged = definition(&old) == definition(&incoming);
    incoming.stats = old.stats.clone();
    match trust {
        Trust::External => {
            if unchanged {
                incoming.status = old.status;
                incoming.promotion = old.promotion;
            }
        }
        Trust::User => {
            // The user's file says what the status is (D30).
            incoming.promotion = old.promotion;
        }
        Trust::Bundled => {
            incoming.promotion = old.promotion;
            if unchanged && incoming.status == Status::Active {
                incoming.status = old.status;
            }
        }
    }
    Ok(incoming)
}

/// What the bundled maps own, every key normalized with [`name_key`]: app
/// ids, display names and bundle ids, each with the bundled app that owns it.
struct BundledIndex {
    /// App ids and display names.
    taken: HashMap<String, AppId>,
    /// Bundle identifiers.
    bundle_ids: HashMap<String, AppId>,
}

impl BundledIndex {
    fn load(c: &Connection) -> Result<Self, StoreError> {
        let maps: Vec<AppMap> = bodies(
            c,
            "SELECT body FROM app_maps WHERE provenance IN ('bundled', 'user') ORDER BY app",
            [],
        )?;
        let mut idx = BundledIndex {
            taken: HashMap::new(),
            bundle_ids: HashMap::new(),
        };
        for m in maps {
            idx.taken
                .entry(name_key(m.app.as_str()))
                .or_insert(m.app.clone());
            for n in &m.names {
                idx.taken.entry(name_key(n)).or_insert(m.app.clone());
            }
            idx.bundle_ids
                .entry(name_key(&m.bundle_id))
                .or_insert(m.app.clone());
        }
        Ok(idx)
    }

    /// Applies the bundled maps' exclusions to an external map: `Err` with
    /// the reason when the map must not exist at all (its app id is a bundled
    /// app id or display name, or its bundle id is a bundled one), otherwise
    /// drops its display names a bundled map owns and notes each.
    fn restrict(&self, map: &mut AppMap, notes: &mut Vec<TrustNote>) -> Result<(), String> {
        let key = name_key(map.app.as_str());
        if let Some(owner) = self.taken.get(&key) {
            return Err(if name_key(owner.as_str()) == key {
                format!(
                    "app map {}: a bundled map exists for this app ({owner}); an external map \
                     cannot replace or modify it",
                    map.app
                )
            } else {
                format!(
                    "app map {}: the app id is a name of the bundled map of {owner}",
                    map.app
                )
            });
        }
        if let Some(owner) = self.bundle_ids.get(&name_key(&map.bundle_id)) {
            return Err(format!(
                "app map {}: bundle id {} belongs to the bundled map of {owner}",
                map.app, map.bundle_id
            ));
        }
        let names = std::mem::take(&mut map.names);
        for name in names {
            match self.taken.get(&name_key(&name)) {
                Some(owner) => notes.push(TrustNote {
                    routine: None,
                    message: format!(
                        "name {name:?} dropped: the bundled map of {owner} already uses it"
                    ),
                }),
                None => map.names.push(name),
            }
        }
        Ok(())
    }
}

/// The store-side limits on an external map being stored: it may not take
/// a bundled app id, display name or bundle id, nor the id of an app-map
/// routine, and loses the display names a bundled map owns.
fn restrict_external_map(
    c: &Connection,
    map: &mut AppMap,
    notes: &mut Vec<TrustNote>,
) -> Result<(), StoreError> {
    BundledIndex::load(c)?
        .restrict(map, notes)
        .map_err(StoreError::Invalid)?;
    for r in &map.routines {
        guard_app_map_id(c, r)?;
    }
    Ok(())
}

/// After a bundled map is stored, in the same transaction: every external
/// map that now conflicts with a bundled map loses what it took. One that
/// shares an app id, a display name as app id, or a bundle id with a bundled
/// map is deleted; one that only shares display names loses those names.
fn reevaluate_external_maps(c: &Connection, notes: &mut Vec<TrustNote>) -> Result<(), StoreError> {
    let idx = BundledIndex::load(c)?;
    let mut app_map_ids: HashSet<RoutineId> = bundled_map_routines(c)?.into_keys().collect();
    let table: Vec<Routine> = bodies(c, "SELECT body FROM routines", [])?;
    app_map_ids.extend(
        table
            .into_iter()
            .filter(|r| r.source == Source::AppMap)
            .map(|r| r.id),
    );
    let rows: Vec<(String, String)> = {
        let mut stmt = c
            .prepare("SELECT app, body FROM app_maps WHERE provenance NOT IN ('bundled', 'user') ORDER BY app")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(engine)?;
        rows.collect::<Result<_, _>>().map_err(engine)?
    };
    for (app, body) in rows {
        let mut map: AppMap = from_json(&body)?;
        let mut dropped = Vec::new();
        match idx.restrict(&mut map, &mut dropped) {
            Err(reason) => {
                c.execute("DELETE FROM app_maps WHERE app = ?1", [&app])
                    .map_err(engine)?;
                for r in &map.routines {
                    if !app_map_ids.contains(&r.id) {
                        forget_routine_routes(c, &r.id)?;
                    }
                }
                notes.push(TrustNote {
                    routine: None,
                    message: format!("external map {app} removed: {reason}"),
                });
            }
            Ok(()) => {
                let routines = std::mem::take(&mut map.routines);
                for r in routines {
                    if app_map_ids.contains(&r.id) {
                        // Its records were made under the external routine:
                        // the bundled one proves itself afresh.
                        forget_routine_routes(c, &r.id)?;
                        dropped.push(TrustNote {
                            routine: Some(r.id.clone()),
                            message: format!(
                                "routine {} removed: the id belongs to a bundled routine",
                                r.id
                            ),
                        });
                    } else {
                        map.routines.push(r);
                    }
                }
                if dropped.is_empty() {
                    continue;
                }
                c.execute(
                    "UPDATE app_maps SET body = ?1 WHERE app = ?2",
                    params![to_json(&map)?, app],
                )
                .map_err(engine)?;
                notes.extend(dropped.into_iter().map(|n| TrustNote {
                    routine: n.routine,
                    message: format!("external map {app}: {}", n.message),
                }));
            }
        }
    }
    Ok(())
}

/// Every routine inside a bundled app map, by id, with the map's app. The
/// first map in app order wins a clash.
pub(crate) fn bundled_map_routines(
    c: &Connection,
) -> Result<BTreeMap<RoutineId, (AppId, Routine)>, StoreError> {
    let maps: Vec<AppMap> = bodies(
        c,
        "SELECT body FROM app_maps WHERE provenance IN ('bundled', 'user') ORDER BY app",
        [],
    )?;
    let mut out = BTreeMap::new();
    for map in maps {
        for r in map.routines {
            out.entry(r.id.clone()).or_insert((map.app.clone(), r));
        }
    }
    Ok(out)
}

/// Refuses a routine that is not an app-map routine when its id belongs to
/// an app-map routine: one inside a bundled map, or a stored routine with
/// source `app_map`. Learned, community and external routines can never take
/// a bundled id, so they can never stand in for a bundled routine.
fn guard_app_map_id(c: &Connection, r: &Routine) -> Result<(), StoreError> {
    if r.source == Source::AppMap {
        return Ok(());
    }
    let refuse = |owner: String| {
        Err(StoreError::Invalid(format!(
            "routine {:?}: the id belongs to {owner}; a {} routine can never use it",
            r.id.as_str(),
            enum_text(&r.source).unwrap_or_default()
        )))
    };
    if let Some((app, _)) = bundled_map_routines(c)?.get(&r.id) {
        return refuse(format!("a routine of the bundled {app} map"));
    }
    if read_routine(c, &r.id)?.is_some_and(|old| old.source == Source::AppMap) {
        return refuse("a bundled routine".to_owned());
    }
    Ok(())
}

/// Settles the stored routines of another source that share an id with a
/// routine of the bundled map being stored, noting each: a community
/// (imported) routine is deleted, with its records, since an external import
/// may never hold a bundled id; a learned routine, the user's own, is kept
/// but hidden by the bundled routine on every read.
fn settle_table_routines(
    c: &Connection,
    map: &AppMap,
    notes: &mut Vec<TrustNote>,
) -> Result<(), StoreError> {
    for r in &map.routines {
        let Some(old) = read_routine(c, &r.id)? else {
            continue;
        };
        let message = match old.source {
            Source::AppMap => continue,
            Source::Community => {
                c.execute("DELETE FROM routines WHERE id = ?1", [r.id.as_str()])
                    .map_err(engine)?;
                c.execute(
                    "DELETE FROM run_durations WHERE routine_id = ?1",
                    [r.id.as_str()],
                )
                .map_err(engine)?;
                forget_routine_routes(c, &r.id)?;
                "removed the stored community routine with the same id".to_owned()
            }
            Source::Learned => "hides the stored learned routine with the same id".to_owned(),
        };
        notes.push(TrustNote {
            routine: Some(r.id.clone()),
            message,
        });
    }
    Ok(())
}

/// Reads a stored map. An external one (rows from before provenance was
/// stored are external) gets the external trust rules and the bundled maps'
/// exclusions again; `None` when the exclusions say it must not exist.
fn stored_map(
    body: &str,
    provenance: &str,
    bundled: &BundledIndex,
) -> Result<Option<AppMap>, StoreError> {
    let mut map: AppMap = from_json(body)?;
    if Trust::from_stored(provenance) == Trust::External {
        trust_map(&mut map, Trust::External);
        if bundled.restrict(&mut map, &mut Vec::new()).is_err() {
            return Ok(None);
        }
    }
    Ok(Some(map))
}

fn validate_map(map: &AppMap) -> Result<(), StoreError> {
    map.routines
        .iter()
        .try_for_each(|r| check_routine(r).map(drop))
}

impl SqliteStore {
    /// [`Store::all_routines`], with the bundled and learned phrases added
    /// as triggers when `phrases` is true.
    pub(crate) fn collect_routines(
        &self,
        status: Option<Status>,
        phrases: bool,
    ) -> Result<Vec<Routine>, StoreError> {
        let mut by_id: BTreeMap<RoutineId, Routine> = BTreeMap::new();
        let maps = self.app_maps()?;
        for map in &maps {
            for r in &map.routines {
                let keep_bundled = by_id
                    .get(&r.id)
                    .is_some_and(|prev| prev.source == Source::AppMap);
                if !keep_bundled {
                    by_id.insert(r.id.clone(), r.clone());
                }
            }
        }
        for r in self.routines(None)? {
            // A non-app-map entry never overrides an app-map routine.
            let hides_app_map = by_id
                .get(&r.id)
                .is_some_and(|prev| prev.source == Source::AppMap && r.source != Source::AppMap);
            if !hides_app_map {
                by_id.insert(r.id.clone(), r);
            }
        }
        let records = all_route_stats(&self.conn())?;
        for (id, r) in self
            .generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            by_id.entry(id.clone()).or_insert_with(|| {
                let mut r = r.clone();
                overlay_routes(&mut r, &records);
                r
            });
        }
        let mut all: Vec<Routine> = by_id.into_values().collect();
        if phrases {
            self.overlay_phrases(&mut all)?;
        }
        // Evidence from another app version, or a failed live
        // verification: read as shadow (plan v2, 14.4).
        self.apply_version_gate(&mut all)?;
        Ok(all
            .into_iter()
            .filter(|r| status.is_none_or(|s| r.status == s))
            .collect())
    }

    /// Every routine, generated ones included, without bundled or learned
    /// phrases.
    pub(crate) fn base_routines(&self) -> Result<Vec<Routine>, StoreError> {
        self.collect_routines(None, false)
    }
}

impl Store for SqliteStore {
    /// Validates and stores the routine as given. This is the learner's
    /// path: trust fields are taken as given, and `validate` still refuses an
    /// active routine that has not earned promotion unless it is an app-map
    /// routine. A routine that is not an app-map routine can never take the
    /// id of an app-map routine (`Invalid`). Untrusted files go through
    /// [`SqliteStore::load_dir`].
    fn put_routine(&self, routine: &Routine) -> Result<(), StoreError> {
        self.put_routine_checked(routine).map(drop)
    }

    /// Sets a routine's status.
    ///
    /// Only routines in the routine table can change; a routine that lives
    /// only in an app map is `NotFound`.
    fn set_status(&self, id: &RoutineId, status: Status) -> Result<(), StoreError> {
        self.modify_routine(id, |r| r.status = status)
    }

    /// Sets a routine's promotion progress.
    ///
    /// Only routines in the routine table can change; a routine that lives
    /// only in an app map is `NotFound`.
    fn set_promotion(&self, id: &RoutineId, promotion: Promotion) -> Result<(), StoreError> {
        self.modify_routine(id, |r| r.promotion = promotion)
    }

    /// The routine table plus the routines of every app map, ordered by id.
    ///
    ///
    /// A routine-table entry wins over a map routine with the same id, except
    /// that nothing but an app-map routine overrides an app-map routine. Map
    /// routines keep the source their import gave them: `app_map` from a
    /// bundled map, `community` (and `shadow`) from an external one. The
    /// status filter applies after that precedence, so a demoted table entry
    /// hides an active map routine of the same id. Between maps, a bundled
    /// map's routine wins over an external map's routine of the same id.
    /// The generated "open X" routines of installed apps come last: any
    /// stored routine of the same id hides one.
    fn all_routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        self.collect_routines(status, true)
    }

    /// The routine-table entry, except that a non-app-map entry never
    /// stands in for a bundled map's routine of the same id: then the map's
    /// routine is returned. Imports and `put_routine` refuse such ids; this
    /// covers rows written before that rule, and learned routines that a
    /// later bundled map hides.
    ///
    /// Only routines in the routine table are returned here; `stats.routes`
    /// holds the recorded per-route results.
    fn routine(&self, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
        let conn = self.conn();
        let found = match read_routine(&conn, id)? {
            Some(r) if r.source != Source::AppMap => Some(
                bundled_map_routines(&conn)?
                    .remove(id)
                    .map_or(r, |(_, mapped)| mapped),
            ),
            other => other,
        };
        let Some(mut r) = found else {
            return Ok(None);
        };
        overlay_routes(&mut r, &all_route_stats(&conn)?);
        drop(conn);
        self.apply_version_gate(std::slice::from_mut(&mut r))?;
        Ok(Some(r))
    }

    fn routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        let status = status.as_ref().map(enum_text).transpose()?;
        let conn = self.conn();
        let mut out: Vec<Routine> = bodies(
            &conn,
            "SELECT body FROM routines WHERE (?1 IS NULL OR status = ?1) ORDER BY id",
            [status],
        )?;
        let records = all_route_stats(&conn)?;
        for r in &mut out {
            overlay_routes(r, &records);
        }
        Ok(out)
    }

    fn delete_routine(&self, id: &RoutineId) -> Result<bool, StoreError> {
        self.write(|c| delete_table_routine(c, id))
    }

    fn record_run(&self, id: &RoutineId, ok: bool, elapsed_ms: u64) -> Result<(), StoreError> {
        self.write(|c| {
            let mut r = read_routine(c, id)?.ok_or_else(|| not_found_routine(id))?;
            r.stats.runs += 1;
            if ok {
                r.stats.ok += 1;
                let ms = i64::try_from(elapsed_ms).unwrap_or(i64::MAX);
                c.execute(
                    "INSERT INTO run_durations (routine_id, elapsed_ms) VALUES (?1, ?2)",
                    params![id.as_str(), ms],
                )
                .map_err(engine)?;
                c.execute(
                    "DELETE FROM run_durations WHERE routine_id = ?1 AND seq NOT IN (
                         SELECT seq FROM run_durations WHERE routine_id = ?1
                         ORDER BY seq DESC LIMIT ?2)",
                    params![id.as_str(), KEPT_DURATIONS as i64],
                )
                .map_err(engine)?;
                let mut stmt = c
                    .prepare("SELECT elapsed_ms FROM run_durations WHERE routine_id = ?1")
                    .map_err(engine)?;
                let kept = stmt
                    .query_map([id.as_str()], |row| row.get::<_, i64>(0))
                    .map_err(engine)?
                    .map(|v| v.map(|v| v.max(0) as u64).map_err(engine))
                    .collect::<Result<Vec<u64>, _>>()?;
                r.stats.p50_ms = median(kept);
            }
            write_routine(c, &r)
        })
    }

    /// The name is stored trimmed of surrounding whitespace. An entry from
    /// the user's `entities.yaml` with the same name, app, kind and ids is
    /// never overwritten; only its `last_used` moves forward.
    fn put_entity(&self, entity: &Entity) -> Result<(), StoreError> {
        let (name, app, kind, ids) = entity_key(entity)?;
        let mut stored = entity.clone();
        stored.name = entity.name.trim().to_owned();
        self.write(|c| {
            let file_row: Option<String> = c
                .query_row(
                    "SELECT body FROM entities WHERE name_key = ?1 AND app = ?2 AND kind = ?3
                     AND ids_key = ?4 AND origin = 'file'",
                    params![name, app, kind, ids],
                    |r| r.get(0),
                )
                .optional()
                .map_err(engine)?;
            if let Some(body) = file_row {
                // A hand-written entry is never overwritten: only its last
                // use moves forward.
                let mut kept: Entity = from_json(&body)?;
                kept.last_used = kept.last_used.max(entity.last_used.clone());
                c.execute(
                    "UPDATE entities SET last_used = ?1, body = ?2 WHERE name_key = ?3
                     AND app = ?4 AND kind = ?5 AND ids_key = ?6",
                    params![kept.last_used, to_json(&kept)?, name, app, kind, ids],
                )
                .map_err(engine)?;
                return Ok(());
            }
            let body = to_json(&stored)?;
            c.execute(
                "INSERT INTO entities (name_key, app, kind, ids_key, last_used, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (name_key, app, kind, ids_key) DO UPDATE
                 SET last_used = excluded.last_used, body = excluded.body",
                params![name, app, kind, ids, entity.last_used, body],
            )
            .map_err(engine)?;
            Ok(())
        })
    }

    fn find_entities(
        &self,
        name: &str,
        app: Option<&AppId>,
        kind: Option<SlotType>,
    ) -> Result<Vec<Entity>, StoreError> {
        let kind = kind.as_ref().map(enum_text).transpose()?;
        bodies(
            &self.conn(),
            "SELECT body FROM entities
             WHERE name_key = ?1 AND (?2 IS NULL OR app = ?2) AND (?3 IS NULL OR kind = ?3)
             ORDER BY last_used IS NULL, last_used DESC, seq",
            params![name_key(name), app.map(AppId::as_str), kind],
        )
    }

    fn entities(&self) -> Result<Vec<Entity>, StoreError> {
        bodies(
            &self.conn(),
            "SELECT body FROM entities ORDER BY app, name_key, seq",
            [],
        )
    }

    fn touch_entity(&self, entity: &Entity, when: &str) -> Result<(), StoreError> {
        let (name, app, kind, ids) = entity_key(entity)?;
        self.write(|c| {
            let row: Option<(i64, String)> = c
                .query_row(
                    "SELECT seq, body FROM entities
                     WHERE name_key = ?1 AND app = ?2 AND kind = ?3 AND ids_key = ?4",
                    params![name, app, kind, ids],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(engine)?;
            let (seq, body) = row.ok_or_else(|| {
                StoreError::NotFound(format!("entity {:?} in {}", entity.name, entity.app))
            })?;
            let mut stored: Entity = from_json(&body)?;
            stored.last_used = Some(when.to_owned());
            c.execute(
                "UPDATE entities SET last_used = ?1, body = ?2 WHERE seq = ?3",
                params![when, to_json(&stored)?, seq],
            )
            .map_err(engine)?;
            Ok(())
        })
    }

    /// Stores the map as **external**: the trait cannot say where a map came
    /// from, so it gets the restrictive reading. Code that ships a trusted
    /// map uses [`SqliteStore::put_app_map_with_trust`] with
    /// [`Trust::Bundled`].
    fn put_app_map(&self, map: &AppMap) -> Result<(), StoreError> {
        self.put_app_map_with_trust(map, Trust::External).map(drop)
    }

    /// An external map comes back with the external limits and the bundled
    /// maps' exclusions applied, whatever its stored body holds, and not at
    /// all when it conflicts with a bundled map.
    fn app_map(&self, app: &AppId) -> Result<Option<AppMap>, StoreError> {
        let conn = self.conn();
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT body, provenance FROM app_maps WHERE app = ?1",
                [app.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(engine)?;
        let Some((body, prov)) = row else {
            return Ok(None);
        };
        let mut map = stored_map(&body, &prov, &BundledIndex::load(&conn)?)?;
        if let Some(map) = &mut map {
            let records = all_route_stats(&conn)?;
            for r in &mut map.routines {
                overlay_routes(r, &records);
            }
        }
        Ok(map)
    }

    fn app_maps(&self) -> Result<Vec<AppMap>, StoreError> {
        let conn = self.conn();
        let bundled = BundledIndex::load(&conn)?;
        let mut stmt = conn
            .prepare("SELECT body, provenance FROM app_maps ORDER BY app")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(engine)?;
        let records = all_route_stats(&conn)?;
        let mut out = Vec::new();
        for row in rows {
            let (body, prov) = row.map_err(engine)?;
            if let Some(mut map) = stored_map(&body, &prov, &bundled)? {
                for r in &mut map.routines {
                    overlay_routes(r, &records);
                }
                out.push(map);
            }
        }
        Ok(out)
    }

    /// The explicit record set by [`Store::set_plan_backend`] when there is
    /// one, else the `plan_backend` of the app's **bundled** map, else
    /// `None`. An external map never chooses the backend.
    fn plan_backend(&self, app: &AppId) -> Result<Option<PlanBackend>, StoreError> {
        let explicit: Option<String> = self
            .conn()
            .query_row(
                "SELECT backend FROM plan_backends WHERE app = ?1",
                [app.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(engine)?;
        match explicit {
            Some(text) => enum_from_text(text).map(Some),
            None => {
                let body: Option<String> = self
                    .conn()
                    .query_row(
                        "SELECT body FROM app_maps WHERE app = ?1 AND provenance IN ('bundled', 'user')",
                        [app.as_str()],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(engine)?;
                Ok(body
                    .as_deref()
                    .map(from_json::<AppMap>)
                    .transpose()?
                    .and_then(|m| m.plan_backend))
            }
        }
    }

    fn set_plan_backend(&self, app: &AppId, backend: PlanBackend) -> Result<(), StoreError> {
        let text = enum_text(&backend)?;
        self.write(|c| {
            c.execute(
                "INSERT INTO plan_backends (app, backend) VALUES (?1, ?2)
                 ON CONFLICT (app) DO UPDATE SET backend = excluded.backend",
                params![app.as_str(), text],
            )
            .map_err(engine)?;
            Ok(())
        })
    }

    /// Schemes are stored trimmed and lowercased, without duplicates. An
    /// empty list removes the bundle.
    fn put_url_schemes(&self, bundle_id: &str, schemes: &[String]) -> Result<(), StoreError> {
        let schemes: HashSet<String> = schemes
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self.write(|c| {
            c.execute("DELETE FROM url_schemes WHERE bundle_id = ?1", [bundle_id])
                .map_err(engine)?;
            for s in &schemes {
                c.execute(
                    "INSERT INTO url_schemes (scheme, bundle_id) VALUES (?1, ?2)",
                    params![s, bundle_id],
                )
                .map_err(engine)?;
            }
            Ok(())
        })
    }

    /// Ignores case and surrounding whitespace. Ordered by bundle identifier.
    fn apps_for_scheme(&self, scheme: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT bundle_id FROM url_schemes WHERE scheme = ?1 ORDER BY bundle_id")
            .map_err(engine)?;
        let rows = stmt
            .query_map([scheme.trim().to_lowercase()], |r| r.get::<_, String>(0))
            .map_err(engine)?;
        rows.map(|r| r.map_err(engine)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![7]), Some(7));
        assert_eq!(median(vec![3, 1, 2]), Some(2));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
        assert_eq!(median(vec![u64::MAX, u64::MAX]), Some(u64::MAX));
    }

    #[test]
    fn default_path_is_under_application_support() {
        if let Some(p) = default_path() {
            assert!(p.ends_with("Library/Application Support/Reflex/reflex.sqlite"));
        }
    }
}
