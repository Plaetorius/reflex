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
pub use reflex_types::SlotFingerprint;
use reflex_types::{
    Entity, Promotion, RoutineId, SlotKey, SlotValue, SlotValues, Status, Store, StoreError,
};
use std::collections::BTreeMap;

fn fnv(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.bytes().chain([0xff]) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn entity_key(e: &Entity) -> SlotKey {
    if e.ids.is_empty() || e.ids.values().any(|v| v.trim().is_empty()) {
        return SlotKey::Unknown;
    }
    let mut parts: Vec<&str> = vec!["entity", e.app.as_str()];
    for (k, v) in &e.ids {
        parts.push(k);
        parts.push(v);
    }
    SlotKey::Entity(fnv(&parts))
}

fn words_key(text: &str) -> SlotKey {
    let n = normalize(text);
    if n.is_empty() {
        SlotKey::Unknown
    } else {
        SlotKey::Words(fnv(&["words", &n]))
    }
}

/// Builds a [`SlotFingerprint`] (the type lives in `reflex-types`, so a
/// routine's promotion can store it): a one-way fingerprint of a request's
/// slot values, per slot: an entity by its app and identifiers, literal
/// text by its normalized words (64-bit FNV-1a). It lets the promotion rule
/// tell "a different slot value" without keeping the values. Both sides
/// use the same canonical form, and any comparison that is not certain
/// counts as the same value ([`SlotFingerprint::differs_from`]).
pub trait FingerprintOf: Sized {
    /// The fingerprint of the values a lifted routine was learned with:
    /// each binding is an entity when it names exactly the entities of
    /// one key among those the run resolved, literal words when it names
    /// none, and unknown when it names entities with different keys.
    fn of_bindings(bindings: &BTreeMap<String, String>, entities: &[Entity]) -> Self;

    /// The fingerprint of resolved slot values, as a run of the routine
    /// has them.
    fn of_values(values: &SlotValues) -> Self;
}

impl FingerprintOf for SlotFingerprint {
    fn of_bindings(bindings: &BTreeMap<String, String>, entities: &[Entity]) -> Self {
        let slots = bindings
            .iter()
            .map(|(name, value)| {
                let n = normalize(value);
                let keys: Vec<SlotKey> = entities
                    .iter()
                    .filter(|e| normalize(&e.name) == n)
                    .map(entity_key)
                    .collect();
                let key = match keys.first() {
                    None => words_key(value),
                    Some(first) if keys.iter().all(|k| k == first) => *first,
                    Some(_) => SlotKey::Unknown,
                };
                (name.clone(), key)
            })
            .collect();
        SlotFingerprint { slots }
    }

    fn of_values(values: &SlotValues) -> Self {
        let slots = values
            .iter()
            .map(|(name, v)| {
                let key = match v {
                    SlotValue::Entity(e) => entity_key(e),
                    SlotValue::Text(t) => words_key(t),
                };
                (name.clone(), key)
            })
            .collect();
        SlotFingerprint { slots }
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// A clean run before the replay whose slot values are not certainly
    /// different from the trace's: does not count.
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
/// `promotion`, learned from a trace whose slot values had the fingerprint
/// `promotion.learned_from` (none: a replay earns no credit). Demotion
/// clears the progress but keeps that fingerprint. Pure and deterministic.
pub fn next_state(status: Status, promotion: &Promotion, run: &Run) -> Transition {
    let unknown = SlotFingerprint::default();
    let learned_from = promotion.learned_from.as_ref().unwrap_or(&unknown);
    let keep = |reason| Transition {
        status,
        promotion: promotion.clone(),
        reason,
    };
    match run.result {
        RunResult::NotRun => keep(Reason::NotRun),
        RunResult::CheckFailed => Transition {
            status: Status::Demoted,
            promotion: Promotion {
                learned_from: promotion.learned_from.clone(),
                ..Promotion::default()
            },
            reason: Reason::Demoted,
        },
        RunResult::Clean if status == Status::Active => keep(Reason::StillActive),
        RunResult::Clean => {
            let mut p = promotion.clone();
            let reason = if !p.replay_ok {
                if !run.slots.differs_from(learned_from) {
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
/// with [`next_state`] (the fingerprint it was learned with is in its
/// stored promotion), and writes status and progress back when they
/// changed. `NotFound` when the store has no such routine.
pub fn record_run(store: &dyn Store, id: &RoutineId, run: &Run) -> Result<Transition, StoreError> {
    let routine = store
        .routine(id)?
        .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
    let t = next_state(routine.status, &routine.promotion, run);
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
    use reflex_types::{AppId, ResolvedBy, SlotType};

    fn words(v: &str) -> SlotFingerprint {
        SlotFingerprint::of_values(&SlotValues::from([(
            "person".to_owned(),
            SlotValue::Text(v.into()),
        )]))
    }

    fn original() -> SlotFingerprint {
        words("maria")
    }

    fn other() -> SlotFingerprint {
        words("wei")
    }

    fn run(result: RunResult, slots: SlotFingerprint) -> Run {
        Run { result, slots }
    }

    fn learned() -> Promotion {
        Promotion {
            learned_from: Some(original()),
            ..Promotion::default()
        }
    }

    fn drive(runs: &[Run]) -> (Status, Promotion) {
        let (mut s, mut p) = (Status::Shadow, learned());
        for r in runs {
            let t = next_state(s, &p, r);
            s = t.status;
            p = t.promotion;
        }
        (s, p)
    }

    fn entity(name: &str, id: &str) -> Entity {
        Entity {
            name: name.into(),
            app: AppId::from("fixture"),
            kind: SlotType::Contact,
            ids: BTreeMap::from([("user_id".to_owned(), id.to_owned())]),
            resolved_by: ResolvedBy::Tier1,
            last_used: None,
        }
    }

    #[test]
    fn promotion_needs_a_replay_with_other_slots_then_two_clean_runs() {
        use RunResult::*;
        // Clean runs with the trace's own values do not count.
        let same = [
            run(Clean, original()),
            run(Clean, original()),
            run(Clean, original()),
        ];
        assert_eq!(drive(&same).0, Status::Shadow);
        // Replay, then one clean run: not yet.
        assert_eq!(
            drive(&[run(Clean, other()), run(Clean, original())]).0,
            Status::Shadow
        );
        // Replay, then two clean runs (any values): active.
        let (s, p) = drive(&[
            run(Clean, other()),
            run(Clean, original()),
            run(Clean, other()),
        ]);
        assert_eq!(s, Status::Active);
        assert!(p.earned());
    }

    #[test]
    fn runs_that_prove_nothing_change_nothing() {
        use RunResult::*;
        let (s, p) = drive(&[
            run(Clean, other()),
            run(NotRun, other()),
            run(NotRun, other()),
        ]);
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
                learned_from: Some(original()),
            };
            let t = next_state(start, &p, &run(CheckFailed, other()));
            assert_eq!(t.status, Status::Demoted);
            // Progress cleared; what it was learned from kept.
            assert_eq!(t.promotion, learned());
            assert_eq!(t.reason, Reason::Demoted);
        }
        let promoted_then_failed = [
            run(Clean, other()),
            run(Clean, other()),
            run(Clean, other()),
            run(CheckFailed, other()),
        ];
        assert_eq!(drive(&promoted_then_failed).0, Status::Demoted);
        let failed_then_earned = [
            run(CheckFailed, other()),
            run(Clean, other()),
            run(Clean, other()),
            run(Clean, other()),
        ];
        assert_eq!(drive(&failed_then_earned).0, Status::Active);
    }

    #[test]
    fn decisions_are_deterministic() {
        let p = Promotion {
            replay_ok: true,
            clean_runs: 1,
            learned_from: Some(original()),
        };
        let r = run(RunResult::Clean, other());
        let a = next_state(Status::Shadow, &p, &r);
        let b = next_state(Status::Shadow, &p, &r);
        assert_eq!(a, b);
        assert_eq!(a.reason, Reason::Promoted);
    }

    #[test]
    fn the_same_value_in_another_form_is_never_a_different_value() {
        let maria = entity("Maria Garcia", "U3");
        let learned = SlotFingerprint::of_bindings(
            &BTreeMap::from([("person".to_owned(), "maria garcia".to_owned())]),
            std::slice::from_ref(&maria),
        );
        let as_entity = |e: Entity| {
            SlotFingerprint::of_values(&SlotValues::from([(
                "person".to_owned(),
                SlotValue::Entity(e),
            )]))
        };
        // Same entity under another display name: same ids, same value.
        assert!(!as_entity(entity("Maria Garcia (work)", "U3")).differs_from(&learned));
        // The same person as literal text: entity against words, unknown.
        assert!(!words("Maria Garcia").differs_from(&learned));
        assert!(!words("someone else").differs_from(&learned));
        // An entity with no identifiers proves nothing.
        let mut bare = entity("Wei Chen", "x");
        bare.ids.clear();
        assert!(!as_entity(bare).differs_from(&learned));
        // A binding naming two entities with different ids is unknown.
        let twins = SlotFingerprint::of_bindings(
            &BTreeMap::from([("person".to_owned(), "maria garcia".to_owned())]),
            &[maria.clone(), entity("Maria Garcia", "U9")],
        );
        assert!(!as_entity(entity("Wei Chen", "U4")).differs_from(&twins));
        // Another entity, certainly: credit.
        assert!(as_entity(entity("Wei Chen", "U4")).differs_from(&learned));
        // A replay in the ambiguous form earns nothing.
        let t = next_state(
            Status::Shadow,
            &Promotion {
                learned_from: Some(learned),
                ..Promotion::default()
            },
            &run(RunResult::Clean, words("someone else")),
        );
        assert_eq!(t.reason, Reason::SameSlotsBeforeReplay);
    }

    #[test]
    fn a_routine_with_no_stored_fingerprint_earns_no_replay() {
        let t = next_state(
            Status::Shadow,
            &Promotion::default(),
            &run(RunResult::Clean, other()),
        );
        assert_eq!(t.reason, Reason::SameSlotsBeforeReplay);
    }
}
