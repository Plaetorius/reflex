//! The `reflex serve` protocol: JSON lines on stdin and stdout between the
//! engine and the Swift menu-bar shell.
//!
//! One JSON object per line, UTF-8, `\n` ended. Every object has a `type`.
//! The engine speaks first with [`Out::Hello`], which carries
//! [`PROTOCOL_VERSION`]; a shell that does not know that version shows an
//! error and stops the child. Unknown or malformed lines from the shell are
//! answered with [`Out::Error`] and otherwise ignored. Nothing goes over a
//! socket or the network. The full description, with examples, is in the
//! crate README ("The serve protocol").
//!
//! The outbound messages are the session's [`UiEvent`]s one for one, plus the
//! hello, the confirm prompt, spend figures, errors and the goodbye.

use crate::events::{Status, UiEvent};
use reflex_types::ExecMode;
use serde::{Deserialize, Serialize};

/// The protocol version in [`Out::Hello`]. Raised on any change a peer
/// written for the previous version would misread.
pub const PROTOCOL_VERSION: u32 = 1;

/// How long a prompt must have been fully shown before a yes counts: the
/// shell ignores Return and clicks earlier (`ConfirmPrompt.guardTime`, the
/// same number, checked by a test), and the engine refuses a spoken yes
/// whose talk key went down earlier.
pub const CONFIRM_GUARD: std::time::Duration = std::time::Duration::from_millis(500);

/// Dry run or real input, as the shell shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Nothing is delivered. The default.
    DryRun,
    /// Real input is delivered. The shell shows a visible indicator.
    Real,
}

impl From<ExecMode> for Mode {
    fn from(m: ExecMode) -> Self {
        match m {
            ExecMode::DryRun => Mode::DryRun,
            ExecMode::Background | ExecMode::Drive => Mode::Real,
        }
    }
}

impl From<Mode> for ExecMode {
    fn from(m: Mode) -> Self {
        match m {
            Mode::DryRun => ExecMode::DryRun,
            Mode::Real => ExecMode::Drive,
        }
    }
}

/// The state part of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for a request.
    Idle,
    /// The talk key is held.
    Listening,
    /// The request is being carried out.
    Working,
    /// The request reached its goal (or, in dry run, was fully shown).
    Done,
    /// The request did not reach its goal.
    Failed,
    /// The user stopped it.
    Stopped,
}

/// Whether speech input can be used. Speech is optional: typed requests
/// work in every state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechState {
    /// Not offered (`--target fixture`).
    Off,
    /// The helper started and the models are loading.
    Loading,
    /// The talk key works.
    Ready,
    /// No helper, no models or no microphone permission.
    Unavailable,
}

/// The speech status, for a line in the menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechInfo {
    /// The state.
    pub state: SpeechState,
    /// One line to show ("Speech: off (no speech helper); typing works").
    pub line: String,
}

/// The talk key the shell should watch, from `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalkKeyInfo {
    /// Its name in `config.yaml` (`right_option`, ...).
    pub name: String,
    /// The macOS virtual key code of the key.
    pub keycode: u16,
}

/// The engine process's own permissions, read in that process (the shell's
/// view can differ: macOS grants each executable separately).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// Accessibility: reading and acting on apps.
    pub accessibility: bool,
    /// Input Monitoring: watching Esc twice to stop.
    pub input_monitoring: bool,
}

/// The shortcut that brings up the command field, from `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandKeyInfo {
    /// Its canonical name (`option+space`).
    pub name: String,
    /// The macOS virtual key code of the key.
    pub keycode: u16,
    /// The modifiers: `command`, `option`, `control`, `shift`.
    pub modifiers: Vec<String>,
}

impl From<&crate::config::CommandKey> for CommandKeyInfo {
    fn from(k: &crate::config::CommandKey) -> Self {
        CommandKeyInfo {
            name: k.name(),
            keycode: k.keycode,
            modifiers: k.modifiers.iter().map(|m| m.name().to_owned()).collect(),
        }
    }
}

/// Where and how long the overlay line shows, from `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayInfo {
    /// `top` or `bottom` of the main screen.
    pub position: String,
    /// How long a result stays before it fades, in milliseconds.
    pub linger_ms: u64,
}

/// One piece of a corrected transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectedPart {
    /// The text, spaces included.
    pub text: String,
    /// For a corrected piece, what the speech model wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
}

