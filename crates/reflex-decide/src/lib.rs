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
//! - [`bench`]: the labeled question set and the runner that measures
//!   accuracy, wrong fires and latency for any decision model.
//! - With the `candle` feature, `CandleBackend`: a real local backend for a
//!   quantized GGUF model loaded from a path given by the caller.
//!
//! Nothing in this crate makes a network call. Model weights are never
//! downloaded by code: the caller passes a local path.

pub mod bench;
mod embed;
mod fake;
mod logit;
pub mod question;
mod shortlist;

#[cfg(feature = "candle")]
mod candle_backend;

#[cfg(feature = "candle")]
pub use candle_backend::{CandleBackend, CandleDevice, CandleOptions, PromptTemplate};
pub use embed::{cosine, HashEmbedder};
pub use fake::FakeDecider;
pub use logit::{
    softmax, FakeLogitBackend, LogitBackend, LogitDecider, LABELS, MAX_OPTIONS, MIN_OPTIONS,
};
pub use question::{
    confirm_question, intent_question, render_prompt, slot_question, IntentQuestion, CONFIRM_NO,
    CONFIRM_YES, NONE_OF_THESE,
};
pub use shortlist::{Candidate, Shortlist, SLOT_TOKEN};
