//! The question for one missing slot, and the answer that follows it
//! (plan v2 7.1: "If the utterance ends with a required slot empty, ask for
//! that slot only").
//!
//! When a request ends asking for one slot ("quit" with no app known), the
//! session keeps a [`PendingAsk`]. The next request, spoken or typed,
//! within [`ASK_WINDOW`] is first tried as the answer: "chrome" after
//! "Quit which app?" runs "quit chrome", through the same gate and
//! confirmation as if said in one go. A complete command of its own with a
//! verb ("open slack") is a new request and drops the question; "cancel"
//! or "never mind" drops it; Esc, a dismissed pill, a mode change or
//! practice mode drop it. An answer that resolves to nothing is told so and
//! the question stays open once more, then it is dropped.

use reflex_match::Decision;
use reflex_types::{CancelToken, Entity, SlotType};
use std::time::{Duration, Instant};

/// How long a question waits for its answer.
pub const ASK_WINDOW: Duration = Duration::from_secs(20);

/// Answers that drop the question, said whole.
pub const NEVER_MIND: &[&str] = &[
    "cancel",
    "never mind",
    "nevermind",
    "forget it",
    "stop",
    "no",
    "nothing",
];

/// Answers that accept the one candidate a question offered ("Did you mean
/// Maria Garcia?"), said whole.
pub const YES: &[&str] = &["yes", "yeah", "yep", "right", "correct", "that one"];

/// A question waiting for its answer.
#[derive(Debug, Clone)]
pub struct PendingAsk {
    /// The words of the request that asked ("quit").
    pub text: String,
    /// The matcher's decision that asked: its routine (none for a bare
    /// verb), the slots already filled.
    pub decision: Decision,
    /// The slot asked for.
    pub slot: String,
    /// Entities it could be, best first.
    pub candidates: Vec<Entity>,
    /// The question as shown.
    pub question: String,
    /// When it was asked.
    pub asked_at: Instant,
    /// The asking request's token: cancelled by Esc or a dismissed pill.
    pub cancel: CancelToken,
    /// Answers already refused (at most one).
    pub retries: u8,
}

impl PendingAsk {
    /// True while it may still be answered.
    pub fn live(&self) -> bool {
        self.asked_at.elapsed() <= ASK_WINDOW && !self.cancel.is_cancelled()
    }
}

/// The request's words as one lower-case line of normalized words.
pub fn words(text: &str) -> String {
    reflex_match::normalize::normalize(text).join(" ")
}

/// True when `text`, said whole, drops the question.
pub fn is_never_mind(text: &str) -> bool {
    let w = words(text);
    let plain = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    NEVER_MIND.iter().any(|n| *n == w || *n == plain)
}

/// True when `text`, said whole, accepts the one candidate offered.
pub fn is_yes(text: &str) -> bool {
    let plain = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    YES.contains(&plain.as_str())
}

/// The verb of a request as the user said it, first letter capitalized:
/// `verb` when known (a routine's verb), else the request's normalized
/// words ("switch to"). Empty when there are none.
fn verb_of(text: &str, verb: Option<&str>) -> String {
    let v = match verb {
        Some(v) if !v.trim().is_empty() => v.trim().to_lowercase(),
        _ => words(text),
    };
    let mut c = v.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// True for a verb that takes an app.
fn app_verb(verb: &str) -> bool {
    let first = verb.split_whitespace().next().unwrap_or("").to_lowercase();
    matches!(
        first.as_str(),
        "open" | "launch" | "start" | "quit" | "close" | "exit" | "hide" | "switch" | "show"
    )
}

/// True for a slot that holds a person.
fn person_slot(slot: &str, ty: Option<SlotType>) -> bool {
    matches!(ty, Some(SlotType::Contact))
        || matches!(
            slot.to_lowercase().as_str(),
            "person" | "contact" | "who" | "recipient" | "user"
        )
}

/// The question for one missing slot, in the user's terms: "Quit which
/// app?", "Message who?", "Say what?". `text` is the request that asked,
/// `verb` the routine's verb when a routine is known, `ty` the slot's type
/// when known.
pub fn question(
    text: &str,
    verb: Option<&str>,
    slot: &str,
    ty: Option<SlotType>,
    heard: Option<&str>,
    candidates: &[Entity],
) -> String {
    match candidates {
        [one] => return format!("Did you mean {}?", one.name),
        [] => {}
        many => {
            let names: Vec<&str> = many.iter().map(|e| e.name.as_str()).collect();
            return format!("Which one: {}?", names.join(" or "));
        }
    }
    let v = verb_of(text, verb);
    let q = if person_slot(slot, ty) {
        match v.is_empty() {
            true => "Who?".to_owned(),
            false => format!("{v} who?"),
        }
    } else if matches!(ty, Some(SlotType::String)) {
        "Say what?".to_owned()
    } else if matches!(ty, Some(SlotType::Channel)) {
        "Which channel?".to_owned()
    } else if matches!(ty, Some(SlotType::App)) || (ty.is_none() && app_verb(&v)) {
        match v.is_empty() {
            true => "Which app?".to_owned(),
            false => format!("{v} which app?"),
        }
    } else if v.is_empty() {
        format!("Which {slot}?")
    } else {
        format!("{v} what?")
    };
    match heard {
        Some(h) if !h.trim().is_empty() => format!("{q} Heard \"{h}\"."),
        _ => q,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_name_what_is_missing_in_plain_words() {
        assert_eq!(
            question("quit", None, "object", None, None, &[]),
            "Quit which app?"
        );
        assert_eq!(
            question("open", None, "object", None, None, &[]),
            "Open which app?"
        );
        assert_eq!(
            question("switch to", None, "object", None, None, &[]),
            "Switch to which app?"
        );
        assert_eq!(
            question("message", None, "person", None, None, &[]),
            "Message who?"
        );
        assert_eq!(
            question("x", Some("send"), "text", Some(SlotType::String), None, &[]),
            "Say what?"
        );
        assert_eq!(
            question(
                "x",
                Some("message"),
                "to",
                Some(SlotType::Contact),
                None,
                &[]
            ),
            "Message who?"
        );
    }

    #[test]
    fn never_mind_and_yes_are_whole_answers() {
        assert!(is_never_mind("Never mind."));
        assert!(is_never_mind("cancel"));
        assert!(!is_never_mind("cancel my subscription"));
        assert!(is_yes("Yes"));
        assert!(!is_yes("yes chrome"));
    }
}
