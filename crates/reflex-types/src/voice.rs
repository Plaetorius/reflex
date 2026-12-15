use std::sync::mpsc::Receiver;
use thiserror::Error;

/// One update of the live transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptEvent {
    /// The transcript so far. It replaces the previous partial and may still
    /// change.
    Partial(String),
    /// The utterance is over. This text is final.
    Final(String),
}

/// Speech-to-text failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VoiceError {
    /// No microphone permission.
    #[error("microphone permission is not granted")]
    NotPermitted,
    /// No speech model is installed.
    #[error("no speech model is available: {0}")]
    Unavailable(String),
    /// The audio or speech runtime failed.
    #[error("speech runtime failed: {0}")]
    Runtime(String),
}

/// Local speech-to-text with partial transcripts. Audio never leaves the
/// machine.
pub trait Transcriber: Send + Sync {
    /// Starts listening, on push-to-talk down. Partials arrive on the
    /// receiver, then one final event after [`Transcriber::stop`].
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError>;

    /// Stops listening, on push-to-talk up.
    fn stop(&self);
}
