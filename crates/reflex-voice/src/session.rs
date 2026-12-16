//! Keeps the events of one held utterance in the order
//! [`TranscriptEvent`] promises, whatever the helper sends and whenever the
//! key goes up.
//!
//! The rules:
//! - Key up ends the utterance at once: if the current segment has not had
//!   its end of utterance, it is sent at key up, stamped with the key-up time.
//!   The model's own end of utterance is used when it came first.
//! - A partial after the end of utterance of its segment is dropped (the final
//!   follows and replaces it).
//! - A second end of utterance for the same segment is dropped.
//! - A final with no end of utterance before it gets one.
//! - When the helper says it is done and an end of utterance is still waiting
//!   for its final, an empty final closes it.
//! - A key press that could not record (no microphone permission, no input
//!   device) is failed: it sends nothing more, not even at key up, and its
//!   channel closes without a final, so the caller reads the cause from
//!   `LocalTranscriber::take_error` instead of seeing an empty transcript.

use reflex_types::{FinalInfo, TranscriptEvent, TranscriptUpdate};

/// The event state of one held utterance (one key press).
#[derive(Debug, Default)]
pub struct Session {
    eou_sent: bool,
    said_since_final: bool,
    finals: u32,
    key_up: bool,
    failed: bool,
}

fn ev(at_unix_ms: u64, update: TranscriptUpdate) -> TranscriptEvent {
    TranscriptEvent { at_unix_ms, update }
}

impl Session {
    /// A new session, key down.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the key went up.
    pub fn key_is_up(&self) -> bool {
        self.key_up
    }

    /// The press could not record. Nothing more is sent for it.
    pub fn fail(&mut self) {
        self.failed = true;
    }

    /// Whether [`fail`](Self::fail) was called.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// The helper sent a partial.
    pub fn partial(&mut self, text: String, at: u64) -> Vec<TranscriptEvent> {
        if self.failed || self.eou_sent || text.is_empty() {
            return vec![];
        }
        self.said_since_final = true;
        vec![ev(at, TranscriptUpdate::Partial(text))]
    }

    /// The helper sent an end of utterance.
    pub fn end_of_utterance(&mut self, at: u64) -> Vec<TranscriptEvent> {
        if self.failed || self.eou_sent {
            return vec![];
        }
        self.eou_sent = true;
        vec![ev(at, TranscriptUpdate::EndOfUtterance)]
    }

    /// The helper sent a final.
    pub fn final_text(&mut self, text: String, at: u64) -> Vec<TranscriptEvent> {
        self.final_heard(text, None, FinalInfo::default(), at)
    }

    /// The helper sent a final, and `heard`, what the recognizer itself
    /// heard for it, is to be sent just before it (only when a phrase list
    /// is set, see [`TranscriptUpdate::Heard`]). `info` goes in the final.
    pub fn final_heard(
        &mut self,
        text: String,
        heard: Option<String>,
        info: FinalInfo,
        at: u64,
    ) -> Vec<TranscriptEvent> {
        if self.failed {
            return vec![];
        }
        let mut out = self.end_of_utterance(at);
        if let Some(h) = heard {
            out.push(ev(at, TranscriptUpdate::Heard(h)));
        }
        out.push(ev(at, TranscriptUpdate::Final { text, info }));
        self.eou_sent = false;
        self.said_since_final = false;
        self.finals += 1;
        out
    }

    /// Key up. Sends the end of utterance now unless the segment already had
    /// one, or everything said was already finalized.
    pub fn key_up(&mut self, at: u64) -> Vec<TranscriptEvent> {
        self.key_up = true;
        if self.failed {
            return vec![];
        }
        if self.finals == 0 || self.said_since_final {
            self.end_of_utterance(at)
        } else {
            vec![]
        }
    }

