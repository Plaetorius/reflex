//! Control requests the app handles itself, never routines.

use crate::normalize::normalize;
use serde::Serialize;

/// A request about Reflex itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlRequest {
    /// Revert the last correction of the transcript and lower that alias.
    UndoCorrection,
}

const UNDO: &[&str] = &[
    "undo",
    "undo that",
    "undo it",
    "undo this",
    "undo the correction",
    "undo the last correction",
    "undo last correction",
    "undo that correction",
    "revert that",
    "revert it",
    "revert the correction",
    "revert the last correction",
    "that is not what i said",
    "thats not what i said",
    "that is wrong",
    "thats wrong",
    "wrong word",
];

/// The control request the whole utterance is, if any. English only, like
/// the rest of the matcher. Polite and filler words around it are ignored
/// ("please undo that"), but a longer request is not a control request
/// ("undo that and open slack" is not).
pub fn control_request(text: &str) -> Option<ControlRequest> {
    let mut words = normalize(text);
    while words
        .first()
        .is_some_and(|w| matches!(w.as_str(), "no" | "please" | "hey" | "reflex"))
    {
        words.remove(0);
    }
    while words
        .last()
        .is_some_and(|w| matches!(w.as_str(), "please" | "now"))
    {
        words.pop();
    }
    let said = words.join(" ");
    UNDO.contains(&said.as_str())
        .then_some(ControlRequest::UndoCorrection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_undo() {
        for t in [
            "Undo that.",
            "please undo that",
            "undo the last correction",
            "No, that's wrong",
        ] {
            assert_eq!(
                control_request(t),
                Some(ControlRequest::UndoCorrection),
                "{t}"
            );
        }
        for t in [
            "undo that and open slack",
            "open slack",
            "don't undo that",
            "",
        ] {
            assert_eq!(control_request(t), None, "{t}");
        }
    }
}
