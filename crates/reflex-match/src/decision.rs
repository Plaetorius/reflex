//! What the matcher returns: routing decisions. The matcher never executes
//! anything: the caller hands [`Action::Prepare`] to the executor's
//! invisible prepare call and [`Action::Fire`] to the executor.

use crate::escalate::Escalation;
use crate::vocab::{ControlRequest, Corrected};
use reflex_types::{AppId, Entity, RoutineId, SlotValues, Tier};
use serde::Serialize;

/// Which signal a decision was made on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// A partial transcript. Only prepare and intended-outcome decisions
    /// are made here.
    Partial,
    /// The end-of-utterance signal: the `EndOfUtterance` event or the key
    /// release, whichever came first. Reversible requests commit here.
    EndOfUtterance,
    /// The final transcript.
    Final,
    /// A typed request.
    Typed,
}

impl Stage {
    /// True for the stages that come before the final transcript.
    pub fn is_early(self) -> bool {
        matches!(self, Stage::Partial | Stage::EndOfUtterance)
    }
}

/// Invisible work that may start on a partial transcript. None of it
/// brings a window forward, moves focus, posts input or sends anything to
/// an external service, except opening the tier 3 connection (which carries
/// no request content).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prepare {
    /// The routines still in the running, best first.
    Candidates {
        /// The routines.
        routines: Vec<RoutineId>,
    },
    /// A slot resolved to an entity with its app identifiers.
    Entity {
        /// The routine.
        routine: RoutineId,
        /// The slot.
        slot: String,
        /// The entity.
        entity: Entity,
    },
    /// A deep link built from the routine's link route.
    DeepLink {
        /// The routine.
        routine: RoutineId,
        /// The rendered URL.
        url: String,
    },
    /// Open the warm tier 3 connection. No request content goes with it.
    ConnectTier3,
    /// Launch the app hidden in the background, by bundle identifier. Never
    /// prepared for an irreversible frame or routine.
    LaunchHidden {
        /// The app.
        app: AppId,
        /// Its bundle identifier.
        bundle_id: String,
    },
}

/// The routine that undoes a routine committed too early.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Undo {
    /// The opposite routine.
    pub routine: RoutineId,
    /// Its slot values.
    pub slots: SlotValues,
    /// The opposite phrase of the committed routine that matched it.
    pub via: String,
}

/// What the caller should do.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Invisible preparation (partials only).
    Prepare(Prepare),
    /// Show the intended outcome on the overlay, before and independent of
    /// any action. Holds no slot text destined for a typed or set field.
    Intended {
        /// A short sentence, for example `Message Jack Smith on Slack`.
        sentence: String,
    },
    /// Run the routine with the slot values, on [`Decision::route`].
    Fire,
    /// A step of the resolved request that a later step's route makes
    /// redundant. Not run.
    Skip {
        /// Why it is not needed.
        reason: String,
    },
    /// The routine is known but a slot needs the user: it is missing, the
    /// routine always asks for it, it names several cached entities, or no
    /// cached entity; or the request is a bare verb. Only that slot is
    /// asked for.
    Ask {
        /// The slot.
        slot: String,
        /// The words heard for it, if any.
        heard: Option<String>,
        /// Cached entities it could be, best first.
        candidates: Vec<Entity>,
    },
    /// The final transcript agrees with what was committed at the end of
    /// the utterance. Nothing to run: it already ran.
    Confirmed,
    /// The final transcript contradicts what was committed at the end of
    /// the utterance. `undo` names the opposite routine to run, when one is
    /// known. When it is `None`, nothing can undo the routine automatically
    /// and the caller must say so to the user.
    Correct {
        /// The routine that was committed.
        fired: RoutineId,
        /// The routine that undoes it, if any.
        undo: Option<Undo>,
    },
    /// Apps launched hidden during this utterance that the request did not
    /// use. The executor may quit them, and only if it launched them itself.
    Release {
        /// Their bundle identifiers.
        bundle_ids: Vec<String>,
    },
    /// Tier 3 is needed and no escalator is configured: the caller starts it.
    Escalate,
    /// Tier 3 took the request, through the configured escalator.
    Planned(Escalation),
    /// A request about Reflex itself ("undo that"), for the app to handle.
    /// Never a routine, never executed by the matcher.
    Control(ControlRequest),
    /// Nothing to do: no routine matched, the request was negated, or only
    /// a shadow routine matched.
    Nothing,
}

/// A routine that is not active (shadow or demoted) and would have fired.
/// Logged for the learner, never acted on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShadowHit {
    /// The routine.
    pub routine: RoutineId,
    /// Its slot values.
    pub slots: SlotValues,
    /// Match confidence.
    pub confidence: f32,
    /// The trigger that matched.
    pub trigger: String,
}

/// How a shaky tier 2 match raced tier 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RaceReport {
    /// The tier whose answer was taken, or `None` when neither was
    /// confident.
    pub winner: Option<Tier>,
    /// True when tier 2's extra question was cancelled.
    pub tier2_cancelled: bool,
    /// True when tier 3 was cancelled.
    pub tier3_cancelled: bool,
}

/// One routing decision.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Decision {
    /// The tier that decided.
    pub tier: Tier,
    /// What to do.
    pub action: Action,
    /// The routine, when there is one.
    pub routine: Option<RoutineId>,
    /// Slot values resolved so far.
    pub slots: SlotValues,
    /// The route to commit on, as [`reflex_types::Routine::route_key`] names
    /// it: the first of [`reflex_types::Routine::routes_by_time_to_done`].
    pub route: Option<String>,
    /// Position of this step in the resolved request, from zero.
    pub clause: usize,
    /// Number of steps in the resolved request, dropped ones included.
    pub clauses: usize,
    /// Confidence of the decision, in `[0, 1]`: the tier 1 match score or
    /// the tier 2 probability.
    pub confidence: f32,
    /// The signal the decision was made on.
    pub stage: Stage,
    /// Time of the first event of the utterance, in Unix milliseconds.
    pub utterance_start_unix_ms: u64,
    /// End of the request, in Unix milliseconds: the end-of-utterance
    /// signal, the final transcript when no such signal came, or the typed
    /// request. `None` on partials. Feeds
    /// `RequestRecord::request_end_unix_ms`.
    pub request_end_unix_ms: Option<u64>,
    /// Time of the decision, in Unix milliseconds: the event's time for
    /// tier 1, the injected clock after a tier 2 or tier 3 call.
    pub decided_at_unix_ms: u64,
    /// Why, in a sentence: which trigger matched, which rule vetoed.
    pub explanation: String,
    /// Shadow and demoted routines that would have fired.
    pub would_have_fired: Vec<ShadowHit>,
    /// The race, when a shaky tier 2 match started tier 3 in parallel.
    pub race: Option<RaceReport>,
    /// The vocabulary correction of the final transcript this decision was
    /// made on, when a correction happened. The decision was made on
    /// `correction.text`, not on the raw transcript.
    pub correction: Option<Corrected>,
    /// True when a corrected span is the object of an irreversible verb, or
    /// the routine is irreversible and anything was corrected: the app shows
    /// the corrected text in the confirmation prompt.
    pub confirm_correction: bool,
}

impl Decision {
    /// True when the caller should run the routine.
    pub fn fires(&self) -> bool {
        self.action == Action::Fire
    }

    /// True for a decision about what to do with the request (fire, skip,
    /// ask, confirm, correct, escalate, nothing), as opposed to preparation,
    /// feedback and release.
    pub fn is_primary(&self) -> bool {
        !matches!(
            self.action,
            Action::Prepare(_) | Action::Intended { .. } | Action::Release { .. }
        )
    }
}
