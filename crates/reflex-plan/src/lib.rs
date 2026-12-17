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
//! Two real providers exist, both for the text backend: Claude over the
//! Anthropic Messages API ([`anthropic`]) and any OpenAI-compatible
//! chat-completions server, local or cloud ([`openai`]). Their HTTP
//! transports are behind the off-by-default cargo features `anthropic` and
//! `openai`; without them this crate has no network code.
//! [`ScriptedProvider`] is the test double the default tests run on.
//! [`destinations`] lists every place data may go under a configuration.

pub mod anthropic;
mod backend;
mod context;
pub mod destinations;
mod engine;
mod frames;
mod keys;
pub mod openai;
mod parser;
pub mod pick;
pub mod prompt;
mod realtime;
pub mod realtime_wire;
mod scope;
mod scripted;
mod shown;
pub mod spoken;
mod text;
mod trace;
pub mod tree_budget;
mod validate;
pub mod vocabulary;
pub mod wire;

pub use backend::{choose_backend, plan_allowed};
pub use context::{
    CustomInstructions, InstructionLimits, PlanContext, RecentRequest, ShortMemory,
    DEFAULT_MEMORY_LEN, MAX_APP_KEY_BYTES, MEMORY_REQUEST_BYTES,
};
pub use destinations::{destinations, DataFlowConfig, DataKind, Destination, ProviderSetting};
pub use engine::{
    has_secure_field, session_config, usage_diff, FrameRefusal, FrameSent, ModelOutput,
    ModelThinking, PhaseTimings, PlanStats, PlannerConfig, TurnTimes, EMPTY_TURN, MAX_EMPTY_TURNS,
    MAX_TRUNCATED_TURNS, MAX_ZOOMS, MODEL_OUTPUT_MAX_BYTES, OUTPUT_LIMIT_MARK, REPEATED_STEP,
    TRUNCATED_TURN,
};
pub use frames::{
    fingerprint, zoom_frame, zoom_rect, zoomed_size, ChangeGate, GatedObserver, PixelRect,
    ZoomError, ZoomRegion, ZoomSource, DEFAULT_MAX_SIDE, RAW_FORMATS,
};
#[cfg(target_os = "macos")]
pub use keys::KeychainKeySource;
pub use keys::{
    valid_provider_name, ApiKey, ChainKeySource, EnvKeySource, KeySource, KEYCHAIN_SERVICE,
};
pub use parser::{LineParser, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STEPS};
pub use prompt::{TurnLimits, DELIVERED_UNVERIFIED};
pub use realtime::{RealtimePlanner, ALLOW_FRAMES_FLAG};
pub use scripted::{split_text, LogEntry, Reactor, ScriptItem, ScriptedProvider, Sent, Turn};
pub use text::TextPlanner;
pub use trace::{Execution, TraceBuilder, TraceError, REDACTED};
pub use validate::{
    is_invisible_format, slot_values, url_scheme, Rejection, Validator, DENIED_SCHEMES,
    GLOBAL_CALLS, MAX_HOLD_MS, MAX_STROKE_POINTS, POINTER_OFF, SHOW_MENU_CALL, WEB_SCHEMES,
    WINDOW_CALLS,
};
pub use vocabulary::{OnScreenTerms, Vocabulary, VocabularyLimits};
pub use wire::{line_schema, parse_line, parse_line_repaired, LineError, WireLine};
