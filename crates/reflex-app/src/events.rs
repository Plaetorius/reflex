//! What goes into a [`crate::Session`] and what comes out of it.

use reflex_types::{ExecMode, TranscriptEvent, TranscriptUpdate};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// What a request from the engine socket asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteWhat {
    /// A typed request.
    Text(String),
    /// A replay of a stored request (always a dry run): its id and what the
    /// log holds for it.
    Replay(String, crate::replay::Stored),
}

/// Tells the socket why the session refused its request (it never started,
/// so no final status comes).
pub type Refused = Arc<dyn Fn(String) + Send + Sync>;

/// A request from the engine socket (see [`crate::socket`]).
#[derive(Clone)]
pub struct RemoteRequest {
    /// What it asks for.
    pub what: RemoteWhat,
    /// Real input asked for and allowed by the engine. The session's mode
    /// still applies: in dry run it is a dry run.
    pub real: bool,
    /// Called instead of running it.
    pub refused: Refused,
    /// Set when the user took over before the session got to it: it is
    /// dropped without a word (the socket already said so).
    pub withdrawn: Arc<std::sync::atomic::AtomicBool>,
    /// Called by the session when it begins this request: from then on its
    /// messages are the socket's.
    pub started: Arc<dyn Fn() + Send + Sync>,
    /// Called for each confirmation declined for it.
    pub declined: crate::session::DeclineReport,
}

impl std::fmt::Debug for RemoteRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteRequest")
            .field("what", &self.what)
            .field("real", &self.real)
            .finish_non_exhaustive()
    }
}

/// Equal when they ask for the same thing (the callback is not compared).
impl PartialEq for RemoteRequest {
    fn eq(&self, other: &Self) -> bool {
        self.what == other.what && self.real == other.real
    }
}

impl Eq for RemoteRequest {}

impl Input {
    /// An input that starts or carries a request of the user's (typed,
    /// spoken, hands-free, an edit, an undo, a replay from the shell): the
    /// engine socket starts nothing while one is queued.
    pub fn is_user_request(&self) -> bool {
        matches!(
            self,
            Input::Typed(_)
                | Input::TalkDown
                | Input::TalkUp
                | Input::HandsFree(_)
                | Input::Edit(_)
                | Input::Undo
                | Input::Replay(..)
        )
    }
}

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
    /// The transcriber's channel of the utterance with this number closed.
    TranscriptClosed(u64),
    /// One event from the transcriber, of the utterance with this number:
    /// dropped when a newer press replaced that utterance (barge-in), so
    /// late words of a replaced press never reach the new one.
    TranscriptOf(u64, TranscriptEvent),
    /// The session's own timer, for "Start before I finish speaking" (see
    /// [`crate::early`]): the match first seen with this number, in the
    /// utterance with this number, may have held long enough to start.
    EarlyCheck(u64, u64),
    /// Switch between dry run and real input.
    SetMode(ExecMode),
    /// Load the routes again.
    Reload,
    /// "Undo that": revert the last correction of a transcript.
    Undo,
    /// The user edited the last transcript into this text: learn the
    /// change as a correction, then run it.
    Edit(String),
    /// Run a stored request again as a dry run (see [`crate::replay`]):
    /// its id and what the log holds for it.
    Replay(String, crate::replay::Stored),
    /// The user closed the drawings: stop following the loop and the
    /// shapes (the shell already took them away).
    DrawingsClosed,
    /// A request from the engine socket (see [`crate::socket`]).
    Remote(RemoteRequest),
    /// One event of a hands-free utterance that said the wake phrase (end
    /// of utterance, optional `Heard`, final; never a partial). It starts a
    /// spoken request as a press would and goes through the same matcher
    /// and gate; dropped while a press is in progress.
    HandsFree(TranscriptEvent),
    /// An app's menus were read in the background: put their routines in
    /// use, between requests.
    MenusScanned,
    /// A setting changed from the Settings window (see [`crate::settings`]):
    /// applied between requests.
    Setting(crate::settings::SessionSetting),
    /// Start practice mode (see [`crate::practice`]).
    PracticeStart,
    /// Start practice mode with the "Short commands" set
    /// ([`crate::practice::short_list`]).
    PracticeShortCommands,
    /// Move to the next practice phrase without a take.
    PracticeSkip,
    /// Stop practice mode; normal behaviour resumes.
    PracticeStop,
    /// Reflex's own voice is playing (`true`) or has stopped: while it
    /// plays the microphone stays closed, so Reflex never transcribes
    /// itself. A press still being heard is dropped.
    Speaking(bool),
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

