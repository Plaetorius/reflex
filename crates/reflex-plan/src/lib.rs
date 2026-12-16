//! Tier 3 of Reflex: a cloud model behind one session trait, called only
//! when tiers 1 and 2 miss.
//!
//! Two backends share one parser, one validator and one feedback loop:
//!
//! - [`TextPlanner`]: a model over the accessibility tree returns a typed
//!   plan as newline-delimited JSON ([`wire`]).
//! - [`RealtimePlanner`]: one persistent multimodal session takes the audio
//!   of the held utterance and change-gated, downscaled, timestamped frames
//!   ([`ChangeGate`]), and returns the same lines while it reasons.
//!
//! A planner never posts input. Each step is validated ([`Validator`]) and
//! handed to the caller, which gates, runs and checks it and returns
//! [`reflex_types::Feedback`]; the planner sends that back to the model.
//!
//! One real provider exists: Claude over the Anthropic Messages API, for
//! the text backend ([`anthropic`]). Its HTTP transport is behind the
//! off-by-default cargo feature `anthropic`; without it this crate has no
//! network code. [`ScriptedProvider`] is the test double the default tests
//! run on.

pub mod anthropic;
mod backend;
mod engine;
mod frames;
mod keys;
mod parser;
pub mod pick;
pub mod prompt;
mod realtime;
pub mod realtime_wire;
mod scripted;
pub mod spoken;
mod text;
mod trace;
mod validate;
pub mod vocabulary;
pub mod wire;

pub use backend::{choose_backend, plan_allowed};
pub use engine::{
    has_secure_field, session_config, usage_diff, FrameRefusal, FrameSent, PlanStats, PlannerConfig,
};
pub use frames::{fingerprint, ChangeGate, GatedObserver, DEFAULT_MAX_SIDE};
#[cfg(target_os = "macos")]
pub use keys::KeychainKeySource;
pub use keys::{
    valid_provider_name, ApiKey, ChainKeySource, EnvKeySource, KeySource, KEYCHAIN_SERVICE,
};
pub use parser::{LineParser, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STEPS};
pub use prompt::TurnLimits;
pub use realtime::{RealtimePlanner, ALLOW_FRAMES_FLAG};
pub use scripted::{split_text, LogEntry, Reactor, ScriptItem, ScriptedProvider, Sent, Turn};
pub use text::TextPlanner;
pub use trace::{Execution, TraceBuilder, TraceError, REDACTED};
pub use validate::{
    is_invisible_format, slot_values, url_scheme, Rejection, Validator, DENIED_SCHEMES, WEB_SCHEMES,
};
pub use vocabulary::{OnScreenTerms, Vocabulary, VocabularyLimits};
pub use wire::{line_schema, parse_line, LineError, WireLine};
