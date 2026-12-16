//! The learner: from a finished tier 3 trace to a stored shadow routine.

use crate::lift::{LiftError, Lifter};
use crate::promote::SlotFingerprint;
use crate::recorder::TraceSecrets;
use reflex_plan::REDACTED;
use reflex_types::{
    CancelToken, Entity, LlmUsage, Routine, RoutineId, Status, Store, StoreError, Trace,
};
use std::sync::Arc;
use thiserror::Error;

/// Learning from a trace failed.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum LearnError {
    /// Lifting failed or was rejected. Nothing was stored but the entities.
    #[error(transparent)]
    Lift(#[from] LiftError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What learning from one trace did.
#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    /// The stored routine's id. Its status is `shadow`.
    pub routine: RoutineId,
    /// Fingerprint of the trace's slot values, also stored in the
    /// routine's [`reflex_types::Promotion::learned_from`], where
    /// [`crate::record_run`] reads it. The values are not kept.
    pub learned_from: SlotFingerprint,
    /// Entities written to the entity cache.
    pub entities_written: usize,
    /// What the lifting call cost.
    pub usage: LlmUsage,
    /// Non-fatal validation issues of the routine.
    pub warnings: Vec<String>,
}

/// Most numbered variants tried to make a routine id unique.
const MAX_ID_SUFFIX: u32 = 99;

/// Writes the entities a verified trace resolved to the entity cache.
/// Entities without identifiers, without a name or holding redacted text
/// are skipped. Returns how many were written. Writes nothing for a trace
/// that is not verified.
pub fn write_entities(store: &dyn Store, trace: &Trace) -> Result<usize, StoreError> {
    if !trace.verified() {
        return Ok(0);
    }
    let mut written: Vec<&Entity> = Vec::new();
    for e in &trace.entities {
        let usable = !e.name.trim().is_empty()
            && !e.ids.is_empty()
            && !e.name.contains(REDACTED)
            && !e
                .ids
                .values()
                .any(|v| v.contains(REDACTED) || v.trim().is_empty());
        if usable && !written.contains(&e) {
            store.put_entity(e)?;
            written.push(e);
        }
    }
    Ok(written.len())
}

/// Ties the lifter to the store.
pub struct Learner {
    lifter: Lifter,
    store: Arc<dyn Store>,
}

impl std::fmt::Debug for Learner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Learner")
            .field("lifter", &self.lifter)
            .finish_non_exhaustive()
    }
}

impl Learner {
    /// A learner storing into `store`.
    pub fn new(lifter: Lifter, store: Arc<dyn Store>) -> Self {
        Learner { lifter, store }
    }

    /// Learns from one finished trace: writes its entities to the cache,
    /// lifts it with one model call, and stores the checked routine in
    /// shadow under a fresh id. A trace that is not verified is refused
    /// before anything is written or sent.
    pub fn learn(
        &self,
        trace: &Trace,
        secrets: &TraceSecrets,
        cancel: &CancelToken,
    ) -> Result<Learned, LearnError> {
        if !trace.verified() {
            return Err(LiftError::NotVerified.into());
        }
        let entities_written = write_entities(self.store.as_ref(), trace)?;
        let lifted = self.lifter.lift(trace, secrets, cancel)?;
        let mut routine = lifted.checked.routine;
        routine.id = self.free_id(&routine.id)?;
        debug_assert_eq!(routine.status, Status::Shadow);
        routine.promotion.learned_from = Some(lifted.checked.fingerprint.clone());
        self.store.put_routine(&routine)?;
        Ok(Learned {
            routine: routine.id,
            learned_from: lifted.checked.fingerprint,
            entities_written,
            usage: lifted.usage,
            warnings: lifted.checked.warnings,
        })
    }

    /// `base`, or `base-2`, `base-3` ... the first id no routine has.
    fn free_id(&self, base: &RoutineId) -> Result<RoutineId, StoreError> {
        let taken = |id: &RoutineId| -> Result<bool, StoreError> {
            Ok(self.store.routine(id)?.is_some()
                || self
                    .store
                    .all_routines(None)?
                    .iter()
                    .any(|r: &Routine| &r.id == id))
        };
        if !taken(base)? {
            return Ok(base.clone());
        }
        for n in 2..=MAX_ID_SUFFIX {
            let id = RoutineId(format!("{base}-{n}"));
            if !taken(&id)? {
                return Ok(id);
            }
        }
        Err(StoreError::Invalid(format!(
            "no free id after {MAX_ID_SUFFIX} tries"
        )))
    }
}