/// Pairs each final with the recognizer's own text for it: the
/// `Heard` sent just before that final. A `Heard` serves one final only; a
/// new partial (a new utterance) drops one no final took.
#[derive(Debug, Clone, Default)]
pub struct RawPairing {
    phrases_active: bool,
    heard: Option<String>,
}

impl RawPairing {
    /// `phrases_active`: a phrase list is set for this transcriber, so a
    /// final with no `Heard` before it may have been replaced and its raw
    /// text is [`Raw::Unknown`]. Without one a final is its own raw text.
    pub fn new(phrases_active: bool) -> Self {
        Self {
            phrases_active,
            heard: None,
        }
    }

    /// Takes one update. For a final, its raw text; `None` otherwise.
    pub fn feed(&mut self, update: &TranscriptUpdate) -> Option<Raw> {
        match update {
            TranscriptUpdate::Heard(h) => {
                self.heard = Some(h.clone());
                None
            }
            TranscriptUpdate::Partial(_) => {
                self.heard = None;
                None
            }
            TranscriptUpdate::EndOfUtterance => None,
            TranscriptUpdate::Final { text: t, .. } => Some(match self.heard.take() {
                Some(h) => Raw::Known(h),
                None if self.phrases_active => Raw::Unknown,
                None => Raw::Known(t.clone()),
            }),
        }
    }

    /// Forgets a `Heard` no final took (a new press).
    pub fn reset(&mut self) {
        self.heard = None;
    }
}

#[cfg(test)]
mod raw_tests {
    use super::*;

    fn fin(t: &str) -> TranscriptUpdate {
        TranscriptUpdate::final_text(t)
    }
    fn heard(t: &str) -> TranscriptUpdate {
        TranscriptUpdate::Heard(t.into())
    }

    #[test]
    fn a_heard_pairs_with_the_final_after_it_and_only_that_one() {
        let mut p = RawPairing::new(true);
        assert_eq!(p.feed(&TranscriptUpdate::EndOfUtterance), None);
        assert_eq!(p.feed(&heard("don't confirm")), None);
        assert_eq!(
            p.feed(&fin("confirm")),
            Some(Raw::Known("don't confirm".into()))
        );
        // Stale: not reused for a later final.
        assert_eq!(p.feed(&fin("yes")), Some(Raw::Unknown));
    }

    #[test]
    fn two_finals_each_take_their_own_heard() {
        let mut p = RawPairing::new(true);
        p.feed(&heard("a"));
        assert_eq!(p.feed(&fin("x")), Some(Raw::Known("a".into())));
        p.feed(&heard("b"));
        assert_eq!(p.feed(&fin("y")), Some(Raw::Known("b".into())));
    }

    #[test]
    fn a_final_with_no_heard_is_unknown_only_while_phrases_are_active() {
        assert_eq!(RawPairing::new(true).feed(&fin("yes")), Some(Raw::Unknown));
        assert_eq!(
            RawPairing::new(false).feed(&fin("yes")),
            Some(Raw::Known("yes".into()))
        );
    }

    #[test]
    fn a_heard_no_final_took_is_dropped_by_a_new_utterance_or_press() {
        let mut p = RawPairing::new(true);
        p.feed(&heard("yes"));
        p.feed(&TranscriptUpdate::Partial("no".into()));
        assert_eq!(p.feed(&fin("no")), Some(Raw::Unknown));
        p.feed(&heard("yes"));
        p.reset();
        assert_eq!(p.feed(&fin("yes")), Some(Raw::Unknown));
    }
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
        /// The intended outcome last shown, for the dry-run line.
        what: Option<String>,
    },
    /// The request did not reach its goal, with a short reason.
    Failed(String),
    /// The user stopped it (Esc twice, or the stop menu item).
    Stopped,
    /// A press ended with no words (silence, or only punctuation or a
    /// filler): nothing was matched or run. Not a failure: shown neutral.
    NothingHeard,
}

