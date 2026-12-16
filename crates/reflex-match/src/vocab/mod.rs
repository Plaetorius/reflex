//! Vocabulary and alias correction of the final transcript (D35).
//!
//! Pure and synchronous: terms come in as data, corrections go out as data.
//! No I/O, no store, no model, no network.
//!
//! - [`spoken_forms`]: how a term may be said, from deterministic rules,
//!   run once when the term is added.
//! - [`Vocabulary`]: the terms indexed once, rebuilt when they change.
//! - [`Corrector::correct`]: aliases, then sound and spelling, on each final
//!   transcript, before matching.
//! - [`terms_on_screen`]: terms from the frontmost window, memory only.
//! - [`learn_from_success`], [`learn_from_user_correction`],
//!   [`reinforce`], [`undo`]: the aliases to store; the caller persists.
//! - [`control_request`]: "undo that" and close phrasings, a control
//!   request the app handles, never a routine.
//!
//! Phonetic keys and edit distance are this crate's own
//! ([`crate::phonetic`]): no new dependency.

mod control;
mod correct;
mod index;
mod learn;
mod screen;
mod spoken;

pub use control::{control_request, ControlRequest};
pub use correct::{Context, CorrectConfig, Corrected, Corrector};
pub use index::Vocabulary;
pub use learn::{
    learn_from_success, learn_from_user_correction, learns, reinforce, undo, UndoEffect,
    CONFIRMED_MATCH_START, RAISE_STEP, UNDONE_MATCH, UNDO_STEP, USER_CORRECTION_START,
};
pub use screen::{refresh_on_screen, terms_on_screen, MAX_SCREEN_TERMS, MAX_SCREEN_TERM_CHARS};
pub use spoken::{spoken_forms, MAX_SPOKEN_FORMS};

use crate::normalize::fold_numbers;

/// One transcript token as the corrector compares it: lower case, letters
/// and digits only.
pub(crate) fn norm_word(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Normalized words joined with no space, number words as digits.
pub(crate) fn compact(words: &[String]) -> String {
    fold_numbers(words.to_vec()).concat()
}
