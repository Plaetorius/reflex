//! Last check before a phrase replaces what the model heard.
//!
//! The helper may replace a final with one of the caller's phrases when the
//! audio fits it about as well (see `README.md`, "Preferring known
//! phrases"). This module undoes that replacement whenever it could change
//! the meaning of what was said. The matcher only sees the final text, so
//! a replacement that drops "don't" would bypass its negation rule.
//!
//! A phrase is refused when:
//! - what was heard (the final model's transcript, or the streaming
//!   model's last partial) contains a negation or correction marker
//!   ([`MARKERS`]) that the phrase does not contain;
//! - the phrase has fewer words than what was heard, not counting fillers
//!   ([`FILLERS`]): extra heard words mean it was not that command.
//!
//! [`MARKERS`] contains every word of `reflex_match::normalize::NEGATIONS`
//! (a test checks it) plus correction markers.

/// Negation and correction markers, as normalised words (lower case,
/// apostrophes removed: "don't" is `dont`). Multi-word markers such as "do
/// not" and "it's not" are covered by their `not`.
pub const MARKERS: &[&str] = &[
    // Negations (all of reflex_match::normalize::NEGATIONS).
    "not",
    "no",
    "nope",
    "never",
    "neither",
    "nor",
    "without",
    "un",
    "cannot",
    "stop",
    "cancel",
    // Contractions with n't.
    "dont",
    "doesnt",
    "didnt",
    "wont",
    "cant",
    "shouldnt",
    "wouldnt",
    "couldnt",
    "isnt",
    "arent",
    "wasnt",
    "werent",
    "havent",
    "hasnt",
    "hadnt",
    "mustnt",
    "neednt",
    "aint",
    // Corrections.
    "wait",
    "instead",
    "actually",
    "rather",
    "nevermind",
    "scratch",
    "undo",
];

/// Words that may be dropped when a phrase replaces what was heard.
pub const FILLERS: &[&str] = &[
    "uh", "uhh", "um", "umm", "uhm", "er", "erm", "hmm", "hm", "mm", "ah", "eh", "oh", "okay",
    "ok", "please", "the", "a", "an", "so", "just", "hey", "well",
];

/// Lower-case words, apostrophes removed, split on anything else that is
/// not a letter or digit.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\u{2019}', '\''], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Why the streaming model's last partial must win over the final model's
/// text, or `None` if it need not: the partial has a negation or
/// correction marker that the final text lacks. The two models can
/// disagree, and then the cautious reading is kept.
pub fn partial_wins(final_text: &str, partial: &str) -> Option<String> {
    let f = words(final_text);
    words(partial)
        .into_iter()
        .find(|w| MARKERS.contains(&w.as_str()) && !f.contains(w))
        .map(|w| format!("{w:?} is in the streaming partial and not in the final model's text"))
}

/// Why a phrase may not replace what was heard, or `None` if it may.
pub fn refuse(phrase: &str, heard: &str, partial: &str) -> Option<String> {
    let p = words(phrase);
    for source in [heard, partial] {
        for w in words(source) {
            if MARKERS.contains(&w.as_str()) && !p.contains(&w) {
                return Some(format!("{w:?} was heard and is not in the phrase"));
            }
        }
    }
    let content = words(heard)
        .into_iter()
        .filter(|w| !FILLERS.contains(&w.as_str()))
        .count();
    if content > p.len() {
        return Some(format!(
            "{content} words were heard, the phrase has {}",
            p.len()
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negations_and_corrections_keep_what_was_heard() {
        for (heard, phrase) in [
            ("Don't confirm.", "confirm"),
            ("Don't go ahead.", "go ahead"),
            ("No, don't.", "do it"),
            ("Do not close Brave.", "close Brave"),
            ("Don't open Slack.", "open Slack"),
            ("Never mind, open Slack", "open Slack"),
            ("Wait, close Mail", "close Mail"),
            ("It's not Safari", "Safari"),
            ("Open Notes instead", "open Notes"),
            ("Actually close Slack", "close Slack"),
            ("I can\u{2019}t open Slack", "open Slack"),
        ] {
            assert!(refuse(phrase, heard, "").is_some(), "{heard} -> {phrase}");
        }
        // In the partial only.
        assert!(refuse("confirm", "Confirm.", "don't confirm").is_some());
        // A marker the phrase itself contains is fine.
        assert_eq!(refuse("no", "No.", ""), None);
        assert_eq!(refuse("don't save", "Don't save.", ""), None);
    }

    #[test]
    fn a_partial_marker_the_final_lacks_wins() {
        assert!(partial_wins("Confirm.", "don't confirm").is_some());
        assert!(partial_wins("Close brave.", "do not close brave").is_some());
        assert!(partial_wins("Open Slack.", "wait open slack").is_some());
        assert_eq!(partial_wins("Don't confirm.", "don't confirm"), None);
        assert_eq!(partial_wins("Close brave.", "close brave"), None);
        assert_eq!(partial_wins("Close brave.", ""), None);
    }

    #[test]
    fn extra_heard_words_keep_what_was_heard() {
        assert!(refuse("switch to Safari", "Switch back to Safari.", "").is_some());
        assert!(refuse("open Slack", "Open Slack now.", "").is_some());
        assert!(refuse("open iTerm", "Open it up", "").is_some());
        // Fillers may go; misheard words may change.
        assert_eq!(refuse("close Slack", "Close the slick.", ""), None);
        assert_eq!(refuse("close Slack", "Um, close lark.", ""), None);
        assert_eq!(refuse("week view", "Weak view.", ""), None);
        assert_eq!(refuse("yes", "Yes.", ""), None);
        // Words were lost at the start: the phrase is longer.
        assert_eq!(refuse("close Slack", "slack.", ""), None);
    }

    #[test]
    fn markers_cover_the_matcher_negations() {
        for n in reflex_match::normalize::NEGATIONS {
            assert!(MARKERS.contains(n), "{n} missing from MARKERS");
        }
    }
}