/// The line of [`Status::NothingHeard`].
pub const NOTHING_HEARD: &str = "Didn't hear anything";

impl Status {
    /// One short line for the overlay and the CLI.
    pub fn line(&self) -> String {
        match self {
            Status::Idle => "Ready".into(),
            Status::Listening => "Listening".into(),
            Status::Working => "Working".into(),
            // A success shows no text: it is one step of a continuing
            // loop, not a result. Never the time it took (that stays in the
            // records). A dry run says what was not done, in any sentence's
            // own words.
            Status::Done { dry_run: false, .. } => String::new(),
            Status::Done {
                dry_run: true,
                what,
                ..
            } => match what {
                Some(w) => format!("Dry run: {w} (not done)"),
                None => "Dry run: nothing done".into(),
            },
            Status::Failed(why) => format!("Failed: {why}"),
            Status::Stopped => "Stopped".into(),
            Status::NothingHeard => NOTHING_HEARD.into(),
        }
    }

    /// True when a request just ended.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Status::Done { .. } | Status::Failed(_) | Status::Stopped | Status::NothingHeard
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
    /// The user's own final words, as heard (a typed request as typed),
    /// on every final before the intended outcome: `parts` are the
    /// corrected pieces when a correction changed something, else empty.
    Heard {
        /// The words as heard.
        text: String,
        /// The corrected pieces, or empty.
        parts: Vec<crate::vocab::Piece>,
    },
    /// The intended outcome, as soon as the request is recognized and
    /// before any action.
    Intended(String),
    /// A question for one missing slot. Nothing ran.
    Ask(String),
    /// An answer, not an action: a question answered locally (see
    /// [`crate::reply`]) or the fallback model's text.
    Reply {
        /// Numbers the replies of this session, for the shell's speech.
        id: u64,
        /// The text.
        text: String,
        /// The shell may speak it.
        speak: bool,
    },
    /// A step, shown in dry run ("would ...") or as it runs.
    Step(String),
    /// Anything else the user should know.
    Notice(String),
    /// The execution mode changed.
    Mode(ExecMode),
    /// Practice mode's state changed (see [`crate::practice`]).
    Practice(crate::practice::PracticeState),
    /// A live step is about to act on this element: for the shell's drawn
    /// cursor only, never for a log or a record.
    Pointer(PointerTarget),
    /// The request that showed a pointer ended: hide it.
    PointerHide,
    /// Show-me: the element the next step presses (never stored or
    /// logged), and where the step is in its route.
    Annotate {
        /// The element.
        target: PointerTarget,
        /// From 1.
        step: usize,
        /// Steps in the route.
        total: usize,
    },
    /// Show-me: the next step is a menu command, shown as its path only.
    AnnotateMenu {
        /// The menu path, menu first.
        path: Vec<String>,
        /// From 1.
        step: usize,
        /// Steps in the route.
        total: usize,
    },
    /// Show-me is over for this request.
    AnnotateClear,
    /// "Draw around …": loop yarn round this part of the screen (what can
    /// be seen of the element), for `hold_ms`. Never stored or logged.
    Circle {
        /// What can be seen of the element.
        frame: CircleFrame,
        /// The element's label (never a secure value).
        label: Option<String>,
        /// How long the loop stays, in milliseconds.
        hold_ms: u64,
    },
    /// The element a loop is held round moved or changed size: move the
    /// loop there without drawing it again.
    CircleMove(CircleFrame),
    /// Take the loop away: its element went away or left the screen, or
    /// the request was stopped.
    CircleClear,
    /// A shape to draw round (or at) an element and hold (see
    /// [`crate::shapes`]). Never stored or logged.
    Shape(Shape),
    /// A held shape's element moved: the shape's new frame (an arrow's
    /// end moves with it).
    ShapeMove {
        /// The shape.
        id: String,
        /// Its new frame.
        frame: CircleFrame,
    },
    /// Take a shape away, or every shape (`None`).
    ShapeClear(Option<String>),
    /// Hands-free listening is on or off now.
    Listening(bool),
}