/// The engine's settings, for the Settings window: the five the shell can
/// change with [`In::SetSetting`], and three figures for information.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsInfo {
    /// Keep each talk-key press's audio and transcript on this Mac.
    pub keep_audio: bool,
    /// Keep the request text in the request log.
    pub log_text: bool,
    /// Use routines read from app menus.
    pub menus_enabled: bool,
    /// The cloud fallback for unmatched requests is configured.
    pub fallback_enabled: bool,
    /// The shortest countdown of a confirm prompt, in milliseconds.
    pub confirm_countdown_ms: u64,
    /// The engine sends where a live step acts (`pointer`).
    #[serde(default = "default_true")]
    pub show_cursor: bool,
    /// Routines are learned from step-planned requests (`learn.enabled`).
    #[serde(default)]
    pub learn_enabled: bool,
    /// The pause after each step: `deliberate`, `balanced` or `fast`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_mode: Option<String>,
    /// Real input acts inside the app, the pointer left alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_mode: Option<bool>,
    /// `tier2.enabled`: tier 2, the local decision model. Only in a build
    /// with its runtime; absent otherwise (the switch stays disabled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier2_enabled: Option<bool>,
    /// Show each step before it acts: the element pointed at, a menu
    /// command as its path in the pill (`annotate`, `annotate_menu`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_me: Option<bool>,
    /// Compare short presses with the user's own sound exemplars
    /// (vectors only, kept on this Mac).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_match_enabled: Option<bool>,
    /// `act_early`: start a clear, safe request before the key is
    /// released ("Start before I finish speaking").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act_early: Option<bool>,
    /// `mic_device`: the microphone's device id; empty for the system
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device: Option<String>,
    /// `mic_muted`: nothing is captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_muted: Option<bool>,
    /// `hands_free`: listening without the key for the wake phrase.
    /// `false` also when it turned itself off (it could not record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hands_free: Option<bool>,
    /// `instructions`: the planner's custom instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// `app_notes`: the planner's note per app, by bundle id (set one
    /// with the key `app_note`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_notes: Option<std::collections::BTreeMap<String, String>>,
    /// `plan_memory`: the planner sees the last few requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_memory: Option<bool>,
    /// `pick_auto_run`: a safe model pick runs without "Did you mean …?".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_auto_run: Option<bool>,
    /// `ocr_locate`: read the front window's text when a locate request
    /// finds nothing. Absent in a build that cannot read the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_locate: Option<bool>,
    /// What the user asked Reflex to remember (`preferences.yaml`, see
    /// [`crate::prefs`]): nicknames, default apps, free text. Never sent
    /// over the engine socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferences: Option<Box<crate::prefs::Preferences>>,
    /// `fallback_provider`: `none`, `anthropic` or `openai_compatible`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_provider: Option<String>,
    /// The OpenAI-compatible server (`openai_*` keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai: Option<OpenAiInfo>,
    /// How many presses are kept. Absent when the folder cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<u64>,
    /// Fallback spend today (UTC), from the spend guard's ledger. Absent
    /// when the ledger cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_today_usd: Option<f64>,
    /// Fallback spend this month (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_month_usd: Option<f64>,
}

fn default_true() -> bool {
    true
}

