//! Acting before the key is released: "Start before I finish speaking"
//! (config `act_early`, off by default).
//!
//! While the talk key is held, each partial transcript is matched by tier 1
//! alone, strictly. A request starts before the key goes up only when all
//! of this holds:
//!
//! - tier 1 matches the words heard so far with a clear lead (a match at or
//!   above the routine's threshold with no rival within the margin), on
//!   triggers as written: no fuzzy word, no name recognized by its sound;
//! - the words hold no negation, and the routine is active;
//! - the routine has no slot at all, so no slot can still be being spoken;
//! - it is reversible and not irreversible by its verb or its frame;
//! - no step declares a risk or is a built-in action the executor gives
//!   one, no step launches or quits an app, and the safety gate allows
//!   every step on what is known before it runs (an unknown secure state
//!   asks for any step that writes text, so such routines wait);
//! - it has an opposite that is safe to run on its own (the same rule the
//!   correction of a misheard request uses): when more words change the
//!   meaning, that opposite undoes it;
//! - the same match has held for [`STABLE_MS`] (config
//!   `act_early_stable_ms`), and, when presses are checked for low
//!   confidence, the key has been held at least
//!   [`crate::press::SHORT_HOLD_MS`].
//!
//! Anything else waits for the end of the utterance exactly as before.
//! Once a request started early, the first decision of the end of the
//! utterance (or of the final) settles it: the same routine is not run a
//! second time; anything else means the meaning changed, and the existing
//! correction rule undoes the early run with its opposite before the new
//! decision is handled. A final that contradicts it later is handled by the
//! matcher's own correction, as for a run committed at the end of the
//! utterance.

use reflex_match::normalize::{is_negation, normalize};
use reflex_match::{Tier1, Tier1Match, Tier1Outcome, Undo};
use reflex_types::{GateInput, Routine, SafetyGate, Status, StepAction, Verdict};

/// How long the same match must hold before it starts, in milliseconds:
/// a target value, not a measured one.
pub const STABLE_MS: u64 = 300;

/// The setting and its wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlyParts {
    /// Config `act_early`. Off by default.
    pub enabled: bool,
    /// Config `act_early_stable_ms`.
    pub stable_ms: u64,
}

impl Default for EarlyParts {
    fn default() -> Self {
        EarlyParts {
            enabled: false,
            stable_ms: STABLE_MS,
        }
    }
}

/// A routine the words heard so far may start early, with its undo.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// The match.
    pub matched: Tier1Match,
    /// The opposite that undoes it when more words change the meaning.
    pub undo: Undo,
}

/// Why words heard so far start nothing early: they wait for the end of
/// the utterance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// No match with a clear lead (none, weak, ambiguous, vetoed, or a
    /// missing object).
    NotClear,
    /// The words hold a negation.
    Negated,
    /// The routine is not active.
    Inactive,
    /// A word or a name was matched loosely.
    Loose,
    /// The routine takes a slot: its value may still be being spoken.
    Slots,
    /// Irreversible, or not reversible.
    Irreversible,
    /// A step declares a risk, or launches or quits an app.
    RiskyStep,
    /// The gate would ask about a step.
    GateAsks,
    /// No opposite safe to run on its own.
    NoSafeUndo,
}

impl Wait {
    /// One line on why, for the log.
    pub fn why(self) -> &'static str {
        match self {
            Wait::NotClear => "no clear match",
            Wait::Negated => "negated",
            Wait::Inactive => "not active",
            Wait::Loose => "matched loosely",
            Wait::Slots => "takes a slot",
            Wait::Irreversible => "irreversible",
            Wait::RiskyStep => "a risky step",
            Wait::GateAsks => "the gate would ask",
            Wait::NoSafeUndo => "no safe undo",
        }
    }
}

