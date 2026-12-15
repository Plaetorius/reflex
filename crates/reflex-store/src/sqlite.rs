//! The SQLite implementation of [`Store`].

use crate::schema;
use crate::yaml::{trust_map, Trust, TrustNote};
use reflex_types::{
    AppId, AppMap, Entity, PlanBackend, Promotion, Routine, RoutineId, SlotType, Source, Stats,
    Status, Store, StoreError, ValidationIssue,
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
        self.write(|c| {
            for r in routines {
                guard_app_map_id(c, r)?;
                let merged = merge_import(read_routine(c, &r.id)?, r.clone(), trust)?;
                check_routine(&merged)?;
                write_routine(c, &merged)?;
            }
            Ok(())
        })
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
        let mut map = map.clone();
        let mut notes = trust_map(&mut map, trust);
        validate_map(&map)?;
        self.write(|c| {
            if trust == Trust::External {
                restrict_external_map(c, &mut map, &mut notes)?;
            } else {
                note_shadowed_table_routines(c, &map, &mut notes)?;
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
            Ok(())
        })?;
        Ok(notes)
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
        Trust::Bundled => {
            incoming.promotion = old.promotion;
            if unchanged && incoming.status == Status::Active {
                incoming.status = old.status;
            }
        }
    }
    Ok(incoming)
}

/// The store-side limits on an external map: it may not replace a bundled
/// map or take a bundled bundle identifier, and loses names a bundled map
/// uses.
fn restrict_external_map(
    c: &Connection,
    map: &mut AppMap,
    notes: &mut Vec<TrustNote>,
) -> Result<(), StoreError> {
    let mut bundled: Vec<(String, String, String)> = Vec::new();
    {
        let mut stmt = c
            .prepare("SELECT app, bundle_id, body FROM app_maps WHERE provenance = 'bundled'")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(engine)?;
        for row in rows {
            bundled.push(row.map_err(engine)?);
        }
    }
    let mut taken: HashSet<String> = HashSet::new();
    for (app, bundle_id, body) in &bundled {
        if app == map.app.as_str() {
            return Err(StoreError::Invalid(format!(
                "app map {}: a bundled map exists for this app; an external map cannot replace                  or modify it",
                map.app
            )));
        }
        if bundle_id.eq_ignore_ascii_case(map.bundle_id.trim()) {
            return Err(StoreError::Invalid(format!(
                "app map {}: bundle id {} belongs to the bundled map of {app}",
                map.app, map.bundle_id
            )));
        }
        let other: AppMap = from_json(body)?;
        taken.insert(name_key(app));
        taken.extend(other.names.iter().map(|n| name_key(n)));
    }
    for r in &map.routines {
        guard_app_map_id(c, r)?;
    }
    let names = std::mem::take(&mut map.names);
    for name in names {
        if taken.contains(&name_key(&name)) {
            notes.push(TrustNote {
                routine: None,
                message: format!("name {name:?} dropped: a bundled map already uses it"),
            });
        } else {
            map.names.push(name);
        }
    }
    Ok(())
}

/// Every routine inside a bundled app map, by id, with the map's app. The
/// first map in app order wins a clash.
fn bundled_map_routines(
    c: &Connection,
) -> Result<BTreeMap<RoutineId, (AppId, Routine)>, StoreError> {
    let maps: Vec<AppMap> = bodies(
        c,
        "SELECT body FROM app_maps WHERE provenance = 'bundled' ORDER BY app",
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

/// Notes the stored routines of another source that a bundled map's routine
/// now hides, so a bundled import is explainable.
fn note_shadowed_table_routines(
    c: &Connection,
    map: &AppMap,
    notes: &mut Vec<TrustNote>,
) -> Result<(), StoreError> {
    for r in &map.routines {
        if let Some(old) = read_routine(c, &r.id)? {
            if old.source != Source::AppMap {
                notes.push(TrustNote {
                    routine: Some(r.id.clone()),
                    message: format!(
                        "hides the stored {} routine with the same id",
                        enum_text(&old.source)?
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Reads a stored map, applying the external trust rules again to an
/// external one (rows from before provenance was stored are external).
fn stored_map(body: &str, provenance: &str) -> Result<AppMap, StoreError> {
    let mut map: AppMap = from_json(body)?;
    if Trust::from_stored(provenance) == Trust::External {
        trust_map(&mut map, Trust::External);
    }
    Ok(map)
}

fn validate_map(map: &AppMap) -> Result<(), StoreError> {
    map.routines
        .iter()
        .try_for_each(|r| check_routine(r).map(drop))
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
    fn all_routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError> {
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
        Ok(by_id
            .into_values()
            .filter(|r| status.is_none_or(|s| r.status == s))
            .collect())
    }

    /// The routine-table entry, except that a non-app-map entry never
    /// stands in for a bundled map's routine of the same id: then the map's
    /// routine is returned. Imports and `put_routine` refuse such ids; this
    /// covers rows written before that rule, and learned routines that a
    /// later bundled map hides.
    fn routine(&self, id: &RoutineId) -> Result<Option<Routine>, StoreError> {
        let conn = self.conn();
        match read_routine(&conn, id)? {
            Some(r) if r.source != Source::AppMap => Ok(Some(
                bundled_map_routines(&conn)?
                    .remove(id)
                    .map_or(r, |(_, mapped)| mapped),
            )),
            other => Ok(other),
        }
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

    /// Stores the map as **external**: the trait cannot say where a map came
    /// from, so it gets the restrictive reading. Code that ships a trusted
    /// map uses [`SqliteStore::put_app_map_with_trust`] with
    /// [`Trust::Bundled`].
    fn put_app_map(&self, map: &AppMap) -> Result<(), StoreError> {
        self.put_app_map_with_trust(map, Trust::External).map(drop)
    }

    /// An external map comes back with the external limits applied, whatever
    /// its stored body holds.
    fn app_map(&self, app: &AppId) -> Result<Option<AppMap>, StoreError> {
        let row: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT body, provenance FROM app_maps WHERE app = ?1",
                [app.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(engine)?;
        row.map(|(body, prov)| stored_map(&body, &prov)).transpose()
    }

    fn app_maps(&self) -> Result<Vec<AppMap>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT body, provenance FROM app_maps ORDER BY app")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(engine)?;
        rows.map(|row| {
            let (body, prov) = row.map_err(engine)?;
            stored_map(&body, &prov)
        })
        .collect()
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
                        "SELECT body FROM app_maps WHERE app = ?1 AND provenance = 'bundled'",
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
