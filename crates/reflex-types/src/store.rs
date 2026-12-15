use crate::{AppId, AppMap, Entity, PlanBackend, Promotion, Routine, RoutineId, SlotType, Status};
use thiserror::Error;

/// The local store failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    /// The routine failed validation and was not stored.
    #[error("invalid routine: {0}")]
    Invalid(String),
    /// No such record.
    #[error("not found: {0}")]
    NotFound(String),
    /// The storage engine failed.
    #[error("store error: {0}")]
    Engine(String),
}

/// The local store: routines, the entity cache and app maps.
///
/// Everything stays on the machine. Entity lookup is a plain string lookup,
/// with no model behind it.
pub trait Store: Send + Sync {
    /// Inserts or replaces a routine. Rejects one with a fatal validation
    /// issue.
    fn put_routine(&self, routine: &Routine) -> Result<(), StoreError>;

    /// The routine with this identifier.
    fn routine(&self, id: &RoutineId) -> Result<Option<Routine>, StoreError>;

    /// Every routine, or only those with the given status, ordered by id.
    fn routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError>;

    /// Removes a routine. True when it existed.
    fn delete_routine(&self, id: &RoutineId) -> Result<bool, StoreError>;

    /// Every routine in the routine table plus the routines inside every app
    /// map, or only those with the given status, ordered by id. On an id
    /// clash the routine table wins. This is the matcher's view.
    fn all_routines(&self, status: Option<Status>) -> Result<Vec<Routine>, StoreError>;

    /// Sets a routine's status.
    fn set_status(&self, id: &RoutineId, status: Status) -> Result<(), StoreError>;

    /// Sets a routine's progress towards `active`.
    fn set_promotion(&self, id: &RoutineId, promotion: Promotion) -> Result<(), StoreError>;

    /// Records one run: bumps `runs`, bumps `ok` when it passed, and updates
    /// the measured median with `elapsed_ms`.
    fn record_run(&self, id: &RoutineId, ok: bool, elapsed_ms: u64) -> Result<(), StoreError>;

    /// Inserts an entity, or replaces the one with the same name, app, kind
    /// and identifiers. Entities that share a name but differ in identifiers
    /// are kept side by side.
    fn put_entity(&self, entity: &Entity) -> Result<(), StoreError>;

    /// Entities whose name equals `name`, ignoring case, most recently used
    /// first. `app` and `kind` narrow the search when given.
    fn find_entities(
        &self,
        name: &str,
        app: Option<&AppId>,
        kind: Option<SlotType>,
    ) -> Result<Vec<Entity>, StoreError>;

    /// Every entity, ordered by app then name.
    fn entities(&self) -> Result<Vec<Entity>, StoreError>;

    /// Sets the entity's `last_used` to `when`, an ISO 8601 UTC timestamp.
    fn touch_entity(&self, entity: &Entity, when: &str) -> Result<(), StoreError>;

    /// Inserts or replaces an app map. Its routines are stored with it and
    /// are not copied into the routine table.
    fn put_app_map(&self, map: &AppMap) -> Result<(), StoreError>;

    /// The map for this app.
    fn app_map(&self, app: &AppId) -> Result<Option<AppMap>, StoreError>;

    /// Every app map, ordered by app.
    fn app_maps(&self) -> Result<Vec<AppMap>, StoreError>;

    /// The tier 3 backend recorded for this app.
    fn plan_backend(&self, app: &AppId) -> Result<Option<PlanBackend>, StoreError>;

    /// Records the tier 3 backend for this app.
    fn set_plan_backend(&self, app: &AppId, backend: PlanBackend) -> Result<(), StoreError>;

    /// Records the URL schemes an installed app registers, by bundle
    /// identifier, replacing what was there.
    fn put_url_schemes(&self, bundle_id: &str, schemes: &[String]) -> Result<(), StoreError>;

    /// The bundle identifiers that register this URL scheme.
    fn apps_for_scheme(&self, scheme: &str) -> Result<Vec<String>, StoreError>;
}
