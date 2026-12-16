//! What goes into a [`crate::Session`] and what comes out of it.

use reflex_types::{ExecMode, TranscriptEvent};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// One input event for the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A typed request, submitted whole. Its end is the moment it arrives.
    Typed(String),
    /// The talk key went down: open the microphone and start a request.
    TalkDown,
    /// The talk key came up: the end-of-utterance signal.
    TalkUp,
    /// The talk key was used as part of a shortcut (another key was pressed
    /// while it was held): drop the utterance, run nothing.
    TalkCancel,
    /// One event from the transcriber.
    Transcript(TranscriptEvent),
    /// A final from a transcriber that may replace what it heard with a
    /// known phrase, with what it really heard for that final, read when
    /// the final arrived.
    Heard(TranscriptEvent, Raw),
    /// The transcriber's channel of the utterance with this number closed.
    TranscriptClosed(u64),
    /// Switch between dry run and real input.
    SetMode(ExecMode),
    /// Load the routes again.
    Reload,
    /// "Undo that": revert the last correction of a transcript.
    Undo,
    /// The user edited the last transcript into this text: learn the
    /// change as a correction, then run it.
    Edit(String),
    /// An app's menus were read in the background: put their routines in
    /// use, between requests.
    MenusScanned,
    /// Stop the session loop.
    Shutdown,
}

/// What the recognizer really heard for one final, before any known
/// phrase replaced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Raw {
    /// The raw text: equal to the final when nothing replaced it.
    Known(String),
    /// Not known (the recognizer did not say). The final may have been
    /// replaced: it never counts as a yes, and the matcher is not given it.
    Unknown,
}

/// What the session is doing, for the status item and the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Waiting for a request.
    Idle,
    /// The talk key is held and the microphone is open.
    Listening,
    /// The request ended and is being carried out.
    Working,
    /// The request reached its goal (or, in dry run, was fully shown).
    Done {
        /// Time-to-done in milliseconds, when it was measured.
        ms: Option<u64>,
        /// True in dry run: nothing was delivered.
        dry_run: bool,
    },
    /// The request did not reach its goal, with a short reason.
    Failed(String),
    /// The user stopped it (Esc twice, or the stop menu item).
    Stopped,
}

impl Status {
    /// One short line for the overlay and the CLI.
    pub fn line(&self) -> String {
        match self {
            Status::Idle => "Ready".into(),
            Status::Listening => "Listening".into(),
            Status::Working => "Working".into(),
            Status::Done { ms, dry_run } => {
                let what = if *dry_run { "Dry run done" } else { "Done" };
                match ms {
                    Some(ms) => format!("{what} in {ms} ms"),
                    None => what.into(),
                }
            }
            Status::Failed(why) => format!("Failed: {why}"),
            Status::Stopped => "Stopped".into(),
        }
    }

    /// True when a request just ended.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Status::Done { .. } | Status::Failed(_) | Status::Stopped
        )
    }
}

/// One event for the user interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    /// The state changed.
    Status(Status),
    /// The live partial transcript while the key is held.
    Partial(String),
    /// The final transcript after vocabulary correction, in pieces; the
    /// corrected ones carry what was heard.
    Corrected(Vec<crate::vocab::Piece>),
    /// The intended outcome, as soon as the request is recognized and
    /// before any action.
    Intended(String),
    /// A question for one missing slot. Nothing ran.
    Ask(String),
    /// Text from the fallback model.
    Reply(String),
    /// A step, shown in dry run ("would ...") or as it runs.
    Step(String),
    /// Anything else the user should know.
    Notice(String),
    /// The execution mode changed.
    Mode(ExecMode),
}

/// Where the session sends its events. Called on the session's thread; it
/// must not block for long.
pub type EventSink = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// An [`EventSink`] that sends into a channel. A closed channel drops the
/// event.
pub fn channel_sink(tx: Sender<UiEvent>) -> EventSink {
    Arc::new(move |e| {
        let _ = tx.send(e);
    })
}
