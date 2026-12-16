//! Tier 1 and tier 2 of Reflex: from a live transcript to a routing
//! decision.
//!
//! [`Matcher`] consumes [`reflex_types::TranscriptEvent`]s (partials, the
//! end-of-utterance event and the final transcript) and typed requests, and
//! returns [`Decision`]s. It never executes anything: the caller hands a
//! decision whose action is [`Action::Fire`] to the executor.
//!
//! - **Tier 1** ([`Tier1`]) matches the normalized words against routine
//!   triggers, with slots, and resolves entity slots through the entity
//!   cache. No model, no network. Fuzzy and phonetic matching applies to app
//!   and entity names only, never to verbs, so `slag` finds Slack and `jon`
//!   finds John while `unmute` can never be taken for `mute`. Negation words,
//!   negative examples and opposites veto a match.
//! - **Prepare early, commit late.** On a partial the matcher emits only
//!   [`Action::Prepare`] decisions (narrowed candidates, entities resolved to
//!   ids, deep links, opening the tier 3 connection, launching an app hidden)
//!   and an [`Action::Intended`] sentence. It commits ([`Action::Fire`]) once,
//!   at the first of the end-of-utterance event or the key release, on the
//!   route [`reflex_types::Routine::routes_by_time_to_done`] puts first. An
//!   irreversible frame or routine gets no externally effective prepare and
//!   commits only after the final transcript. When the final contradicts a
//!   commit, [`Action::Correct`] names the opposite routine to undo it, and
//!   [`Action::Release`] lets go of hidden launches nothing used.
//! - **Whole request first.** A compound request is split into clauses, and
//!   a clause whose effect a later clause's route already produces (an
//!   `open X` before a deep link into X) is dropped with a reason.
//! - **Verb frames** ([`Frames`]): the leading verb selects a frame, which
//!   restricts fuzzy matching and the tier 2 shortlist to its object types,
//!   asks for a missing required slot only, and never lowers risk.
//! - **Tier 2** runs on the final transcript when tier 1 is not confident:
//!   the [`reflex_decide::Shortlist`] ranks routines, the decision model
//!   answers the intent question built by [`reflex_decide::intent_question`],
//!   and the routine's [`reflex_types::Thresholds`] decide: fire at or above
//!   `accept`, tier 3 below `escalate`, and in between tier 3 starts in
//!   parallel with a confirmation question; the first confident answer wins
//!   and the other is cancelled through a [`reflex_types::CancelToken`].
//!   A deterministic guard vetoes tier 2 on negations, opposites, negative
//!   examples and requests naming another app, whatever the model says.
//! - **Tier 3** is behind [`Escalator`]. This crate makes no network call.
//! - Only `active` routines act. `shadow` and `demoted` routines that would
//!   have fired are listed in [`Decision::would_have_fired`] for the learner.
//!
//! Every decision carries the end-of-utterance timestamp of its request.
//! Time comes from the events for tier 1 and from an injected [`Clock`]
//! after a model call, so tests are deterministic.
#![forbid(unsafe_code)]

pub mod bench;
mod candidates;
mod decision;
mod entities;
mod escalate;
pub mod frames;
pub mod h13;
mod matcher;
pub mod normalize;
pub mod phonetic;
pub mod plan;
mod template;
mod tier1;
pub mod vocab;

pub use candidates::{CandidateItem, CandidateSource, StaticCandidates};
pub use decision::{Action, Decision, Prepare, RaceReport, ShadowHit, Stage, Undo};
pub use entities::{EntityLookup, EntityResolver, NameSpan, FIRST_NAME_FACTOR};
pub use escalate::{
    Clock, EscalateError, Escalation, EscalationRequest, Escalator, FixedClock, SystemClock,
};
pub use frames::{default_frames, FrameHit, Frames};
pub use matcher::{words, Intent, MatchConfig, MatchError, Matcher, SharedEmbedder};
pub use template::FuzzyHit;
pub use tier1::{Hearing, PendingSlot, Tier1, Tier1Match, Tier1Outcome, Tier1Result};
