//! The Reflex test app: a small app with known elements, so every test can
//! run without touching a real app.
//!
//! The fixture has two faces that share one state machine, [`FixtureModel`]:
//!
//! - [`FixtureWorld`], a thread-safe headless model that implements
//!   [`reflex_types::AxSource`] and [`reflex_types::InputSink`] in memory.
//!   Tests of other packages hand the same world to a checker and an executor.
//! - The `fixture-app` binary, a native AppKit window (macOS only) whose
//!   controls carry the same roles, titles and identifiers.
//!
//! The contract both follow is the "fixture contract" table in `docs/PLAN.md`.
//! Every identifier and fixed string of that contract is exported here, so
//! other crates never retype them.
#![forbid(unsafe_code)]

mod model;
mod world;

pub use model::{
    Capabilities, Contact, Element, FixtureModel, Focus, SentMessage, CONTACTS, REACTION_CELLS,
};
pub use world::{FixtureWorld, LogEntry, REDACTED};

/// Short app id of the fixture, as used in [`reflex_types::AppId`].
pub const APP_ID: &str = "fixture";

/// Bundle identifier of the native fixture app.
pub const BUNDLE_ID: &str = "dev.reflex.fixture";

/// URL scheme the fixture registers and handles.
pub const URL_SCHEME: &str = "reflexfixture";

/// Name of the API call the headless model offers.
pub const SEND_MESSAGE_CALL: &str = "fixture.send_message";

/// Argument of [`SEND_MESSAGE_CALL`] naming the contact, for example `U3`.
pub const ARG_USER_ID: &str = "user_id";

/// Argument of [`SEND_MESSAGE_CALL`] holding the message text.
pub const ARG_TEXT: &str = "text";

/// Window title when no conversation is open. With a conversation open the
/// title is `Fixture - <contact name>`.
pub const WINDOW_TITLE: &str = "Fixture";

/// Accessibility identifiers of every element in the contract.
pub mod ids {
    /// The main window.
    pub const WINDOW: &str = "main";
    /// The search text field.
    pub const SEARCH: &str = "search";
    /// The results list.
    pub const RESULTS: &str = "results";
    /// The message text field.
    pub const MESSAGE: &str = "message";
    /// The Send button.
    pub const SEND: &str = "send";
    /// The transcript list.
    pub const TRANSCRIPT: &str = "transcript";
    /// The Delete button, which clears the transcript.
    pub const DELETE: &str = "delete";
    /// The Cancel button, which closes the conversation.
    pub const CANCEL: &str = "cancel";
    /// The secure password field.
    pub const PASSWORD: &str = "password";
    /// The Mute checkbox.
    pub const MUTE: &str = "mute";
    /// The status label.
    pub const STATUS: &str = "status";
    /// Prefix of a result row identifier, followed by the user id.
    pub const RESULT_ROW_PREFIX: &str = "result-";
    /// Prefix of a transcript row identifier, followed by the zero-based
    /// position of the message in the transcript.
    pub const TRANSCRIPT_ROW_PREFIX: &str = "transcript-";

    /// The reaction grid group.
    pub const REACTION: &str = "reaction";
    /// The reaction counter label.
    pub const REACTION_COUNT: &str = "reaction-count";
    /// Prefix of a reaction cell identifier, followed by its index `0..9`.
    pub const CELL_PREFIX: &str = "cell-";

    /// Identifier of reaction cell `index`, for example `cell-4`.
    pub fn cell(index: usize) -> String {
        format!("{CELL_PREFIX}{index}")
    }

    /// Identifier of the result row for a user id, for example `result-U1`.
    pub fn result_row(user_id: &str) -> String {
        format!("{RESULT_ROW_PREFIX}{user_id}")
    }

    /// Identifier of the transcript row at a zero-based position.
    pub fn transcript_row(position: usize) -> String {
        format!("{TRANSCRIPT_ROW_PREFIX}{position}")
    }
}

/// Fixed titles of the contract's buttons and checkbox.
pub mod titles {
    /// Title of the Send button.
    pub const SEND: &str = "Send";
    /// Title of the Delete button.
    pub const DELETE: &str = "Delete";
    /// Title of the Cancel button.
    pub const CANCEL: &str = "Cancel";
    /// Title of the Mute checkbox.
    pub const MUTE: &str = "Mute";
    /// Title of the one enabled reaction cell. The others have an empty title.
    pub const TARGET: &str = "Target";
}

/// The fixture's app id as a [`reflex_types::AppId`].
pub fn app_id() -> reflex_types::AppId {
    reflex_types::AppId::from(APP_ID)
}
