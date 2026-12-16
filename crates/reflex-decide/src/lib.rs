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
mod logit;
pub mod question;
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
#[cfg(feature = "llama")]
pub use llama_backend::{LlamaCppBackend, LlamaOptions};
pub use logit::{
    softmax, tokenize_segments, FakeLogitBackend, LogitBackend, LogitDecider, PromptTemplate,
    Segment, LABELS, MAX_OPTIONS, MIN_OPTIONS,
};
pub use question::{
    build_prompt, confirm_question, intent_question, render_prompt, slot_question, IntentQuestion,
    Prompt, PromptStyle, ANSWER_CUE, CONFIRM_NO, CONFIRM_YES, NONE_OF_THESE,
};
pub use shortlist::{Candidate, Shortlist, SLOT_TOKEN};
