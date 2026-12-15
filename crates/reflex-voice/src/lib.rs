//! Local speech-to-text for Reflex (work package WP11).
//!
//! The rest of Reflex will know speech only through
//! [`reflex_types::Transcriber`]: a stream of partial transcripts, an
//! end-of-utterance event and a final transcript. Which models sit behind it
//! is private to this crate. That implementation is not built yet: the first
//! task of this package is a benchmark that picks the models, and this crate
//! currently holds that benchmark.
//!
//! What is here today:
//!
//! - [`score`]: text normalization, word error rate, trigger-phrase exact
//!   match and percentiles. Pure and fully unit tested.
//! - [`commands`]: the 100 benchmark commands with their trigger phrases.
//! - [`audio`]: WAV input and output, resampling, and the energy detector
//!   that finds where speech starts and ends.
//! - The `reflex-voice-bench` binary: `record` (the human records the
//!   commands) and `run` (plays recordings through one speech option as if
//!   live and measures it). `reflex-voice-bench` with no arguments prints
//!   its usage.
//!
//! # Running
//!
//! From the workspace root:
//!
//! ```text
//! # tests (no model, no audio, no Swift, no ONNX Runtime)
//! CARGO_TARGET_DIR=target/reflex-voice cargo test -p reflex-voice
//!
//! # models, outside the repository (~/Library/Caches/Reflex/models), ~1.5 GB
//! crates/reflex-voice/scripts/download-models.sh all
//!
//! # Core ML helper for the two Parakeet options
//! swift build -c release --package-path crates/reflex-voice/swift \
//!     --scratch-path target/reflex-voice/swift
//!
//! # Moonshine needs the Moonshine Voice v0.1.6 macOS library, extracted to
//! # ~/Library/Caches/Reflex/src/moonshine-voice/moonshine-voice-macos-arm64
//! # (or set MOONSHINE_DIR), then:
//! CARGO_TARGET_DIR=target/reflex-voice cargo build --release -p reflex-voice \
//!     --features record,moonshine
//!
//! B=target/reflex-voice/release/reflex-voice-bench
//! $B record          # the human records the 100 commands (Enter to start, Enter to stop)
//! A="$HOME/Library/Application Support/Reflex/voice-bench"
//! R="$HOME/Library/Caches/Reflex/voice-bench-results"
//! for o in two-model unified moonshine; do $B run --audio "$A" --option $o --out "$R/$o.json"; done
//! $B compare "$R/two-model.json" "$R/unified.json" "$R/moonshine.json"
//! ```
//!
//! Privacy: this crate has no network code. Audio and transcripts stay on
//! the machine. The library writes nothing to disk; only the benchmark binary
//! writes, to paths the caller names.

pub mod audio;
pub mod commands;
pub mod score;

pub use reflex_types::{AudioClip, Transcriber, TranscriptEvent, TranscriptUpdate, VoiceError};
