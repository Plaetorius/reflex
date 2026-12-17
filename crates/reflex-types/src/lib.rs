//! Shared types, traits and schemas for Reflex.
//!
//! This crate is the frozen interface between work packages. Workers build
//! against it and never edit it. A needed change is reported to the
//! orchestrator, who decides and updates every affected brief.
//!
//! Design rules that hold across the whole crate:
//!
//! - Every trait is synchronous. Concurrency is threads plus
//!   [`std::sync::mpsc`] channels, and long calls take a [`CancelToken`].
//! - Platform code sits behind [`AxSource`], [`InputSink`] and [`KillSwitch`],
//!   so Windows and Linux can follow macOS.
//! - Nothing here that is stored can hold a screen coordinate. Elements are
//!   addressed by [`Selector`] only. The one coordinate type,
//!   [`NodeFrame`] on [`AxNode::frame`], is transient read data: it has no
//!   serde implementation and its field is skipped by serde.
//! - Text read from the screen is untrusted. Slot values are substituted into
//!   a [`Predicate`] after it is parsed, never before.
#![forbid(unsafe_code)]

mod cancel;
mod clock;
mod decide;
mod entity;
mod exec;
mod frame;
mod ids;
mod input;
mod keys;
mod learn;
mod llm;
mod menu;
pub mod outcome;
mod pointer;
mod predicate;
mod risk;
mod routine;
mod slots;
mod store;
mod template;
mod trace;
mod tree;
mod vocab;
mod voice;

pub use cancel::CancelToken;
pub use clock::{
    ActionKind, ActionRecord, CheckRecord, Clocks, ConfirmationRecord, IntentRecord, Recorder,
    RequestRecord, RequestSource, ResolutionRecord, SlotRecord, LEGACY_PREPARE_ROUTINE,
};
pub use decide::{
    DecideAnswer, DecideContext, DecideError, DecideKind, DecideQuestion, DecisionModel, Embedder,
};
pub use entity::{AppMap, Entity, Landmark, LinkTemplate, ResolvedBy, StateDef};
pub use exec::{
    ActError, AxError, AxEvent, AxEventKind, AxSource, CheckOutcome, Checker, ExecMode, Frame,
    FrameSource, InputSink, KillSwitch, SpeedMode, WindowFlags,
};
pub use frame::{ObjectType, RiskClass, VerbFrame};
pub use ids::{now_unix_ms, AppId, RoutineId, Tier};
pub use input::{
    CandidateEvent, CandidateUpdate, InputError, IntentCandidate, IntentSource,
    ScriptedIntentSource,
};
pub use keys::{KeyChord, KeyError, Modifiers};
pub use learn::{LearnedPhrase, PhraseOrigin};
pub use llm::{
    Annotation, AnnotationKind, Capabilities, Feedback, LlmError, LlmProvider, LlmSession,
    LlmUsage, Observer, PlanBackend, PlanError, PlanEvent, PlanRequest, PlanStep, PlanTiming,
    Planner, SessionConfig, SessionInput, SessionOutput,
};
pub use menu::MenuItem;
pub use pointer::{FramePoint, MouseButton};
pub use predicate::{CmpOp, ParseError, Predicate, TextOp};
pub use risk::{ConfirmAt, Confirmer, GateContext, GateDecision, GateInput, SafetyGate, Verdict};
pub use routine::{
    CheckKind, ChooseVia, Debt, Direction, Promotion, Route, RouteStats, Routine, Rung,
    SlotFingerprint, SlotKey, Source, Stats, Status, Step, StepAction, Thresholds, ValidFor,
    ValidationIssue,
};
pub use slots::{Missing, Resolve, SlotSpec, SlotType, SlotValue, SlotValues};
pub use store::{Store, StoreError};
pub use template::{placeholders, render, render_url, tokens, TemplateError, Token};
pub use trace::{Trace, TraceStep};
pub use tree::{AxNode, AxTree, NodeFrame, Selector, BODY_ROLES, VALUE_LABEL_MAX_CHARS};
pub use vocab::{
    Alias, AliasOrigin, Correction, CorrectionRecord, CorrectionRule, Term, TermSource,
};
pub use voice::{
    AudioClip, EntitySound, FinalInfo, SoundRecord, Transcriber, TranscriptEvent, TranscriptUpdate,
    UtteranceSound, VoiceError, WordSound,
};