/// A message from the engine to the shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Out {
    /// First message. Says the protocol version and the settings the shell
    /// needs.
    Hello {
        /// [`PROTOCOL_VERSION`].
        protocol: u32,
        /// The engine's crate version.
        version: String,
        /// The starting mode. Dry run unless `--real` or `config.yaml` said
        /// otherwise.
        mode: Mode,
        /// The talk key.
        talk_key: TalkKeyInfo,
        /// The command field's shortcut (added in version 1, optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_key: Option<Box<CommandKeyInfo>>,
        /// The overlay settings.
        overlay: OverlayInfo,
        /// Fallback spend figures, when a fallback is configured.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spend: Option<String>,
        /// Things the user should know from the start (speech missing,
        /// known gaps).
        #[serde(default)]
        notes: Vec<String>,
        /// The user routes folder, for "Open routes folder".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routes_dir: Option<String>,
        /// The request log, for "Open log".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log_file: Option<String>,
        /// The engine process's permissions at start (added in version 1,
        /// optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<Permissions>,
        /// Speech status at start (added in version 1, optional: a shell
        /// that ignores it still gets the same text in `notes`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speech: Option<SpeechInfo>,
    },
    /// The state changed. `line` is ready to show.
    Status {
        /// The state.
        state: State,
        /// One line for the overlay: empty on `done` (a success shows no
        /// text), "Dry run: <intended> (not done)", "Failed: why". Never
        /// a time: that is in `ms` (data) and the records only.
        line: String,
        /// Time-to-done in milliseconds, on `done` when measured.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ms: Option<u64>,
        /// On `done`: true when nothing was delivered (dry run).
        #[serde(default)]
        dry_run: bool,
        /// On `failed`: the reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The live partial transcript.
    Partial {
        /// The words so far.
        text: String,
    },
    /// The final transcript after vocabulary correction. `text` is the
    /// whole line; `parts` are its pieces in order, and a corrected piece
    /// carries what was heard, so the shell can mark it.
    Corrected {
        /// The corrected transcript.
        text: String,
        /// Its pieces.
        parts: Vec<CorrectedPart>,
    },
    /// The user's own final words (a typed request as typed), sent on
    /// every final before `corrected` and `intended`, so the shell can
    /// show them beside the intended outcome. `parts` has the `corrected`
    /// shape, and is left out when nothing was corrected.
    Heard {
        /// The words as heard.
        text: String,
        /// The corrected pieces, when a correction changed something.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<CorrectedPart>,
    },
    /// The intended outcome, before any action.
    Intended {
        /// The sentence.
        text: String,
    },
    /// A question for one missing slot. Nothing ran.
    Ask {
        /// The question.
        text: String,
    },
    /// An answer, not an action: a question answered locally ("what time
    /// is it") or the fallback model's text. `speak`: the shell may say
    /// it aloud. `id` numbers the replies of this engine.
    Reply {
        /// Numbers the replies.
        #[serde(default)]
        id: u64,
        /// The text.
        text: String,
        /// The shell may speak it.
        #[serde(default)]
        speak: bool,
    },
    /// A step, "would ..." in dry run.
    Step {
        /// The step.
        text: String,
    },
    /// Anything else the user should know.
    Notice {
        /// The notice.
        text: String,
    },
    /// The mode changed.
    Mode {
        /// The new mode.
        mode: Mode,
    },
    /// Ask the user to confirm an action. Answer with [`In::Confirm`] and
    /// the same id before `countdown_ms` runs out; no answer is a no.
    Confirm {
        /// Matches the answer to the question.
        id: u64,
        /// What will happen, in a plain sentence.
        description: String,
        /// Why the gate asks.
        reasons: Vec<String>,
        /// How long the prompt stays, in milliseconds.
        countdown_ms: u64,
    },
    /// The prompt with this id is over: answered, timed out (a no) or
    /// cancelled. The shell hides it.
    ConfirmClosed {
        /// The prompt.
        id: u64,
        /// The answer the engine used. Never true unless the shell sent yes,
        /// or the user said a yes word with the talk key once the prompt
        /// had been fully shown for [`CONFIRM_GUARD`].
        confirmed: bool,
        /// `answered` (by the shell or by voice), `timed_out` or
        /// `cancelled`.
        reason: String,
    },
    /// Fallback spend figures (answer to [`In::Spend`]).
    Spend {
        /// "spent today $0.02 of $1.00, this month ...".
        line: String,
    },
    /// A line from the shell could not be used.
    Error {
        /// What was wrong.
        message: String,
    },
    /// Last message before the engine exits.
    Bye,
    /// The answer to [`In::CheckPermissions`]: the engine process's
    /// permissions, read at that moment. Added in version 1.
    Permissions {
        /// What the engine process has.
        permissions: Permissions,
    },
    /// The speech status changed (models loaded, or failed to). Added in
    /// version 1; a `notice` with the same line is sent too, for a shell
    /// that does not know this message.
    Speech {
        /// The state.
        state: SpeechState,
        /// One line to show.
        line: String,
    },
    /// The engine's settings: the answer to [`In::GetSettings`] and to
    /// every [`In::SetSetting`], applied or not. Added in version 1.
    Settings {
        /// The full state.
        settings: SettingsInfo,
    },
    /// The element a live step is about to act on, for the shell's drawn
    /// cursor: its frame in global screen points, origin at the top left of
    /// the main display. `label` is the control's role or title only,
    /// never typed text or a secure field's value.
    Pointer {
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
        /// What the step does there.
        action: PointerAction,
        /// The control's role or title, when known.
        label: Option<String>,
    },
    /// The request ended: hide the drawn cursor.
    PointerHide,
    /// Show-me (`show_me` on): the element the next step presses, in the
    /// same space as `pointer`, with its label and where it is in the
    /// steps. Only drawn: nothing is pressed by it.
    Annotate {
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
        /// The control's title, when known and not secure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// From 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<usize>,
        /// Steps in the route.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<usize>,
    },
    /// Show-me: the next step is a menu command. No position, ever:
    /// nothing points at the menu bar. The shell shows the path as text
    /// ("View › Week").
    AnnotateMenu {
        /// The menu path, menu first.
        path: Vec<String>,
        /// From 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<usize>,
        /// Steps in the route.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<usize>,
    },
    /// Show-me is over for this request.
    AnnotateClear,
    /// "Draw around …": loop yarn round this frame (what can be seen of the
    /// element), in the same space as `pointer`, for `hold_ms`. `label` is
    /// the element's label, never a secure value.
    Circle {
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
        /// The element's label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// How long the loop stays, in milliseconds.
        hold_ms: u64,
    },
    /// The held loop's element moved: move the loop to this frame without
    /// drawing it again. Ignored when no loop is shown.
    CircleMove {
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
    },
    /// Take the loop away.
    CircleClear,
    /// A shape over an element (see "Drawing shapes" in the README): a
    /// `box`, `circle`, `arrow` (from the frame to `to_x`, `to_y`) or
    /// `label`, with an optional `number` badge, held for `hold_ms`.
    /// Drawing only; never stored or logged.
    Shape {
        /// Its id, for `shape_move` and `shape_clear`.
        id: String,
        /// `box`, `circle`, `arrow` or `label`.
        kind: crate::events::ShapeKind,
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
        /// An arrow's head, x.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_x: Option<f64>,
        /// An arrow's head, y.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_y: Option<f64>,
        /// Its text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// Its number badge, from 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u32>,
        /// How long it stays, in milliseconds.
        hold_ms: u64,
    },
    /// A held shape's element moved: its new frame.
    ShapeMove {
        /// The shape.
        id: String,
        /// Left edge.
        x: f64,
        /// Top edge.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
    },
    /// Take a shape away, or every shape when `id` is absent.
    ShapeClear {
        /// The shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Hands-free listening is on or off now.
    Listening {
        /// On.
        on: bool,
    },
    /// Where data can go: sent after `hello` and after each settings
    /// change.
    Destinations {
        /// Each place.
        items: Vec<DestinationInfo>,
    },
    /// The Automation consent of each app Reflex sends Apple Events to,
    /// read without a prompt: after `check_automation` and after
    /// `request_automation`. For setup's row "Automation: System Events,
    /// Finder".
    Automation {
        /// One per target app, in a fixed order.
        targets: Vec<crate::automation::TargetState>,
    },
    /// Practice mode's state: after `practice_start`, `practice_skip`,
    /// `practice_stop` and after every press during practice.
    Practice {
        /// Practice is on.
        active: bool,
        /// The command to read now; `null` when finished or stopped.
        phrase: Option<String>,
        /// Its position in the list, from zero.
        index: usize,
        /// The list's length.
        total: usize,
        /// What was heard for the press just finished.
        last_heard: Option<String>,
        /// Whether that was the phrase (after the matcher's normalisation).
        last_ok: Option<bool>,
    },
}

/// What a live step does at a [`Out::Pointer`] target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerAction {
    /// An accessibility press.
    Press,
    /// A click.
    Click,
    /// Typing or setting a value.
    Type,
    /// Moving keyboard focus.
    Focus,
}