/// Whether an undo may run on its own: never one that launches or quits an
/// app (a launch or quit step, or the verb open or quit), and never one that
/// is irreversible or has a risky step. The correction of a misheard request
/// runs it under its own rule (which this one is at least as strict as),
/// and it still passes the gate when it runs.
fn safe_undo(routine: &Routine, irreversible: bool) -> bool {
    let app_verb = matches!(routine.verb.as_deref(), Some("open" | "quit"));
    !irreversible && !app_verb && !risky(routine)
}

/// A step declares a risk, is a built-in action the executor gives one, or
/// launches or quits an app.
fn risky(routine: &Routine) -> bool {
    routine.routes.iter().flat_map(|r| r.steps()).any(|s| {
        s.risk.is_some()
            || reflex_act::system::action_risk(&s.action).is_some()
            || matches!(s.action, StepAction::Launch(_) | StepAction::Quit(_))
    })
}

/// The gate's verdict on every step of every route, on what is known
/// before the run: no label, role or dialog read, the secure state unknown.
fn gate_allows(gate: &dyn SafetyGate, routine: &Routine) -> bool {
    routine.routes.iter().flat_map(|r| r.steps()).all(|s| {
        gate.assess(&GateInput {
            action: s.action.clone(),
            target_label: None,
            target_role: None,
            context: None,
            target_secure: None,
            declared_risk: s.risk.clone(),
            advisory_score: None,
        })
        .verdict
            == Verdict::Allow
    })
}

/// The routine `text` (a partial transcript) may start early, or why it
/// waits. See the module documentation for the rule.
pub fn candidate(tier1: &Tier1, gate: &dyn SafetyGate, text: &str) -> Result<Candidate, Wait> {
    let words = normalize(text);
    if words.iter().any(|w| is_negation(w)) {
        return Err(Wait::Negated);
    }
    let m = match tier1.match_words_strict(words) {
        Ok(r) => match r.outcome {
            Tier1Outcome::Match(m) => m,
            _ => return Err(Wait::NotClear),
        },
        Err(_) => return Err(Wait::NotClear),
    };
    let Some(routine) = tier1.routine(&m.routine) else {
        return Err(Wait::NotClear);
    };
    if m.status != Status::Active || routine.status != Status::Active {
        return Err(Wait::Inactive);
    }
    if !routine.slots.is_empty() || !m.slots.is_empty() || !m.pending.is_empty() {
        return Err(Wait::Slots);
    }
    if !m.fuzzy.is_empty() || m.sound_alike.is_some() || m.free_text {
        return Err(Wait::Loose);
    }
    if m.irreversible || tier1.irreversible(&m.routine) || !routine.reversible {
        return Err(Wait::Irreversible);
    }
    if risky(routine) || matches!(routine.verb.as_deref(), Some("open" | "quit")) {
        return Err(Wait::RiskyStep);
    }
    if !gate_allows(gate, routine) {
        return Err(Wait::GateAsks);
    }
    let undo = match tier1.opposite_of(&m.routine, &m.slots) {
        Ok(Some((u, via))) => Undo {
            routine: u.routine,
            slots: u.slots,
            via,
        },
        _ => return Err(Wait::NoSafeUndo),
    };
    let safe = tier1
        .routine(&undo.routine)
        .is_some_and(|r| safe_undo(r, tier1.irreversible(&undo.routine)) && gate_allows(gate, r));
    if !safe {
        return Err(Wait::NoSafeUndo);
    }
    Ok(Candidate { matched: m, undo })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_with_the_target_wait() {
        let p = EarlyParts::default();
        assert!(!p.enabled);
        assert_eq!(p.stable_ms, 300);
        assert!(!crate::config::Config::default().act_early);
        assert_eq!(crate::config::Config::default().act_early_stable_ms, 300);
    }

    #[test]
    fn every_wait_says_why() {
        for w in [
            Wait::NotClear,
            Wait::Negated,
            Wait::Inactive,
            Wait::Loose,
            Wait::Slots,
            Wait::Irreversible,
            Wait::RiskyStep,
            Wait::GateAsks,
            Wait::NoSafeUndo,
        ] {
            assert!(!w.why().is_empty());
        }
    }
}
