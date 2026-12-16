//! Promotion and demotion of a routine: a pure state machine.
//!
//! The rule (plan, WP10; [`Promotion`] in `reflex-types`): a learned
//! routine starts in `shadow`. It becomes `active` after one passing replay
//! with a slot value different from the one in the trace it was learned
//! from, then [`Promotion::CLEAN_RUNS_NEEDED`] more clean runs. A failed
//! check demotes it at once, from any status, and clears its progress; a
//! demoted routine earns `active` again the same way.
//!
//! No model is involved: the decision depends only on the run's result,
//! the fingerprints of its slot values and the current state. Promotion
//! never touches a routine's steps: an irreversible step keeps its risk
//! label, so an active routine with one still asks for confirmation on
//! every run.

use crate::check::normalize;
use reflex_types::{Promotion, RoutineId, SlotValues, Status, Store, StoreError};
use std::collections::BTreeMap;

/// A one-way fingerprint of a request's slot values (64-bit FNV-1a of the
/// normalized names and values, sorted by name). Two runs with the same
/// values have the same fingerprint. It lets the promotion rule tell "a
/// different slot value" without keeping the values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotFingerprint(pub u64);

impl SlotFingerprint {
    fn of_pairs<'a>(pairs: impl Iterator<Item = (&'a str, String)>) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for b in bytes {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for (name, value) in pairs {
            eat(name.as_bytes());
            eat(&[0]);
            eat(value.as_bytes());
            eat(&[0xff]);
        }
        SlotFingerprint(h)
    }

    /// The fingerprint of text values by slot name.
    pub fn of_texts(values: &BTreeMap<String, String>) -> Self {
        Self::of_pairs(values.iter().map(|(k, v)| (k.as_str(), normalize(v))))
    }

    /// The fingerprint of resolved slot values, as a run of the routine
    /// has them. An entity counts by its name, so it matches the words of
    /// the request it was learned from.
    pub fn of_values(values: &SlotValues) -> Self {
        Self::of_pairs(
            values
                .iter()
                .map(|(k, v)| (k.as_str(), normalize(v.display()))),
        )
    }
}

/// How one run of a routine ended, as far as promotion cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunResult {
    /// Every step's check and the goal passed.
    Clean,
    /// A step's check or the goal failed, after recovery.
    CheckFailed,
    /// Nothing was proven either way: dry run, declined confirmation,
    /// stop, unreachable app. Changes nothing.
    NotRun,
}

/// One run of a routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// How it ended.
    pub result: RunResult,
    /// Fingerprint of the run's slot values.
    pub slots: SlotFingerprint,
}

/// Why the state changed or did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The run proved nothing.
    NotRun,
    /// A check failed: demoted, progress cleared.
    Demoted,
    /// A clean run with the trace's own slot values before the replay:
    /// does not count.
    SameSlotsBeforeReplay,
    /// The replay with a different slot value passed.
    ReplayPassed,
    /// A clean run after the replay was counted.
    CleanRunCounted,
    /// Promotion earned: now active.
    Promoted,
    /// Already active and still clean.
    StillActive,
}

/// The state after one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    /// The new status.
    pub status: Status,
    /// The new progress.
    pub promotion: Promotion,
    /// Why.
    pub reason: Reason,
}

impl Transition {
    /// True when status or progress changed.
    pub fn changed(&self, status: Status, promotion: &Promotion) -> bool {
        self.status != status || &self.promotion != promotion
    }
}

/// Decides the state after `run`, for a routine in `status` with progress
/// `promotion`, learned from a trace whose slot values had fingerprint
/// `learned_from`. Pure and deterministic.
pub fn next_state(
    status: Status,
    promotion: &Promotion,
    learned_from: SlotFingerprint,
    run: Run,
) -> Transition {
    let keep = |reason| Transition {
        status,
        promotion: promotion.clone(),
        reason,
    };
    match run.result {
        RunResult::NotRun => keep(Reason::NotRun),
        RunResult::CheckFailed => Transition {
            status: Status::Demoted,
            promotion: Promotion::default(),
            reason: Reason::Demoted,
        },
        RunResult::Clean if status == Status::Active => keep(Reason::StillActive),
        RunResult::Clean => {
            let mut p = promotion.clone();
            let reason = if !p.replay_ok {
                if run.slots == learned_from {
                    return keep(Reason::SameSlotsBeforeReplay);
                }
                p.replay_ok = true;
                p.clean_runs = 0;
                Reason::ReplayPassed
            } else {
                p.clean_runs = p.clean_runs.saturating_add(1);
                Reason::CleanRunCounted
            };
            if p.earned() {
                Transition {
                    status: Status::Active,
                    promotion: p,
                    reason: Reason::Promoted,
                }
            } else {
                Transition {
                    status,
                    promotion: p,
                    reason,
                }
            }
        }
    }
}