/// A practice list other than the usual one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PracticeSet {
    /// The short spoken commands ("back", "undo"), five times each,
    /// shuffled.
    ShortCommands,
}

/// A message from the shell to the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum In {
    /// Optional. The shell's protocol version; a mismatch is answered with
    /// an error.
    Hello {
        /// The version the shell speaks.
        protocol: u32,
    },
    /// A typed request.
    Typed {
        /// The request.
        text: String,
    },
    /// The talk key went down. While a prompt is open the press answers
    /// it by voice (a yes or no word) or answers nothing; it never starts a
    /// request.
    TalkDown,
    /// The talk key came up: end of utterance.
    TalkUp,
    /// The talk key was part of a shortcut: drop the utterance.
    TalkCancel,
    /// The shell's speech of a reply started (`on`) or ended. While on,
    /// the microphone stays closed: a talk-key press opens nothing.
    Speaking {
        /// True while Reflex's voice plays.
        on: bool,
    },
    /// The answer to [`Out::Confirm`].
    Confirm {
        /// The prompt's id.
        id: u64,
        /// True only for an explicit yes.
        yes: bool,
    },
    /// The shell shows [`Out::Confirm`] with this id. `fully`: every word
    /// is on screen, so a yes is possible. Sent when the prompt appears
    /// and again whenever that changes. A spoken yes counts only once this
    /// said `fully` at least [`CONFIRM_GUARD`] before the talk key went
    /// down.
    ConfirmShown {
        /// The prompt's id.
        id: u64,
        /// True only when no text of the prompt is cut.
        fully: bool,
    },
    /// Stop the request in progress and decline any open prompt.
    Cancel,
    /// Switch between dry run and real input.
    SetMode {
        /// The mode.
        mode: Mode,
    },
    /// Load the routes again.
    Reload,
    /// "Undo that": revert the last correction of a transcript.
    Undo,
    /// The user edited the last transcript into `text`: the engine learns
    /// the change as a correction and runs the text.
    Edit {
        /// The edited request.
        text: String,
    },
    /// Run a stored request's text again as a dry run, whatever the mode,
    /// with no model called (see [`crate::replay`]). Answered like a typed
    /// request; a request whose words were not kept gets a `reply` saying
    /// so.
    Replay {
        /// The request id (`request_id` in the log).
        id: String,
    },
    /// The user closed the drawings (the loop and the shapes) with their
    /// X: the engine stops following them. No reply.
    DrawingsClosed,
    /// Ask for the spend figures.
    Spend,
    /// Ask the engine to read its own permissions again; answered with
    /// [`Out::Permissions`] in any state. Never prompts. Added in version 1.
    CheckPermissions,
    /// Read the Automation consent of every target app; answered with
    /// [`Out::Automation`]. Never prompts.
    CheckAutomation,
    /// Show the system's Automation prompt for one target app (setup's
    /// button, on the user's click only); answered with [`Out::Automation`]
    /// once the user answered. An app Reflex does not automate is an
    /// [`Out::Error`].
    RequestAutomation {
        /// The target's bundle id, as [`Out::Automation`] gave it.
        bundle_id: String,
    },
    /// Ask for the settings; answered with [`Out::Settings`] in any state.
    /// Added in version 1.
    GetSettings,
    /// Change one setting and keep it in `config.yaml`; answered with
    /// [`Out::Settings`] (after an [`Out::Error`] for an unknown key, a
    /// wrong type or a value out of range, which change nothing). Keys:
    /// `keep_audio`, `log_text`, `menus_enabled`, `fallback_enabled`,
    /// `show_cursor` (booleans) and `confirm_countdown_ms` (3000 to 60000). Added in
    /// version 1.
    SetSetting {
        /// The setting.
        key: String,
        /// Its new value.
        value: serde_json::Value,
    },
    /// An app became frontmost, as the shell observed it
    /// (`NSWorkspace.didActivateApplicationNotification`). Feeds the
    /// history "switch back" uses; Reflex's own bundle ids are ignored.
    /// Never answered.
    AppActivated {
        /// The app's bundle identifier.
        bundle_id: String,
        /// Its process.
        pid: i32,
    },
    /// Start practice mode: presses become labeled samples of the phrase
    /// shown, and nothing is matched or run. `set`: which list (absent:
    /// the usual one).
    PracticeStart {
        /// `short_commands`: the short spoken commands, five times each.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<PracticeSet>,
    },
    /// Next practice phrase, without a take.
    PracticeSkip,
    /// Stop practice mode.
    PracticeStop,
    /// Stop the engine.
    Quit,
}

