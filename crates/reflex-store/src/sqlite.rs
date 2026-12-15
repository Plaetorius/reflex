//! The SQLite implementation of [`Store`].

use crate::schema;
use reflex_types::{
    AppId, AppMap, Entity, PlanBackend, Promotion, Routine, RoutineId, SlotType, Source, Status,
    Store, StoreError, ValidationIssue,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// How many durations of passing runs are kept per routine for the median.
pub const KEPT_DURATIONS: usize = 50;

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
        })
    }

    /// The connection. A panic in another thread cannot leave a transaction
    /// open (it rolls back on drop), so a poisoned lock is safe to reuse.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` in an immediate transaction and commits when it succeeds.
    fn write<T>(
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
        self.write(|c| write_routine(c, routine))?;
        Ok(warnings)
    }

    /// Stores several already-valid routines in one transaction. All or none.
    pub(crate) fn put_routines(&self, routines: &[Routine]) -> Result<(), StoreError> {
        for r in routines {
            check_routine(r)?;
        }
        self.write(|c| routines.iter().try_for_each(|r| write_routine(c, r)))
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

fn not_found_routine(id: &RoutineId) -> StoreError {
    StoreError::NotFound(format!("routine {id}"))
}

fn to_json<T: Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(engine)
}

fn from_json<T: DeserializeOwned>(s: &str) -> Result<T, StoreError> {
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
fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The identity of an entity row: name key, app, kind and identifiers. The
/// identifiers are a sorted map, so their JSON is canonical.
fn entity_key(e: &Entity) -> Result<(String, String, String, String), StoreError> {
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

fn write_routine(c: &Connection, r: &Routine) -> Result<(), StoreError> {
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

fn read_routine(c: &Connection, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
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

fn validate_map(map: &AppMap) -> Result<(), StoreError> {
    map.routines
        .iter()
        .try_for_each(|r| check_routine(r).map(drop))
}

impl Store for SqliteStore {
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
    /// A routine-table entry wins over a map routine with the same id. Map
    /// routines come back with `source` set to [`Source::AppMap`]. The
    /// status filter applies after that precedence, so a demoted table entry
    /// hides an active map routine of the same id.
    fn all_routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        let mut by_id: BTreeMap<RoutineId, Routine> = BTreeMap::new();
        for map in self.app_maps()? {
            for mut r in map.routines {
                r.source = Source::AppMap;
                by_id.insert(r.id.clone(), r);
            }
        }
        for r in self.routines(None)? {
            by_id.insert(r.id.clone(), r);
        }
        Ok(by_id
            .into_values()
            .filter(|r| status.is_none_or(|s| r.status == s))
            .collect())
    }

    fn routine(&self, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
        read_routine(&self.conn(), id)
    }

    fn routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
        let status = status.as_ref().map(enum_text).transpose()?;
        bodies(
            &self.conn(),
            "SELECT body FROM routines WHERE (?1 IS NULL OR status = ?1) ORDER BY id",
            [status],
        )
    }

    fn delete_routine(&self, id: &RoutineId) -> Result<bool, StoreError> {
        self.write(|c| {
            c.execute(
                "DELETE FROM run_durations WHERE routine_id = ?1",
                [id.as_str()],
            )
            .map_err(engine)?;
            let n = c
                .execute("DELETE FROM routines WHERE id = ?1", [id.as_str()])
                .map_err(engine)?;
            Ok(n > 0)
        })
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

    /// The name is stored trimmed of surrounding whitespace.
    fn put_entity(&self, entity: &Entity) -> Result<(), StoreError> {
        let (name, app, kind, ids) = entity_key(entity)?;
        let mut stored = entity.clone();
        stored.name = entity.name.trim().to_owned();
        let body = to_json(&stored)?;
        self.write(|c| {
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

    fn put_app_map(&self, map: &AppMap) -> Result<(), StoreError> {
        validate_map(map)?;
        let body = to_json(map)?;
        self.write(|c| {
            c.execute(
                "INSERT INTO app_maps (app, bundle_id, body) VALUES (?1, ?2, ?3)
                 ON CONFLICT (app) DO UPDATE
                 SET bundle_id = excluded.bundle_id, body = excluded.body",
                params![map.app.as_str(), map.bundle_id, body],
            )
            .map_err(engine)?;
            Ok(())
        })
    }

    fn app_map(&self, app: &AppId) -> Result<Option<AppMap>, StoreError> {
        let body: Option<String> = self
            .conn()
            .query_row(
                "SELECT body FROM app_maps WHERE app = ?1",
                [app.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(engine)?;
        body.as_deref().map(from_json).transpose()
    }

    fn app_maps(&self) -> Result<Vec<AppMap>, StoreError> {
        bodies(&self.conn(), "SELECT body FROM app_maps ORDER BY app", [])
    }

    /// The explicit record set by [`Store::set_plan_backend`] when there is
    /// one, else the `plan_backend` of the app's map, else `None`.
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
            None => Ok(self.app_map(app)?.and_then(|m| m.plan_backend)),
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
