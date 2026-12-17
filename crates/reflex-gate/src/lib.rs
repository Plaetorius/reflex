//! The deterministic safety gate of Reflex.
//!
//! [`WordGate`] implements [`reflex_types::SafetyGate`]. It decides whether an
//! action runs at once or after a confirmation with a short countdown, from a
//! multilingual list of words for irreversible actions, the routine's
//! declared risk, the secure-field flag and an advisory score. No model is
//! involved, so text injected on screen cannot steer a model into opening the
//! gate. All text is untrusted and goes through [`normalize`] first.
//!
//! What is scanned for risk words:
//!
//! - `target_label`, for every action;
//! - selector `title`, `title_contains` and `identifier` of `AxPress`,
//!   `AxFocus`, `AxSet`, `Click`, `PointerClick`, `Stroke` and a drag's
//!   source;
//! - a drag's drop target selector, against the risk words and the
//!   drop-target words ([`DROP_TARGET_WORDS`]: Trash, Corbeille, Outbox,
//!   AirDrop), reported as `drop:<word>`;
//! - the URL of `Open`, after `%XX` escapes are decoded;
//! - the name of a `Call`, its argument keys, and its argument values except
//!   under free-text keys ([`FREE_TEXT_KEYS`]: `text`, `body`, `message` and
//!   similar), whose values are message content like typed text;
//! - the item of `Choose`;
//! - for activating actions (`AxPress`, `Click`, `Choose`, a pointer click
//!   other than a native context-menu click, a drag, `return`, and `space`
//!   outside a text input), `context`: the text of the enclosing
//!   dialog, against the risk words and the dialog-only [`CONTEXT_WORDS`].
//!
//! Not scanned: text written by `Type` and the value of `AxSet` (a message may
//! say "send" freely), key chords of `Press` as text (the `delete` key is not a
//! delete action; the button a `return` lands on arrives as `target_label`),
//! and the app name of `Launch` and `Quit`. Key presses have their own rules
//! instead: a table of risky chords, `return` with an unknown effect, and
//! `space` on a control (see [`WordGate`]). Quitting an app is not on the
//! specification's list and is not treated as risky: macOS apps ask before
//! dropping unsaved work. A declared risk still confirms any of these.
//!
//! Identifiers, call names, argument keys and values, and URLs are also read
//! split at case changes, so `slack.chat.postMessage` contains `post`. Labels
//! are not, so `PayPal` does not read as `pay`.
#![forbid(unsafe_code)]

pub mod eval;
mod gate;
mod normalize;
mod surface;
mod words;

pub use gate::{
    is_button_like_role, is_return_like, is_text_input_role, WordGate, BUTTON_LIKE_ROLES,
    DEFAULT_ADVISORY_THRESHOLD, DEFAULT_COUNTDOWN_MS, NEWLINE_RETURN_BUNDLE_IDS, TEXT_INPUT_ROLES,
};
pub use normalize::{normalize, normalize_joined};
pub use surface::{Surface, WEB_AREA_ROLES, WEB_BUNDLE_IDS};
pub use words::{
    Concept, Lang, AFFIRMATIVE_WORDS, BACK_OUT_WORDS, COLUMN_HEADER_ROLES, CONTEXT_WORDS,
    DRAWING_ROLES, DROP_TARGET_WORDS, FREE_TEXT_KEYS, NAVIGATION_ROLES, REVERSIBLE_PHRASES,
    RISKY_CHORDS, RISK_WORDS, SAFE_CTRL_CHORDS, SECTION_NOUNS, TEXT_EDIT_CHORDS,
};
