//! Tier 2 of Reflex: the local decision model runtime.
//!
//! The decision model answers typed questions over text state and returns a
//! probability per option, never prose. This crate holds:
//!
//! - [`Shortlist`] and [`HashEmbedder`]: embeddings that rank routine
//!   candidates for a request. They only rank. Nothing here fires a routine,
//!   because "open Slack" and "close Slack" are near neighbours.
//! - The question builders in [`question`]: the single place where prompts
//!   are assembled, with on-screen text fenced as untrusted data.
//! - [`LogitDecider`]: a [`DecisionModel`](reflex_types::DecisionModel) that
//!   reads the next-token logits of the option labels from a local model
//!   through a [`LogitBackend`].
//! - [`FakeDecider`] and [`FakeLogitBackend`]: deterministic doubles for tests
//!   of this crate and of others.
//! - [`frame`]: the verb-frame restriction of amendment 2. After the leading
//!   verb, the shortlist and slot candidates are restricted to the frame, with
//!   a measured fallback to the unrestricted question.
//! - [`bench`]: the labeled question set and the runner that measures
//!   accuracy, wrong fires and latency for any decision model.
//! - [`GuardedDecider`] and the readers [`read_intent`], [`read_slot`],
//!   [`read_confirm`]: strict validation of an answer. A decision picks one
//!   of the options offered or abstains (tier 3); it can never name a
//!   routine that was not offered, carries no risk and never skips the gate.
//! - [`screen_text`] and [`redact_sensitive`]: on-screen text with secure
//!   values dropped and secret-looking spans masked before any prompt.
//! - [`manifest`], [`verify_model`] and [`load_tier2`]: the pinned model
//!   files (repository, revision, SHA-256), the checksum check, and loading
//!   tier 2 from one setting ([`Tier2Config`]).
//! - [`decide_timed`]: the inference clock of a decision.
//! - With the `llama` feature, `LlamaCppBackend`: llama.cpp on Metal, for a
//!   GGUF model loaded from a path given by the caller.
//! - With the `candle` feature, `CandleBackend`: candle (pure Rust) on Metal,
//!   for a quantized GGUF model loaded from a path given by the caller.
//!
//! Nothing in this crate makes a network call. Model weights are never
//! downloaded by code: the caller passes a local path.

pub mod bench;
mod embed;
mod fake;
pub mod frame;
mod guard;
mod load;
mod logit;
pub mod manifest;
pub mod question;
pub mod screen;
pub mod sha256;
mod shortlist;

#[cfg(feature = "candle")]
mod candle_backend;
#[cfg(feature = "llama")]
mod llama_backend;

#[cfg(feature = "candle")]
pub use candle_backend::{CandleBackend, CandleDevice, CandleOptions};
pub use embed::{cosine, HashEmbedder};
pub use fake::FakeDecider;
pub use frame::{
    decide_intent, decide_slot, intent_question_in, restrict_candidates, restrict_routines,
    routine_in_frame, slot_question_in, Fallback, FramedAnswer, FramedIntent, FramedSlot,
    TypedCandidate,
};
pub use guard::{
    decide_timed, read_confirm, read_intent, read_slot, validate_answer, Abstain, ConfirmChoice,
    GuardedDecider, IntentChoice, SlotChoice, Timed, DEFAULT_MIN_CONFIDENCE,
};
#[cfg(feature = "llama")]
pub use llama_backend::{LlamaCppBackend, LlamaOptions};
pub use load::{
    load_tier2, resolve_model_dir, stamp_path, verify_model, verify_model_stamped, ModelError,
    Tier2, Tier2Config, Verified,
};
pub use logit::{
    softmax, tokenize_segments, FakeLogitBackend, LogitBackend, LogitDecider, PromptTemplate,
    Segment, SegmentKind, LABELS, MAX_OPTIONS, MIN_OPTIONS,
};
pub use manifest::{find as find_model, ModelSpec, DEFAULT_MODEL_ID, MANIFEST};
pub use question::{
    build_prompt, confirm_question, intent_question, render_prompt, slot_question, IntentQuestion,
    Prompt, PromptStyle, ANSWER_CUE, CONFIRM_NO, CONFIRM_YES, NONE_OF_THESE,
};
pub use screen::{redact_sensitive, screen_text};
pub use shortlist::{Candidate, Shortlist, SLOT_TOKEN};
