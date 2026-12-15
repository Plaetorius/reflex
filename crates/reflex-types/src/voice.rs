use std::sync::mpsc::Receiver;
use thiserror::Error;

/// One update of the live transcript.
///
/// For each utterance the order is: zero or more `Partial`, then one
/// `EndOfUtterance`, then one `Final`. While the key stays held a new
/// utterance may follow.
///
/// A partial may only trigger a reversible action. An irreversible action
/// waits for the final transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptEvent {
    /// The transcript of the current utterance so far. It replaces the
    /// previous partial and may still change.
    Partial(String),
    /// The speaker finished an utterance, or released the key. The final
    /// transcript follows.
    EndOfUtterance,
    /// The transcript of the whole utterance. It will not change.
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

/// Local speech-to-text: partial transcripts, an end-of-utterance event and
/// a final transcript.
///
/// This trait is the only thing the rest of the codebase knows about speech.
/// Which models sit behind it is private to the implementation. Audio and
/// transcripts never leave the machine, and nothing is written to disk unless
/// logging is switched on.
pub trait Transcriber: Send + Sync {
    /// Opens the microphone and starts listening, on push-to-talk down.
    /// Events arrive on the receiver in the order [`TranscriptEvent`]
    /// describes.
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError>;

    /// Closes the microphone, on push-to-talk up. An utterance in progress
    /// still gets its `EndOfUtterance` and `Final`, then the channel closes.
    fn stop(&self);
}
