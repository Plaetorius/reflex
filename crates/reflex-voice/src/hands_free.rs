//! Hands-free listening (README, "Hands-free and mute"): the helper keeps
//! one press open without the key, and the speech model's own end of
//! utterance cuts it into utterances. Only an utterance that says the wake
//! phrase reaches the app, without the wake phrase and without anything
//! said before it; everything else is dropped here, on this machine, and
//! never returned. Partials are never returned either: they come before
//! the wake phrase is known.

use reflex_types::{TranscriptEvent, TranscriptUpdate};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

/// The wake phrase by default.
pub const DEFAULT_WAKE_PHRASE: &str = "reflex";

/// What the hands-free channel says
/// ([`crate::LocalTranscriber::hands_free_events`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandsFreeEvent {
    /// Hands-free capture started (`true`: the microphone is open without
    /// the key, show the indicator) or ended (`false`). Every `true` is
    /// followed by a `false`, after the last utterance of that run.
    Listening(bool),
    /// One event of an utterance that said the wake phrase, in the order
    /// [`TranscriptEvent`] promises: `EndOfUtterance`, an optional `Heard`,
    /// then `Final`, the same final the push-to-talk path gives, with the
    /// wake phrase and what came before it taken out. No partials.
    Transcript(TranscriptEvent),
}

/// Why a press gave no speech, when the recognizer did not even listen
/// ([`crate::LocalTranscriber::last_no_speech_reason`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSpeechReason {
    /// The microphone was muted ([`crate::LocalTranscriber::set_muted`]):
    /// nothing was captured.
    Muted,
}

/// A word as compared with the wake phrase: lowercase, letters and digits
/// only.
fn norm(w: &str) -> String {
    w.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The wake phrase's words, as compared.
pub fn wake_words(phrase: &str) -> Vec<String> {
    phrase
        .split_whitespace()
        .map(norm)
        .filter(|w| !w.is_empty())
        .collect()
}

/// What `text` says after the first `wake` phrase in it, trimmed of the
/// punctuation that set it off ("Reflex, open Slack." gives "open Slack.").
/// `None` when the wake phrase is not in it, or nothing follows it.
pub fn after_wake(text: &str, wake: &[String]) -> Option<String> {
    if wake.is_empty() {
        return None;
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let normed: Vec<String> = words.iter().map(|w| norm(w)).collect();
    let at = normed.windows(wake.len()).position(|w| w == wake)?;
    let rest = words[at + wake.len()..].join(" ");
    let rest = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Filters one hands-free run: reads the run's press events from `rx` and
/// sends the utterances that said the wake phrase to `out`, then
/// `Listening(false)` once the run's channel closed.
pub(crate) fn forward(
    rx: Receiver<TranscriptEvent>,
    out: Sender<HandsFreeEvent>,
    wake: Arc<Mutex<String>>,
) {
    let mut eou: Option<TranscriptEvent> = None;
    let mut heard: Option<(u64, String)> = None;
    for e in rx {
        match e.update {
            TranscriptUpdate::Partial(_) => {}
            TranscriptUpdate::EndOfUtterance => eou = Some(e),
            TranscriptUpdate::Heard(h) => heard = Some((e.at_unix_ms, h)),
            TranscriptUpdate::Final { text, info } => {
                let words = wake_words(&wake.lock().unwrap_or_else(|p| p.into_inner()));
                let eou = eou.take();
                let heard = heard.take();
                // Decided on what was heard when the recognizer says: a
                // final replaced by a known phrase may have lost the wake
                // phrase, though it was said.
                let said = heard.as_ref().map_or(text.as_str(), |(_, h)| h.as_str());
                if after_wake(said, &words).is_none() {
                    continue;
                }
                let text = after_wake(&text, &words).unwrap_or(text);
                let at = e.at_unix_ms;
                let mut send = vec![eou.unwrap_or(TranscriptEvent {
                    at_unix_ms: at,
                    update: TranscriptUpdate::EndOfUtterance,
                })];
                if let Some((hat, h)) = heard {
                    let h = after_wake(&h, &words).unwrap_or(h);
                    send.push(TranscriptEvent {
                        at_unix_ms: hat,
                        update: TranscriptUpdate::Heard(h),
                    });
                }
                send.push(TranscriptEvent {
                    at_unix_ms: at,
                    update: TranscriptUpdate::Final { text, info },
                });
                for s in send {
                    let _ = out.send(HandsFreeEvent::Transcript(s));
                }
            }
        }
    }
    let _ = out.send(HandsFreeEvent::Listening(false));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(text: &str, wake: &str) -> Option<String> {
        after_wake(text, &wake_words(wake))
    }

    #[test]
    fn the_wake_phrase_and_what_came_before_are_taken_out() {
        assert_eq!(
            after("reflex open slack", "reflex"),
            Some("open slack".into())
        );
        assert_eq!(
            after("Reflex, open Slack.", "reflex"),
            Some("open Slack.".into())
        );
        assert_eq!(
            after("so I said reflex open mail", "reflex"),
            Some("open mail".into())
        );
        assert_eq!(after("hey Reflex: quit", "hey reflex"), Some("quit".into()));
    }

    #[test]
    fn without_the_wake_phrase_or_a_command_nothing_is_returned() {
        assert_eq!(after("open slack", "reflex"), None);
        assert_eq!(after("reflexes are fast", "reflex"), None);
        assert_eq!(after("reflex", "reflex"), None);
        assert_eq!(after("Reflex.", "reflex"), None);
        assert_eq!(after("hey there reflex", "hey reflex"), None);
        assert_eq!(after("reflex open slack", ""), None);
    }
}
