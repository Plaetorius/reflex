//! Input sources without text (v2 section 6.1).
//!
//! v2 asks for one input trait: a source emits either text (partials,
//! end of utterance, final) or intent candidates with confidence and no
//! text. Text sources keep [`crate::Transcriber`]; a source with no
//! transcript implements [`IntentSource`]. Nothing past the input layer
//! needs to know which kind of source is behind a request.
//!
//! Commit rule for a source with no transcript: a candidate of a
//! reversible frame may commit when its confidence is above the source's
//! threshold ([`IntentCandidate::may_commit`]). Anything else shows the top
//! candidate and waits for an explicit confirmation.

use crate::{RiskClass, RoutineId, SlotValues};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;
use thiserror::Error;

/// One intent a source proposes, with how sure it is.
#[derive(Debug, Clone, PartialEq)]
pub struct IntentCandidate {
    /// The routine proposed.
    pub routine: RoutineId,
    /// Slot values the source resolved, by slot name. Empty when it
    /// resolved none; a missing required slot is asked for as with text.
    pub slots: SlotValues,
    /// Confidence from 0 to 1. Only comparable between candidates of the
    /// same source.
    pub confidence: f32,
}

impl IntentCandidate {
    /// True when the candidate may commit without a confirmation: its
    /// frame is reversible and its confidence is a number above
    /// `threshold`. An irreversible candidate never commits on confidence.
    pub fn may_commit(&self, risk: RiskClass, threshold: f32) -> bool {
        risk == RiskClass::Reversible && self.confidence.is_finite() && self.confidence > threshold
    }
}

/// What one candidate event says.
#[derive(Debug, Clone, PartialEq)]
pub enum CandidateUpdate {
    /// The candidates so far, best first. They replace the previous ones
    /// and may still change. Like a partial transcript, they may only
    /// prepare.
    Partial(Vec<IntentCandidate>),
    /// The input ended (key released, gesture finished). The final
    /// candidates follow.
    EndOfInput,
    /// The candidates for the whole input, best first. Empty when the
    /// source recognized nothing. They will not change.
    Final(Vec<IntentCandidate>),
}

/// One update from an [`IntentSource`], with its time.
///
/// For each input the order is: zero or more `Partial`, then one
/// `EndOfInput`, then one `Final`.
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateEvent {
    /// When the input this event reflects ended, in Unix milliseconds.
    pub at_unix_ms: u64,
    /// What the event says.
    pub update: CandidateUpdate,
}

/// An input source failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputError {
    /// The source needs a permission this process does not have.
    #[error("input permission is not granted: {0}")]
    NotPermitted(String),
    /// The source, or the model behind it, is not available.
    #[error("input source is not available: {0}")]
    Unavailable(String),
    /// The source failed while running.
    #[error("input source failed: {0}")]
    Runtime(String),
}

/// A source of intents with no transcript: it proposes routines with
/// confidence directly, alongside the text [`crate::Transcriber`].
///
/// Push-to-talk shaped like the transcriber: `start` on press, `stop` on
/// release. Whatever the source reads stays on the machine.
pub trait IntentSource: Send + Sync {
    /// A short stable name for the source, for the log and its settings.
    fn name(&self) -> &str;

    /// The confidence a candidate must exceed to commit without a
    /// confirmation ([`IntentCandidate::may_commit`]). Per source, since
    /// confidences of different sources are not comparable.
    fn commit_threshold(&self) -> f32;

    /// Starts listening. Events arrive on the receiver in the order
    /// [`CandidateEvent`] describes.
    fn start(&self) -> Result<Receiver<CandidateEvent>, InputError>;

    /// Stops listening. An input in progress still gets its `EndOfInput`
    /// and `Final`, then the channel closes.
    fn stop(&self);
}

/// An [`IntentSource`] for tests that plays back fixed inputs, one per
/// `start`, in order. No device, no model, no clock of its own.
#[derive(Debug)]
pub struct ScriptedIntentSource {
    name: String,
    threshold: f32,
    inputs: Mutex<VecDeque<Vec<CandidateEvent>>>,
}

impl ScriptedIntentSource {
    /// A source called `name` with the given commit threshold and no input.
    pub fn new(name: &str, threshold: f32) -> Self {
        ScriptedIntentSource {
            name: name.to_owned(),
            threshold,
            inputs: Mutex::new(VecDeque::new()),
        }
    }

    /// Adds one input: the events the next unused `start` sends, as given.
    pub fn with_input(self, events: Vec<CandidateEvent>) -> Self {
        lock(&self.inputs).push_back(events);
        self
    }

    /// Adds one input that ends at `at_unix_ms` with `candidates` as its
    /// final answer: `EndOfInput`, then `Final`.
    pub fn with_final(self, at_unix_ms: u64, candidates: Vec<IntentCandidate>) -> Self {
        self.with_input(vec![
            CandidateEvent {
                at_unix_ms,
                update: CandidateUpdate::EndOfInput,
            },
            CandidateEvent {
                at_unix_ms,
                update: CandidateUpdate::Final(candidates),
            },
        ])
    }
}

impl IntentSource for ScriptedIntentSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn commit_threshold(&self) -> f32 {
        self.threshold
    }

    /// Sends the next input's events and closes the channel. Unavailable
    /// once every input was played.
    fn start(&self) -> Result<Receiver<CandidateEvent>, InputError> {
        let events = lock(&self.inputs)
            .pop_front()
            .ok_or_else(|| InputError::Unavailable("no scripted input left".into()))?;
        let (tx, rx) = mpsc::channel();
        for e in events {
            // The receiver is held here, so sending cannot fail.
            let _ = tx.send(e);
        }
        Ok(rx)
    }

    fn stop(&self) {}
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(routine: &str, confidence: f32) -> IntentCandidate {
        IntentCandidate {
            routine: RoutineId::from(routine),
            slots: SlotValues::new(),
            confidence,
        }
    }

    #[test]
    fn only_a_reversible_candidate_above_the_threshold_commits() {
        let c = candidate("window.minimize", 0.9);
        assert!(c.may_commit(RiskClass::Reversible, 0.8));
        assert!(!c.may_commit(RiskClass::Reversible, 0.9));
        assert!(!c.may_commit(RiskClass::Irreversible, 0.1));
        assert!(!candidate("x", f32::NAN).may_commit(RiskClass::Reversible, 0.0));
    }

    #[test]
    fn the_scripted_source_plays_each_input_once_in_order() {
        let src: &dyn IntentSource = &ScriptedIntentSource::new("test", 0.7)
            .with_final(10, vec![candidate("a", 0.9), candidate("b", 0.2)])
            .with_final(20, vec![]);
        assert_eq!((src.name(), src.commit_threshold()), ("test", 0.7));
        let first: Vec<CandidateEvent> = src.start().unwrap().iter().collect();
        assert_eq!(first[0].update, CandidateUpdate::EndOfInput);
        assert!(
            matches!(&first[1].update, CandidateUpdate::Final(c) if c[0].routine.as_str() == "a")
        );
        let second: Vec<CandidateEvent> = src.start().unwrap().iter().collect();
        assert_eq!(second[1].update, CandidateUpdate::Final(vec![]));
        assert!(matches!(src.start(), Err(InputError::Unavailable(_))));
        src.stop();
    }
}
