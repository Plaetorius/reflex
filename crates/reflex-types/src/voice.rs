use crate::RoutineId;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;
use thiserror::Error;

/// What one transcript event says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptUpdate {
    /// The transcript of the current utterance so far. It replaces the
    /// previous partial and may still change.
    Partial(String),
    /// The speaker finished an utterance, or released the key. The final
    /// transcript follows.
    EndOfUtterance,
    /// What the recognizer itself heard for the `Final` that follows, sent
    /// just before it and only by a recognizer that may replace a final
    /// with a known phrase. A consumer that must not act on a rewritten
    /// text (a spoken yes, a negated command) uses this text; a `Final`
    /// with no `Heard` before it, from such a recognizer, has an unknown
    /// raw text.
    Heard(String),
    /// The transcript of the whole utterance. It will not change.
    Final {
        /// The text.
        text: String,
        /// What the recognizer knows of the press so far, for asking when
        /// unsure. All defaults from a recognizer that does not say.
        info: FinalInfo,
    },
}

impl TranscriptUpdate {
    /// A final with no [`FinalInfo`] (all defaults).
    pub fn final_text(text: impl Into<String>) -> Self {
        TranscriptUpdate::Final {
            text: text.into(),
            info: FinalInfo::default(),
        }
    }
}

/// How sure the recognizer is of a final, as it knows at the final: the
/// recognizer's own part of a press verdict (`reflex-voice`'s
/// `PressVerdict` adds the personal sound match, which comes later).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FinalInfo {
    /// The press held less audio than the recognizer's short-press limit.
    /// False when the length is unknown (`audio_ms` 0).
    pub short: bool,
    /// The recognizer found no phrase clearly best: the text is the plain
    /// transcript and deserves little trust.
    pub low_confidence: bool,
    /// Audio of the press up to the end of this final, in milliseconds. 0:
    /// unknown (a recognizer that does not say).
    pub audio_ms: u32,
}

/// One update of the live transcript, with its time.
///
/// For each utterance the order is: zero or more `Partial`, then one
/// `EndOfUtterance`, then an optional `Heard`, then one `Final`. While the key stays held a new
/// utterance may follow.
///
/// A partial may only trigger a reversible action. An irreversible action
/// waits for the final transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptEvent {
    /// When the audio this event reflects ended, in Unix milliseconds.
    pub at_unix_ms: u64,
    /// What the event says.
    pub update: TranscriptUpdate,
}

/// The audio of one held utterance: 16-bit mono PCM.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AudioClip {
    /// When the first sample was captured, in Unix milliseconds.
    pub started_unix_ms: u64,
    /// Samples per second.
    pub sample_rate: u32,
    /// The samples.
    pub samples: Vec<i16>,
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

    /// The audio of the most recent held utterance, kept in memory only.
    /// The realtime tier 3 backend is sent this and nothing else: in
    /// push-to-talk mode no other audio exists. `None` before the first
    /// utterance.
    fn last_utterance_audio(&self) -> Option<AudioClip>;

    /// The speech encoder's pooled vectors for the most recent held
    /// utterance, kept in memory only. `None` when the implementation has
    /// none, and before the first utterance.
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        None
    }
}

/// What one utterance sounded like, as the speech encoder saw it: pooled
/// vectors, never audio. Held in memory by the transcriber; the logger
/// stores a [`SoundRecord`] built from it. It feeds the sound cache, which
/// is deferred (see `docs/DECISIONS.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct UtteranceSound {
    /// Which encoder made the vectors. Vectors of different encoders are
    /// never compared.
    pub encoder: String,
    /// The encoder output pooled (mean) over the whole utterance.
    pub utterance: Vec<f32>,
    /// One entry per recognized word, in order.
    pub words: Vec<WordSound>,
}

/// One recognized word and the encoder output pooled over its frames.
#[derive(Debug, Clone, PartialEq)]
pub struct WordSound {
    /// The word as transcribed.
    pub word: String,
    /// Where the word starts in the utterance, in milliseconds.
    pub start_ms: u32,
    /// Where it ends.
    pub end_ms: u32,
    /// The encoder output pooled (mean) over the word's frames.
    pub vector: Vec<f32>,
}

impl UtteranceSound {
    /// The pooled vector of the words `first..=last`: the mean of their
    /// vectors weighted by how long each word lasts. `None` when the range
    /// is empty, out of bounds, or the vectors differ in length.
    pub fn span(&self, first: usize, last: usize) -> Option<Vec<f32>> {
        let words = self.words.get(first..=last).filter(|w| !w.is_empty())?;
        let dim = words[0].vector.len();
        if dim == 0 || words.iter().any(|w| w.vector.len() != dim) {
            return None;
        }
        let mut sum = vec![0.0f64; dim];
        let mut total = 0.0f64;
        for word in words {
            let weight = f64::from(word.end_ms.saturating_sub(word.start_ms).max(1));
            total += weight;
            for (acc, value) in sum.iter_mut().zip(&word.vector) {
                *acc += weight * f64::from(*value);
            }
        }
        Some(sum.into_iter().map(|v| (v / total) as f32).collect())
    }
}

/// What the logger stores about how one request sounded. Vectors only:
/// no audio, and no transcript beyond the names of what was resolved.
/// Local only; never part of a tier 3 request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundRecord {
    /// Joins this record to the request record.
    pub request_id: String,
    /// Which encoder made the vectors.
    pub encoder: String,
    /// The routine the request resolved to, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<RoutineId>,
    /// Whether the request succeeded.
    pub ok: bool,
    /// The pooled vector of the whole utterance.
    pub utterance: Vec<f32>,
    /// One entry per recognized entity span.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<EntitySound>,
}

/// The pooled vector of one entity span and what it resolved to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntitySound {
    /// The slot the span filled.
    pub slot: String,
    /// The entity it resolved to, by its canonical name.
    pub entity: String,
    /// The pooled vector of the span.
    pub vector: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(start_ms: u32, end_ms: u32, vector: &[f32]) -> WordSound {
        WordSound {
            word: "w".to_owned(),
            start_ms,
            end_ms,
            vector: vector.to_vec(),
        }
    }

    #[test]
    fn a_span_is_the_duration_weighted_mean_of_its_words() {
        let sound = UtteranceSound {
            encoder: "e".to_owned(),
            utterance: vec![0.0, 0.0],
            words: vec![
                word(0, 100, &[1.0, 0.0]),
                word(100, 400, &[0.0, 1.0]),
                word(400, 500, &[9.0, 9.0]),
            ],
        };
        assert_eq!(sound.span(0, 1), Some(vec![0.25, 0.75]));
        assert_eq!(sound.span(2, 2), Some(vec![9.0, 9.0]));
        assert_eq!(sound.span(1, 3), None);
        assert_eq!(sound.span(2, 1), None);
    }

    #[test]
    fn words_with_vectors_of_different_length_give_no_span() {
        let sound = UtteranceSound {
            encoder: "e".to_owned(),
            utterance: vec![],
            words: vec![word(0, 10, &[1.0]), word(10, 20, &[1.0, 2.0])],
        };
        assert_eq!(sound.span(0, 1), None);
    }
}