/// Applies one run to the routine stored under `id`: reads it, decides
/// with [`next_state`], and writes status and progress back when they
/// changed. `NotFound` when the store has no such routine.
pub fn record_run(
    store: &dyn Store,
    id: &RoutineId,
    learned_from: SlotFingerprint,
    run: Run,
) -> Result<Transition, StoreError> {
    let routine = store
        .routine(id)?
        .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
    let t = next_state(routine.status, &routine.promotion, learned_from, run);
    if t.promotion != routine.promotion {
        store.set_promotion(id, t.promotion.clone())?;
    }
    if t.status != routine.status {
        store.set_status(id, t.status)?;
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::SlotValue;

    const ORIGINAL: SlotFingerprint = SlotFingerprint(1);
    const OTHER: SlotFingerprint = SlotFingerprint(2);

    fn run(result: RunResult, slots: SlotFingerprint) -> Run {
        Run { result, slots }
    }

    fn drive(runs: &[Run]) -> (Status, Promotion) {
        let (mut s, mut p) = (Status::Shadow, Promotion::default());
        for r in runs {
            let t = next_state(s, &p, ORIGINAL, *r);
            s = t.status;
            p = t.promotion;
        }
        (s, p)
    }

    #[test]
    fn promotion_needs_a_replay_with_other_slots_then_two_clean_runs() {
        use RunResult::*;
        // Clean runs with the trace's own values do not count.
        assert_eq!(
            drive(&[
                run(Clean, ORIGINAL),
                run(Clean, ORIGINAL),
                run(Clean, ORIGINAL)
            ])
            .0,
            Status::Shadow
        );
        // Replay, then one clean run: not yet.
        assert_eq!(
            drive(&[run(Clean, OTHER), run(Clean, ORIGINAL)]).0,
            Status::Shadow
        );
        // Replay, then two clean runs (any values): active.
        let (s, p) = drive(&[run(Clean, OTHER), run(Clean, ORIGINAL), run(Clean, OTHER)]);
        assert_eq!(s, Status::Active);
        assert!(p.earned());
    }

    #[test]
    fn runs_that_prove_nothing_change_nothing() {
        use RunResult::*;
        let (s, p) = drive(&[run(Clean, OTHER), run(NotRun, OTHER), run(NotRun, OTHER)]);
        assert_eq!(s, Status::Shadow);
        assert_eq!(p.clean_runs, 0);
        assert!(p.replay_ok);
    }

    #[test]
    fn a_failed_check_demotes_from_any_status_and_clears_progress() {
        use RunResult::*;
        for start in [Status::Shadow, Status::Active, Status::Demoted] {
            let p = Promotion {
                replay_ok: true,
                clean_runs: 5,
            };
            let t = next_state(start, &p, ORIGINAL, run(CheckFailed, OTHER));
            assert_eq!(t.status, Status::Demoted);
            assert_eq!(t.promotion, Promotion::default());
            assert_eq!(t.reason, Reason::Demoted);
        }
        // Promoted, then a failure, then earned again from scratch.
        let (s, _) = drive(&[
            run(Clean, OTHER),
            run(Clean, OTHER),
            run(Clean, OTHER),
            run(CheckFailed, OTHER),
        ]);
        assert_eq!(s, Status::Demoted);
        let (s, _) = drive(&[
            run(CheckFailed, OTHER),
            run(Clean, OTHER),
            run(Clean, OTHER),
            run(Clean, OTHER),
        ]);
        assert_eq!(s, Status::Active);
    }

    #[test]
    fn decisions_are_deterministic() {
        let p = Promotion {
            replay_ok: true,
            clean_runs: 1,
        };
        let a = next_state(Status::Shadow, &p, ORIGINAL, run(RunResult::Clean, OTHER));
        let b = next_state(Status::Shadow, &p, ORIGINAL, run(RunResult::Clean, OTHER));
        assert_eq!(a, b);
        assert_eq!(a.reason, Reason::Promoted);
    }

    #[test]
    fn fingerprints_ignore_case_and_count_entities_by_name() {
        let texts = BTreeMap::from([("person".to_owned(), "maria garcia".to_owned())]);
        let entity = reflex_types::Entity {
            name: "Maria Garcia".into(),
            app: "fixture".into(),
            kind: reflex_types::SlotType::Contact,
            ids: Default::default(),
            resolved_by: reflex_types::ResolvedBy::Tier1,
            last_used: None,
        };
        let values = SlotValues::from([("person".to_owned(), SlotValue::Entity(entity))]);
        assert_eq!(
            SlotFingerprint::of_texts(&texts),
            SlotFingerprint::of_values(&values)
        );
        let other = BTreeMap::from([("person".to_owned(), "wei chen".to_owned())]);
        assert_ne!(
            SlotFingerprint::of_texts(&texts),
            SlotFingerprint::of_texts(&other)
        );
    }
}