/// A shape's kind (`shape` on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    /// A box round the element.
    Box,
    /// A loop round the element.
    Circle,
    /// An arrow from the frame to (`to_x`, `to_y`).
    Arrow,
    /// A label on the element.
    Label,
}

/// One shape (see [`UiEvent::Shape`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// Its id, for `shape_move` and `shape_clear`.
    pub id: String,
    /// What is drawn.
    pub kind: ShapeKind,
    /// The element's visible frame; for an arrow, where it starts.
    pub frame: CircleFrame,
    /// An arrow's head.
    pub to: Option<(f64, f64)>,
    /// The text shown with it (a label's text, or the element's label).
    pub label: Option<String>,
    /// Its number (1 and up), when several are numbered.
    pub number: Option<u32>,
    /// How long it stays, in milliseconds.
    pub hold_ms: u64,
}

impl Eq for Shape {}

/// A frame for a loop, in global screen points (origin top left of the
/// main display), as [`PointerTarget`]'s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CircleFrame {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

// Frames read from the screen are never NaN; equality is for tests.
impl Eq for CircleFrame {}

impl CircleFrame {
    /// The frame of `f`.
    pub fn of(f: reflex_ax::Frame) -> CircleFrame {
        CircleFrame {
            x: f.x,
            y: f.y,
            w: f.w,
            h: f.h,
        }
    }
}

/// Where a live step is about to act, for the shell's drawn cursor: the
/// element's frame in global screen points (origin top left of the main
/// display), what the step does, and the control's title when it may be
/// shown (never for a secure field, never typed text or a value).
#[derive(Debug, Clone, PartialEq)]
pub struct PointerTarget {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
    /// What the step does there.
    pub action: crate::protocol::PointerAction,
    /// The control's title, when known and not secure.
    pub label: Option<String>,
}

// A frame read from the screen is never NaN in practice; equality is only
// used to compare events in tests.
impl Eq for PointerTarget {}

impl PointerTarget {
    /// The pointer for a press or click hint, or `None` otherwise or when it has no frame (a position
    /// is never made up). A secure field's title is never sent.
    pub fn of(hint: &reflex_act::TargetHint) -> Option<PointerTarget> {
        use crate::protocol::PointerAction as P;
        use reflex_act::TargetAction as T;
        // Only a press or click of a control is shown: typing and focus
        // changes need no pointer. A control with no size is not on screen
        // (an item of a closed menu), so it is not shown either.
        let action = match hint.action {
            T::Press => P::Press,
            T::Click => P::Click,
            T::Type | T::Focus => return None,
        };
        // Nothing ever points at the menu bar or into a menu, open or not:
        // a menu command is shown as its path, as text (show-me).
        let menu_role = hint.role.as_deref().is_some_and(|r| {
            let r = r.trim_start_matches("AX");
            ["MenuBar", "MenuBarItem", "Menu", "MenuItem"]
                .iter()
                .any(|m| r.eq_ignore_ascii_case(m))
        });
        if menu_role {
            return None;
        }
        let f = hint.frame.filter(|f| f.w > 0.0 && f.h > 0.0)?;
        Some(PointerTarget {
            x: f.x,
            y: f.y,
            w: f.w,
            h: f.h,
            action,
            label: if hint.secure {
                None
            } else {
                hint.title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
            },
        })
    }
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

/// What the hands-free side of the recognizer says to `serve`.
#[derive(Debug, Clone, PartialEq)]
pub enum HandsFree {
    /// The microphone is open without the key (`true`) or not.
    Listening(bool),
    /// One event of an utterance that said the wake phrase.
    Transcript(TranscriptEvent),
    /// Hands-free turned itself off (it could not record), and why.
    Stopped(String),
}
