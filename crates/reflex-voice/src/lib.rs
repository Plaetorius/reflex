//! Local speech-to-text for Reflex (work package WP11).
//!
//! The rest of Reflex knows speech only through
//! [`reflex_types::Transcriber`]: a stream of partial transcripts, an
//! end-of-utterance event and a final transcript. Which models sit behind it
//! is private to this crate.
//!
//! - [`LocalTranscriber`]: push-to-talk. The microphone is open only between
//!   `start()` (key down) and `stop()` (key up). Models load once, in the
//!   background, when it is made; a key press before they are loaded is
//!   recorded and transcribed when they are. After each press's final, the
//!   final model's encoder output, mean-pooled over the utterance and over
//!   each word, is available from `last_utterance_sound()` (memory only).
//! - [`locate`]: where the speech helper and the models are found.
//! - [`protocol`]: the pipe protocol to the helper process.
//! - [`fake`]: what the fake helper answers, for tests.
//! - [`keep`]: opt-in local copy of each microphone press (WAV and
//!   `index.jsonl`), for development.
//! - [`phrase_guard`]: when a phrase may not replace what was heard
//!   (negations, corrections, extra words).
//! - [`test_audio`]: `REFLEX_VOICE_TEST_WAV` / `REFLEX_VOICE_TEST_DIR`, WAV
//!   files instead of the microphone, to run the whole chain without one.
//! - [`score`], [`commands`], [`audio`]: the speech benchmark's scoring,
//!   commands and WAV tools. The `reflex-voice-bench` binary runs it.
//!
//! # Running
//!
//! From the workspace root:
//!
//! ```text
//! # tests (no model, no audio, no Swift): a fake helper stands in
//! CARGO_TARGET_DIR=target/reflex-voice cargo test -p reflex-voice
//!
//! # models, outside the repository (~/Library/Caches/Reflex/models)
//! crates/reflex-voice/scripts/download-models.sh eou tdt
//!
//! # the speech helper, in release
//! crates/reflex-voice/scripts/build-helper.sh
//!
//! # push-to-talk in the terminal: Enter starts, Enter stops
//! CARGO_TARGET_DIR=target/reflex-voice cargo run --release -p reflex-voice --example ptt
//! ```
//!
//! Privacy: this crate has no network code. Audio and transcripts stay on
//! the machine. The library writes nothing to disk; the clip of the last
//! utterance is kept in memory only. Only the benchmark binary writes, to
//! paths the caller names.

pub mod audio;
pub mod commands;
pub mod exemplars;
pub mod fake;
pub mod hands_free;
pub mod keep;
pub mod locate;
pub mod phrase_guard;
pub mod protocol;
pub mod score;
pub mod session;
pub mod test_audio;
mod transcriber;

pub use hands_free::{HandsFreeEvent, NoSpeechReason};
pub use keep::PracticeKeep;
pub use protocol::{CaptureTiming, Hypotheses, MicPermission};
pub use reflex_types::{
    AudioClip, Transcriber, TranscriptEvent, TranscriptUpdate, UtteranceSound, VoiceError,
    WordSound,
};
pub use transcriber::{
    HealthListener, HelperCommand, HelperHealth, Input, LocalTranscriber, Readiness,
    TranscriberConfig, RESTART_BACKOFF_MS, SPEECH_RESTARTING,
};
