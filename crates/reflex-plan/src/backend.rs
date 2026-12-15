//! Which tier 3 backend an app uses (decision D18).

use reflex_types::PlanBackend;

/// Picks the backend for one app: the record in the store, else the app
/// map, else the realtime backend when it is configured and the user
/// enabled it, else text.
///
/// Realtime is never reached by default: it sends screen frames off the
/// machine, so without a record or a map it needs
/// `realtime_configured_and_enabled`.
pub fn choose_backend(
    store_record: Option<PlanBackend>,
    map: Option<PlanBackend>,
    realtime_configured_and_enabled: bool,
) -> PlanBackend {
    store_record
        .or(map)
        .unwrap_or(if realtime_configured_and_enabled {
            PlanBackend::Realtime
        } else {
            PlanBackend::Text
        })
}