impl From<&Status> for Out {
    fn from(s: &Status) -> Self {
        let (state, ms, dry_run, reason) = match s {
            Status::Idle => (State::Idle, None, false, None),
            Status::Listening => (State::Listening, None, false, None),
            Status::Working => (State::Working, None, false, None),
            Status::Done { ms, dry_run, .. } => (State::Done, *ms, *dry_run, None),
            Status::Failed(why) => (State::Failed, None, false, Some(why.clone())),
            Status::Stopped => (State::Stopped, None, false, None),
            // A press with no words: `reason` `no_speech`, which the shell
            // shows neutral (not as a failure), with its line.
            Status::NothingHeard => (
                State::Failed,
                None,
                false,
                Some(crate::outcome::NO_SPEECH.to_owned()),
            ),
        };
        Out::Status {
            state,
            line: s.line(),
            ms,
            dry_run,
            reason,
        }
    }
}

impl From<UiEvent> for Out {
    fn from(e: UiEvent) -> Self {
        match e {
            UiEvent::Status(s) => Out::from(&s),
            UiEvent::Partial(text) => Out::Partial { text },
            UiEvent::Corrected(pieces) => Out::Corrected {
                text: pieces.iter().map(|p| p.text.as_str()).collect(),
                parts: pieces
                    .into_iter()
                    .map(|p| CorrectedPart {
                        text: p.text,
                        heard: p.heard,
                    })
                    .collect(),
            },
            UiEvent::Heard { text, parts } => Out::Heard {
                text,
                parts: parts
                    .into_iter()
                    .map(|p| CorrectedPart {
                        text: p.text,
                        heard: p.heard,
                    })
                    .collect(),
            },
            UiEvent::Intended(text) => Out::Intended { text },
            UiEvent::Ask(text) => Out::Ask { text },
            UiEvent::Reply { id, text, speak } => Out::Reply { id, text, speak },
            UiEvent::Step(text) => Out::Step { text },
            UiEvent::Notice(text) => Out::Notice { text },
            UiEvent::Mode(m) => Out::Mode { mode: m.into() },
            UiEvent::Practice(p) => Out::Practice {
                active: p.active,
                phrase: p.phrase,
                index: p.index,
                total: p.total,
                last_heard: p.last_heard,
                last_ok: p.last_ok,
            },
            UiEvent::Pointer(p) => Out::Pointer {
                x: p.x,
                y: p.y,
                w: p.w,
                h: p.h,
                action: p.action,
                label: p.label,
            },
            UiEvent::PointerHide => Out::PointerHide,
            UiEvent::Annotate {
                target,
                step,
                total,
            } => Out::Annotate {
                x: target.x,
                y: target.y,
                w: target.w,
                h: target.h,
                label: target.label,
                step: Some(step),
                total: Some(total),
            },
            UiEvent::AnnotateMenu { path, step, total } => Out::AnnotateMenu {
                path,
                step: Some(step),
                total: Some(total),
            },
            UiEvent::AnnotateClear => Out::AnnotateClear,
            UiEvent::Circle {
                frame,
                label,
                hold_ms,
            } => Out::Circle {
                x: frame.x,
                y: frame.y,
                w: frame.w,
                h: frame.h,
                label,
                hold_ms,
            },
            UiEvent::CircleMove(f) => Out::CircleMove {
                x: f.x,
                y: f.y,
                w: f.w,
                h: f.h,
            },
            UiEvent::CircleClear => Out::CircleClear,
            UiEvent::Shape(s) => Out::Shape {
                id: s.id,
                kind: s.kind,
                x: s.frame.x,
                y: s.frame.y,
                w: s.frame.w,
                h: s.frame.h,
                to_x: s.to.map(|t| t.0),
                to_y: s.to.map(|t| t.1),
                label: s.label,
                number: s.number,
                hold_ms: s.hold_ms,
            },
            UiEvent::ShapeMove { id, frame } => Out::ShapeMove {
                id,
                x: frame.x,
                y: frame.y,
                w: frame.w,
                h: frame.h,
            },
            UiEvent::ShapeClear(id) => Out::ShapeClear { id },
            UiEvent::Listening(on) => Out::Listening { on },
        }
    }
}