    /// The helper sent everything for this key press.
    pub fn done(&mut self, at: u64) -> Vec<TranscriptEvent> {
        if self.failed {
            return vec![];
        }
        if self.eou_sent || self.said_since_final || self.finals == 0 {
            self.final_text(String::new(), at)
        } else {
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptUpdate::*;

    fn updates(v: Vec<TranscriptEvent>) -> Vec<TranscriptUpdate> {
        v.into_iter().map(|e| e.update).collect()
    }

    #[test]
    fn key_up_sends_eou_at_once_and_helper_eou_is_dropped() {
        let mut s = Session::new();
        assert_eq!(
            updates(s.partial("open".into(), 1)),
            vec![Partial("open".into())]
        );
        let up = s.key_up(10);
        assert_eq!(up, vec![ev(10, EndOfUtterance)]);
        // Late partial from the flush and the helper's own EOU are dropped.
        assert!(s.partial("open slack".into(), 11).is_empty());
        assert!(s.end_of_utterance(11).is_empty());
        assert_eq!(
            updates(s.final_text("open slack".into(), 12)),
            vec![TranscriptUpdate::final_text("open slack")]
        );
        assert!(s.done(13).is_empty());
    }

    #[test]
    fn model_eou_before_key_up_is_used() {
        let mut s = Session::new();
        s.partial("open slack".into(), 1);
        assert_eq!(updates(s.end_of_utterance(2)), vec![EndOfUtterance]);
        assert_eq!(
            updates(s.final_text("open slack".into(), 3)),
            vec![TranscriptUpdate::final_text("open slack")]
        );
        // Only silence before key up: nothing more.
        assert!(s.key_up(4).is_empty());
        assert!(s.done(5).is_empty());
    }

    #[test]
    fn second_utterance_while_held() {
        let mut s = Session::new();
        s.partial("open slack".into(), 1);
        s.final_text("open slack".into(), 2);
        assert_eq!(
            updates(s.partial("and mail".into(), 3)),
            vec![Partial("and mail".into())]
        );
        assert_eq!(updates(s.key_up(4)), vec![EndOfUtterance]);
        assert_eq!(
            updates(s.final_text("and mail".into(), 5)),
            vec![TranscriptUpdate::final_text("and mail")]
        );
    }

    #[test]
    fn tap_with_no_speech_gets_eou_and_empty_final() {
        let mut s = Session::new();
        assert_eq!(updates(s.key_up(1)), vec![EndOfUtterance]);
        assert_eq!(
            updates(s.final_text(String::new(), 2)),
            vec![TranscriptUpdate::final_text(String::new())]
        );
        assert!(s.done(3).is_empty());
        // Helper sent nothing at all (for example permission denied).
        let mut s = Session::new();
        s.key_up(1);
        assert_eq!(
            updates(s.done(2)),
            vec![TranscriptUpdate::final_text(String::new())]
        );
    }

    #[test]
    fn failed_press_sends_nothing() {
        let mut s = Session::new();
        s.fail();
        assert!(s.key_up(1).is_empty());
        assert!(s.partial("x".into(), 2).is_empty());
        assert!(s.final_text(String::new(), 3).is_empty());
        assert!(s.done(4).is_empty());
        // Failed after key up: the end of utterance already went out, no final follows.
        let mut s = Session::new();
        assert_eq!(updates(s.key_up(1)), vec![EndOfUtterance]);
        s.fail();
        assert!(s.done(2).is_empty());
    }

    #[test]
    fn final_without_eou_gets_one() {
        let mut s = Session::new();
        assert_eq!(
            updates(s.final_text("hi".into(), 1)),
            vec![EndOfUtterance, TranscriptUpdate::final_text("hi")]
        );
    }

    #[test]
    fn late_partial_after_key_up_reopens_until_final() {
        // A final came, key up found nothing new, then the flush showed more.
        let mut s = Session::new();
        s.partial("a".into(), 1);
        s.final_text("a".into(), 2);
        assert!(s.key_up(3).is_empty());
        assert_eq!(updates(s.partial("b".into(), 4)), vec![Partial("b".into())]);
        assert_eq!(
            updates(s.final_text("b".into(), 5)),
            vec![EndOfUtterance, TranscriptUpdate::final_text("b")]
        );
        assert!(s.done(6).is_empty());
    }
}