/// The OpenAI-compatible server, as `settings` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenAiInfo {
    /// `openai_label`.
    pub label: String,
    /// `openai_base_url`.
    pub base_url: String,
    /// `openai_model`.
    pub model: String,
    /// `openai_output`: `lines` or `tools`.
    pub output: String,
    /// `openai_input_usd_per_mtok`.
    pub input_usd_per_mtok: Option<f64>,
    /// `openai_output_usd_per_mtok`.
    pub output_usd_per_mtok: Option<f64>,
    /// The base URL is this Mac: no key, no spend (read only).
    pub local: bool,
    /// The Keychain account its key is read from (service
    /// `dev.reflex.tier3`; read only).
    pub key_account: String,
    /// This build has the OpenAI-compatible transport (read only).
    pub built_in: bool,
}

impl OpenAiInfo {
    /// The info of `fallback.openai_compatible`.
    pub fn of(c: &crate::config::OpenAiCompatible) -> Self {
        OpenAiInfo {
            label: c.label.clone(),
            base_url: c.base_url.clone(),
            model: c.model.clone(),
            output: c.output.name().to_owned(),
            input_usd_per_mtok: c.input_usd_per_mtok,
            output_usd_per_mtok: c.output_usd_per_mtok,
            local: c.is_local(),
            key_account: c.key_account(),
            built_in: crate::fallback::OPENAI_BUILT_IN,
        }
    }
}

/// One place data can go (`destinations`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationInfo {
    /// Its name.
    pub name: String,
    /// Its host; empty when it has none.
    pub host: String,
    /// True when it is on this Mac.
    pub local: bool,
    /// What is sent there.
    pub sends: Vec<String>,
}

/// One line of the protocol, without the newline.
pub fn encode(m: &Out) -> String {
    // Serializing these plain enums of strings and numbers cannot fail.
    serde_json::to_string(m).unwrap_or_else(|_| r#"{"type":"error","message":"encode"}"#.into())
}

/// Reads one line from the shell.
pub fn decode(line: &str) -> Result<In, String> {
    serde_json::from_str(line.trim()).map_err(|e| format!("bad message: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shell's guard (`ConfirmPrompt.guardTime`, in seconds) and the
    /// engine's are one number.
    #[test]
    fn the_shell_and_the_engine_share_the_confirm_guard() {
        let swift = include_str!("../swift/Sources/ReflexShellCore/RequestDisplay.swift");
        let want = format!(
            "public static let guardTime: Double = {}",
            CONFIRM_GUARD.as_secs_f64()
        );
        assert!(swift.contains(&want), "the shell must have `{want}`");
        let panel = include_str!("../swift/Sources/ReflexShell/ConfirmPanel.swift");
        assert!(panel.contains("static let guardTime: TimeInterval = ConfirmPrompt.guardTime"));
    }

    #[test]
    fn pointer_messages_match_the_shells_contract() {
        assert_eq!(
            encode(&Out::Pointer {
                x: 10.0,
                y: 20.5,
                w: 80.0,
                h: 24.0,
                action: PointerAction::Press,
                label: Some("Button".into()),
            }),
            r#"{"type":"pointer","x":10.0,"y":20.5,"w":80.0,"h":24.0,"action":"press","label":"Button"}"#
        );
        assert_eq!(
            encode(&Out::Pointer {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
                action: PointerAction::Type,
                label: None,
            }),
            r#"{"type":"pointer","x":0.0,"y":0.0,"w":1.0,"h":1.0,"action":"type","label":null}"#
        );
        assert_eq!(encode(&Out::PointerHide), r#"{"type":"pointer_hide"}"#);
        let swift = include_str!("../swift/Sources/ReflexProtocol/Protocol.swift");
        for name in ["\"pointer\"", "\"pointer_hide\""] {
            assert!(swift.contains(name), "the shell must decode {name}");
        }
    }

    #[test]
    fn practice_messages_match_the_contract() {
        for (line, want) in [
            (
                r#"{"type":"practice_start"}"#,
                In::PracticeStart { set: None },
            ),
            (
                r#"{"type":"practice_start","set":"short_commands"}"#,
                In::PracticeStart {
                    set: Some(PracticeSet::ShortCommands),
                },
            ),
            (r#"{"type":"practice_skip"}"#, In::PracticeSkip),
            (r#"{"type":"practice_stop"}"#, In::PracticeStop),
        ] {
            assert_eq!(decode(line), Ok(want));
        }
        assert_eq!(
            encode(&Out::Practice {
                active: true,
                phrase: Some("open notes".into()),
                index: 1,
                total: 60,
                last_heard: Some("open nodes".into()),
                last_ok: Some(false),
            }),
            r#"{"type":"practice","active":true,"phrase":"open notes","index":1,"total":60,"last_heard":"open nodes","last_ok":false}"#
        );
        assert_eq!(
            encode(&Out::Practice {
                active: false,
                phrase: None,
                index: 60,
                total: 60,
                last_heard: None,
                last_ok: None,
            }),
            r#"{"type":"practice","active":false,"phrase":null,"index":60,"total":60,"last_heard":null,"last_ok":null}"#
        );
    }

    #[test]
    fn app_activated_decodes() {
        assert_eq!(
            decode(r#"{"type":"app_activated","bundle_id":"com.example.a","pid":42}"#),
            Ok(In::AppActivated {
                bundle_id: "com.example.a".into(),
                pid: 42
            })
        );
    }

    #[test]
    fn wire_names_are_stable() {
        assert_eq!(
            encode(&Out::Intended {
                text: "Open Notes".into()
            }),
            r#"{"type":"intended","text":"Open Notes"}"#
        );
        assert_eq!(
            encode(&Out::from(&Status::Done {
                ms: Some(12),
                dry_run: false,
                what: Some("Open Notes".into()),
            })),
            r#"{"type":"status","state":"done","line":"","ms":12,"dry_run":false}"#
        );
        assert_eq!(decode(r#"{"type":"talk_down"}"#), Ok(In::TalkDown));
        assert_eq!(
            decode(r#"{"on":true,"type":"speaking"}"#),
            Ok(In::Speaking { on: true })
        );
        assert_eq!(
            decode(r#"{"type":"confirm_shown","id":2,"fully":true}"#),
            Ok(In::ConfirmShown { id: 2, fully: true })
        );
        assert_eq!(
            decode(r#"{"type":"set_mode","mode":"real"}"#),
            Ok(In::SetMode { mode: Mode::Real })
        );
        assert!(
            decode(r#"{"type":"confirm","id":1}"#).is_err(),
            "yes is required"
        );
        assert!(decode("not json").is_err());
    }

    #[test]
    fn settings_messages_have_the_shapes_the_shell_sends_and_decodes() {
        assert_eq!(decode(r#"{"type":"get_settings"}"#), Ok(In::GetSettings));
        // The shell sorts its keys.
        assert_eq!(
            decode(r#"{"key":"confirm_countdown_ms","type":"set_setting","value":20000}"#),
            Ok(In::SetSetting {
                key: "confirm_countdown_ms".into(),
                value: serde_json::json!(20000)
            })
        );
        assert!(decode(r#"{"type":"set_setting","key":"log_text"}"#).is_err());
        let s = SettingsInfo {
            keep_audio: false,
            log_text: true,
            menus_enabled: false,
            fallback_enabled: true,
            confirm_countdown_ms: 15000,
            show_cursor: true,
            learn_enabled: false,
            speed_mode: Some("balanced".into()),
            background_mode: Some(false),
            tier2_enabled: None,
            show_me: Some(true),
            sound_match_enabled: Some(false),
            act_early: Some(false),
            mic_device: Some(String::new()),
            recordings: Some(12),
            spend_today_usd: Some(0.04),
            spend_month_usd: Some(1.2),
            ..SettingsInfo::default()
        };
        assert_eq!(
            encode(&Out::Settings { settings: s }),
            r#"{"type":"settings","settings":{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000,"show_cursor":true,"learn_enabled":false,"speed_mode":"balanced","background_mode":false,"show_me":true,"sound_match_enabled":false,"act_early":false,"mic_device":"","recordings":12,"spend_today_usd":0.04,"spend_month_usd":1.2}}"#
        );
    }

    #[test]
    fn permissions_messages_have_the_shapes_the_shell_decodes() {
        let p = |a, i| Permissions {
            accessibility: a,
            input_monitoring: i,
        };
        assert_eq!(
            encode(&Out::Permissions {
                permissions: p(false, true)
            }),
            r#"{"type":"permissions","permissions":{"accessibility":false,"input_monitoring":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<Out>(r#"{"type":"permissions","permissions":{"accessibility":true,"input_monitoring":false}}"#).ok(),
            Some(Out::Permissions {
                permissions: p(true, false)
            })
        );
        assert_eq!(
            decode(r#"{"type":"check_permissions"}"#),
            Ok(In::CheckPermissions)
        );
        assert_eq!(
            serde_json::to_string(&In::CheckPermissions).unwrap(),
            r#"{"type":"check_permissions"}"#
        );
        // In the hello, and optional there.
        let hello = r#"{"type":"hello","protocol":1,"version":"0","mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"permissions":{"accessibility":true,"input_monitoring":false}}"#;
        match serde_json::from_str::<Out>(hello) {
            Ok(Out::Hello { permissions, .. }) => assert_eq!(permissions, Some(p(true, false))),
            other => panic!("{other:?}"),
        }
        let old = hello.replace(
            r#","permissions":{"accessibility":true,"input_monitoring":false}"#,
            "",
        );
        assert!(matches!(
            serde_json::from_str::<Out>(&old),
            Ok(Out::Hello {
                permissions: None,
                ..
            })
        ));
    }

    #[test]
    fn every_message_round_trips() {
        let outs = [
            Out::Status {
                state: State::Failed,
                line: "Failed: x".into(),
                ms: None,
                dry_run: false,
                reason: Some("x".into()),
            },
            Out::Confirm {
                id: 3,
                description: "send".into(),
                reasons: vec!["sends a message".into()],
                countdown_ms: 8000,
            },
            Out::ConfirmClosed {
                id: 3,
                confirmed: false,
                reason: "timed_out".into(),
            },
            Out::Mode { mode: Mode::DryRun },
            Out::Corrected {
                text: "send hi to Maria".into(),
                parts: vec![
                    CorrectedPart {
                        text: "send hi to ".into(),
                        heard: None,
                    },
                    CorrectedPart {
                        text: "Maria".into(),
                        heard: Some("marie".into()),
                    },
                ],
            },
            Out::Bye,
            Out::Settings {
                settings: SettingsInfo {
                    keep_audio: true,
                    log_text: false,
                    menus_enabled: true,
                    fallback_enabled: false,
                    confirm_countdown_ms: 8000,
                    show_cursor: false,
                    learn_enabled: true,
                    speed_mode: Some("fast".into()),
                    background_mode: None,
                    tier2_enabled: Some(false),
                    show_me: None,
                    sound_match_enabled: None,
                    act_early: None,
                    mic_device: None,
                    recordings: None,
                    spend_today_usd: Some(0.02),
                    spend_month_usd: None,
                    ..SettingsInfo::default()
                },
            },
            Out::Speech {
                state: SpeechState::Unavailable,
                line: "Speech: off".into(),
            },
        ];
        for o in outs {
            let back: Out = serde_json::from_str(&encode(&o)).unwrap();
            assert_eq!(back, o);
        }
        let ins = [
            In::Hello { protocol: 1 },
            In::Typed {
                text: "open notes".into(),
            },
            In::Confirm { id: 3, yes: true },
            In::Cancel,
            In::Undo,
            In::Edit {
                text: "open notes".into(),
            },
            In::Replay { id: "r-7".into() },
            In::DrawingsClosed,
            In::GetSettings,
            In::SetSetting {
                key: "log_text".into(),
                value: serde_json::json!(false),
            },
            In::Quit,
        ];
        for i in ins {
            assert_eq!(decode(&serde_json::to_string(&i).unwrap()), Ok(i));
        }
    }
}
