//! The one hand-editable configuration file,
//! `~/Library/Application Support/Reflex/config.yaml`.
//!
//! It is created with comments on first run and never overwritten. A key
//! that is missing takes its default; an unknown key is an error, so a typo
//! does not silently do nothing.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The key held to talk. Each is a modifier key on its own: holding it
/// types no character, and no common shortcut uses the right-hand copy
/// alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TalkKey {
    /// Right Option (the default).
    #[default]
    RightOption,
    /// Right Command.
    RightCommand,
    /// Right Control (absent on most Mac laptop keyboards).
    RightControl,
    /// Right Shift.
    RightShift,
    /// The Fn (globe) key. macOS may also use it for dictation or the
    /// emoji picker, depending on the keyboard settings.
    Fn,
}

impl TalkKey {
    /// The virtual key code macOS reports for it.
    pub fn keycode(self) -> u16 {
        match self {
            TalkKey::RightOption => 61,
            TalkKey::RightCommand => 54,
            TalkKey::RightControl => 62,
            TalkKey::RightShift => 60,
            TalkKey::Fn => 63,
        }
    }

    /// Its name in `config.yaml`.
    pub fn name(self) -> &'static str {
        match self {
            TalkKey::RightOption => "right_option",
            TalkKey::RightCommand => "right_command",
            TalkKey::RightControl => "right_control",
            TalkKey::RightShift => "right_shift",
            TalkKey::Fn => "fn",
        }
    }

    /// A short name for menus.
    pub fn label(self) -> &'static str {
        match self {
            TalkKey::RightOption => "Right Option",
            TalkKey::RightCommand => "Right Command",
            TalkKey::RightControl => "Right Control",
            TalkKey::RightShift => "Right Shift",
            TalkKey::Fn => "Fn",
        }
    }
}

/// The shortcut that brings up the command field: one or more modifiers
/// and one key, written `option+space`, `control+shift+k`. A key with no
/// modifier is rejected (it would steal that key from every app).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommandKey {
    /// The modifiers, in the order control, option, shift, command.
    pub modifiers: Vec<Modifier>,
    /// The key's name (`space`, `k`, `f5`).
    pub key: String,
    /// The macOS virtual key code of the key.
    pub keycode: u16,
}

/// A modifier of [`CommandKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modifier {
    /// Control.
    Control,
    /// Option.
    Option,
    /// Shift.
    Shift,
    /// Command.
    Command,
}

impl Modifier {
    /// Its name in `config.yaml` and in the protocol.
    pub fn name(self) -> &'static str {
        match self {
            Modifier::Control => "control",
            Modifier::Option => "option",
            Modifier::Shift => "shift",
            Modifier::Command => "command",
        }
    }
}

/// The macOS virtual key code of a key name (ANSI layout positions).
fn keycode(key: &str) -> Option<u16> {
    const LETTERS: [(char, u16); 26] = [
        ('a', 0),
        ('b', 11),
        ('c', 8),
        ('d', 2),
        ('e', 14),
        ('f', 3),
        ('g', 5),
        ('h', 4),
        ('i', 34),
        ('j', 38),
        ('k', 40),
        ('l', 37),
        ('m', 46),
        ('n', 45),
        ('o', 31),
        ('p', 35),
        ('q', 12),
        ('r', 15),
        ('s', 1),
        ('t', 17),
        ('u', 32),
        ('v', 9),
        ('w', 13),
        ('x', 7),
        ('y', 16),
        ('z', 6),
    ];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const F: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if let Some((_, k)) = LETTERS.iter().find(|(l, _)| *l == c) {
            return Some(*k);
        }
        if let Some(d) = c.to_digit(10) {
            return Some(DIGITS[d as usize]);
        }
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) {
        return (1..=12).contains(&n).then(|| F[n - 1]);
    }
    Some(match key {
        "space" => 49,
        "return" | "enter" => 36,
        "tab" => 48,
        "escape" | "esc" => 53,
        "comma" => 43,
        "period" => 47,
        "slash" => 44,
        "semicolon" => 41,
        "quote" => 39,
        "grave" | "backtick" => 50,
        "minus" => 27,
        "equal" => 24,
        _ => return None,
    })
}

impl CommandKey {
    /// `option+space`, the default.
    pub fn option_space() -> Self {
        CommandKey {
            modifiers: vec![Modifier::Option],
            key: "space".into(),
            keycode: 49,
        }
    }

    /// Its canonical name: modifiers in order, then the key.
    pub fn name(&self) -> String {
        let mut parts: Vec<&str> = self.modifiers.iter().map(|m| m.name()).collect();
        parts.push(&self.key);
        parts.join("+")
    }
}

impl Default for CommandKey {
    fn default() -> Self {
        CommandKey::option_space()
    }
}

impl TryFrom<String> for CommandKey {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        let mut modifiers = Vec::new();
        let mut key: Option<String> = None;
        for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
            let m = match part.as_str() {
                "control" | "ctrl" => Some(Modifier::Control),
                "option" | "opt" | "alt" => Some(Modifier::Option),
                "shift" => Some(Modifier::Shift),
                "command" | "cmd" => Some(Modifier::Command),
                _ => None,
            };
            match (m, &key) {
                (Some(m), None) if !modifiers.contains(&m) => modifiers.push(m),
                (Some(_), None) => return Err(format!("command_key {text:?}: a modifier twice")),
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "command_key {text:?}: modifiers come before the key"
                    ))
                }
                (None, Some(_)) => return Err(format!("command_key {text:?}: more than one key")),
                (None, None) if part.is_empty() => {
                    return Err(format!("command_key {text:?}: an empty part"))
                }
                (None, None) => key = Some(part),
            }
        }
        let Some(key) = key else {
            return Err(format!("command_key {text:?}: no key after the modifiers"));
        };
        if modifiers.is_empty() {
            return Err(format!(
                "command_key {text:?}: needs at least one modifier (command, option, control, shift)"
            ));
        }
        let Some(code) = keycode(&key) else {
            return Err(format!(
                "command_key {text:?}: unknown key {key:?} (a letter, a digit, f1-f12, space, return, tab, escape, or punctuation by name)"
            ));
        };
        modifiers.sort();
        Ok(CommandKey {
            modifiers,
            key: if key == "enter" {
                "return".into()
            } else if key == "esc" {
                "escape".into()
            } else if key == "backtick" {
                "grave".into()
            } else {
                key
            },
            keycode: code,
        })
    }
}

impl From<CommandKey> for String {
    fn from(k: CommandKey) -> String {
        k.name()
    }
}

/// Dry run or real input at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// Print what would happen; deliver nothing.
    Dry,
    /// Deliver real input from the start (the default, D42). The menu bar
    /// and the pill show it.
    #[default]
    Real,
}

/// Which fallback model takes requests no route matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackProvider {
    /// No fallback: an unmatched request says "no match".
    #[default]
    None,
    /// Claude through the Anthropic API (key from the Keychain or the
    /// environment, never from this file).
    Anthropic,
    /// An OpenAI-compatible chat-completions server
    /// ([`Fallback::openai_compatible`]): LM Studio, Ollama or a
    /// compatible cloud. Step planning only: the routine pick and spoken
    /// forms are Claude's.
    OpenaiCompatible,
}

impl FallbackProvider {
    /// Its name in `config.yaml` and `settings`.
    pub fn name(self) -> &'static str {
        match self {
            FallbackProvider::None => "none",
            FallbackProvider::Anthropic => "anthropic",
            FallbackProvider::OpenaiCompatible => "openai_compatible",
        }
    }
}

/// How an OpenAI-compatible server returns plan lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiOutput {
    /// As text lines (works with every server).
    #[default]
    Lines,
    /// As function calls, one per line (servers with reliable tools).
    Tools,
}

impl OpenAiOutput {
    /// Its name in `config.yaml` and `settings`.
    pub fn name(self) -> &'static str {
        match self {
            OpenAiOutput::Lines => "lines",
            OpenAiOutput::Tools => "tools",
        }
    }
}

/// An OpenAI-compatible server (`fallback.openai_compatible`). Its key,
/// when it needs one, is read from the Keychain only: service
/// `dev.reflex.tier3`, account [`OpenAiCompatible::key_account`]. A
/// server on this Mac (a loopback base URL) needs no key, costs nothing
/// and is shown as local.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenAiCompatible {
    /// A short name: letters, digits, `-`, `_`, `.`.
    pub label: String,
    /// The base URL with the API prefix, for example
    /// `http://localhost:1234/v1`. `https://`, or `http://` for this Mac.
    pub base_url: String,
    /// The model id as the server names it.
    pub model: String,
    /// How plan lines come back.
    pub output: OpenAiOutput,
    /// US dollars per million input tokens; required for a server that is
    /// not on this Mac.
    pub input_usd_per_mtok: Option<f64>,
    /// US dollars per million output tokens; required with the other.
    pub output_usd_per_mtok: Option<f64>,
}

impl Default for OpenAiCompatible {
    fn default() -> Self {
        OpenAiCompatible {
            label: "lm-studio".into(),
            base_url: "http://localhost:1234/v1".into(),
            model: String::new(),
            output: OpenAiOutput::Lines,
            input_usd_per_mtok: None,
            output_usd_per_mtok: None,
        }
    }
}

impl OpenAiCompatible {
    /// The Keychain account its key is stored under (the service is
    /// Claude's): `openai-compatible.<label>`.
    pub fn key_account(&self) -> String {
        format!("openai-compatible.{}", self.label.trim())
    }

    /// The base URL is this Mac's loopback interface: no key, no spend.
    pub fn is_local(&self) -> bool {
        reflex_plan::destinations::is_local_url(&self.base_url)
    }
}

/// The fallback model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fallback {
    /// The provider.
    pub provider: FallbackProvider,
    /// The model name; empty means the provider's default.
    pub model: String,
    /// Free step planning for a request no routine fits, after the model
    /// found no routine to pick. Off by default: the model only picks
    /// among existing routines (D38).
    pub plan_steps: bool,
    /// The apps (bundle ids) step planning may run in, checked on the app
    /// in front before any tree is sent. Empty (the default): step
    /// planning runs nowhere, even with `plan_steps` on. Sending a real
    /// app's accessibility tree to the provider needs the human's
    /// go-ahead per app.
    pub plan_apps: Vec<String>,
    /// Whether the step planner's model thinks before it writes: off
    /// (the default; a plan is a few short lines) or the model's own
    /// default. Kept as a setting so both can be measured.
    pub planner_thinking: PlannerThinking,
    /// The OpenAI-compatible server, used when `provider` is
    /// `openai_compatible`.
    pub openai_compatible: OpenAiCompatible,
}

/// `fallback.planner_thinking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannerThinking {
    /// Thinking off (the default).
    #[default]
    Off,
    /// The model's own default.
    Default,
}

impl PlannerThinking {
    /// Reads `off` or `default`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "off" => Some(PlannerThinking::Off),
            "default" => Some(PlannerThinking::Default),
            _ => None,
        }
    }

    /// The planner's setting.
    pub fn planner(self) -> reflex_plan::ModelThinking {
        match self {
            PlannerThinking::Off => reflex_plan::ModelThinking::Off,
            PlannerThinking::Default => reflex_plan::ModelThinking::ModelDefault,
        }
    }
}

impl Default for Fallback {
    fn default() -> Self {
        Fallback {
            provider: FallbackProvider::None,
            model: String::new(),
            plan_steps: false,
            plan_apps: Vec::new(),
            planner_thinking: PlannerThinking::Off,
            openai_compatible: OpenAiCompatible::default(),
        }
    }
}

/// Where the overlay line sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayPosition {
    /// Near the top centre of the main screen (the default).
    #[default]
    Top,
    /// Near the bottom centre of the main screen.
    Bottom,
}

impl OverlayPosition {
    /// Its name in `config.yaml`.
    pub fn name(self) -> &'static str {
        match self {
            OverlayPosition::Top => "top",
            OverlayPosition::Bottom => "bottom",
        }
    }
}

/// The overlay line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overlay {
    /// Where it sits.
    pub position: OverlayPosition,
    /// How long a result stays before it fades, in milliseconds.
    pub linger_ms: u64,
}

impl Default for Overlay {
    fn default() -> Self {
        Overlay {
            position: OverlayPosition::Top,
            linger_ms: 2500,
        }
    }
}

/// Routines read from app menus (see [`crate::menus`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Menus {
    /// Read app menus and use their routines. Off by default: when off,
    /// no menu is read on a miss or in the background, and menu routines
    /// already stored are neither matched nor offered to the model pick.
    pub enabled: bool,
}

/// Learning routines from step-planned requests (see [`crate::learn`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Learn {
    /// After a step-planned request whose every step passed its check,
    /// ask the fallback's provider to turn it into a routine, kept in
    /// shadow: it runs only after you confirm it, until it has proven
    /// itself. Needs the fallback on. Off by default.
    pub enabled: bool,
}

/// Everything in `config.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The key held to talk.
    pub talk_key: TalkKey,
    /// The shortcut that brings up the command field.
    pub command_key: CommandKey,
    /// Dry run or real input at start.
    pub start_mode: StartMode,
    /// The fallback model for unmatched requests.
    pub fallback: Fallback,
    /// The overlay line.
    pub overlay: Overlay,
    /// Countdown of the confirm prompt when the gate gives none, in
    /// milliseconds. The countdown running out always means cancel.
    pub confirm_countdown_ms: u64,
    /// Project folders whose dependency and repository names help correct
    /// transcripts, picked when the folder's name is in the frontmost
    /// window's title. `~/` is the home folder.
    pub project_dirs: Vec<String>,
    /// Routines read from app menus.
    pub menus: Menus,
    /// Learning routines from step-planned requests.
    pub learn: Learn,
    /// Tier 2, the local decision model. Off by default; it loads only in
    /// a build with the `tier2` feature (see [`crate::tier2`]).
    pub tier2: reflex_decide::Tier2Config,
    /// Keep the request text in the logs (`logs/requests.jsonl` and the
    /// files beside it). When false every record is written with its
    /// request text empty (routine, outcome and timings kept), typed text
    /// in actions redacted, and no correction record and no entity name is
    /// written. What the session learns in memory is not affected.
    pub log_text: bool,
    /// Keep each talk-key press's audio and transcript in the support
    /// folder's `recordings` folder, on this Mac only (nothing is
    /// uploaded), to measure and improve recognition. Off by default.
    pub keep_audio: bool,
    /// Show Reflex's own cursor where a live step acts (`reflex serve`
    /// only). When false no element's position is read at all.
    pub show_cursor: bool,
    /// The pause after each passed step of a live run: `deliberate`
    /// (600 ms), `balanced` (150 ms, the default) or `fast` (none). It
    /// never changes a check, a timeout or the gate.
    pub speed_mode: reflex_types::SpeedMode,
    /// Real input acts inside the target app and leaves the pointer and
    /// the app in front where they are, where the app allows it. Off by
    /// default: real input drives the pointer and the keyboard.
    pub background_mode: bool,
    /// Show each step before it acts: the element it presses is pointed
    /// at, and a menu command is shown as its path in the pill (nothing
    /// ever points at the menu bar). Off by default.
    pub show_me: bool,
    /// Compare each short press with sound exemplars of the user's own
    /// earlier presses (vectors only, never audio; on this Mac only), and
    /// ask "Did you say ...?" when unsure. Off by default.
    pub sound_match_enabled: bool,
    /// The executor's pixel route (a click at an element's position when
    /// no other route reaches it), with Reflex's own drawn pointer window
    /// left out of the check of what is under the point. Off by default;
    /// not to be switched on until it has been tried.
    pub pixel_route: bool,
    /// Start a request before the talk key is released when tier 1 has
    /// matched the words heard so far clearly, the routine is safe to start
    /// early (no risky or irreversible step, nothing the gate asks about,
    /// no slot, an undo that is safe to run) and the match has held for
    /// [`Config::act_early_stable_ms`]. Off by default (see
    /// [`crate::early`]).
    pub act_early: bool,
    /// How long the same match must hold on the words heard so far before
    /// it starts early, in milliseconds. 300 is a target value, not a
    /// measured one.
    pub act_early_stable_ms: u64,
    /// The microphone to listen with: its Core Audio device id (UID).
    /// Empty (the default): the system's default input.
    pub mic_device: String,
    /// The microphone is muted: nothing is captured, a press says so.
    /// Off by default.
    pub mic_muted: bool,
    /// Hands-free: listen without the key for utterances that start with
    /// the wake phrase ("Reflex, …"). Off by default.
    pub hands_free: bool,
    /// Custom instructions for the planner: a text for every request.
    /// Sent only with a planner turn, below its own rules; it never
    /// changes a risk, a check or a confirmation.
    pub instructions: String,
    /// A note per app (bundle id) for the planner, sent only when that app
    /// is the request's target. An empty note is none.
    #[serde(deserialize_with = "null_as_default")]
    pub app_notes: std::collections::BTreeMap<String, String>,
    /// The planner sees the last few requests made in apps on
    /// `fallback.plan_apps` (their words, or a slotted routine's trigger,
    /// and how they ended; never text read from the screen or said for a
    /// slot). Off by default.
    pub plan_memory: bool,
    /// A routine the model picks (D38) runs straight away, without "Did you
    /// mean …?", when it is safe ([`crate::pick::auto_run`]): reversible,
    /// no risky step, nothing typed, no unknown app launched, every step
    /// allowed by the gate, every slot value in the user's own words. Any
    /// other pick still asks. On by default.
    pub pick_auto_run: bool,
    /// When a locate request finds nothing in the accessibility tree, look
    /// for the words in the text of the front window, recognised on this
    /// machine (see [`crate::ocr_locate`]). Needs Screen Recording and a
    /// build with the `ocr` feature. Off by default.
    pub ocr_locate: bool,
}

/// A key written with no value (`app_notes:`) reads as empty.
fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

impl Config {
    /// [`Config::project_dirs`] with `~/` resolved.
    pub fn project_paths(&self) -> Vec<std::path::PathBuf> {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        self.project_dirs
            .iter()
            .filter_map(|d| match (d.strip_prefix("~/"), &home) {
                (Some(rest), Some(h)) => Some(h.join(rest)),
                (Some(_), None) => None,
                (None, _) => Some(std::path::PathBuf::from(d)),
            })
            .collect()
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            talk_key: TalkKey::RightOption,
            command_key: CommandKey::option_space(),
            start_mode: StartMode::Real,
            fallback: Fallback::default(),
            overlay: Overlay::default(),
            confirm_countdown_ms: 15000,
            project_dirs: Vec::new(),
            menus: Menus::default(),
            learn: Learn::default(),
            tier2: reflex_decide::Tier2Config::default(),
            log_text: true,
            keep_audio: false,
            show_cursor: true,
            speed_mode: reflex_types::SpeedMode::Balanced,
            background_mode: false,
            show_me: false,
            sound_match_enabled: false,
            pixel_route: false,
            act_early: false,
            act_early_stable_ms: crate::early::STABLE_MS,
            mic_device: String::new(),
            mic_muted: false,
            hands_free: false,
            instructions: String::new(),
            app_notes: Default::default(),
            plan_memory: false,
            pick_auto_run: true,
            ocr_locate: false,
        }
    }
}

/// The file written on first run. Every value is the default.
pub const DEFAULT_FILE: &str = "\
# Reflex configuration. Edit by hand; Reflex never overwrites this file.
# A missing key takes its default. Restart Reflex after a change.

# The key you hold to talk, released to run the request.
# One of: right_option, right_command, right_control, right_shift, fn
talk_key: right_option

# The shortcut that brings up the command field, where you type a request.
# One or more of command, option, control, shift, then one key: a letter,
# a digit, f1-f12, space, return, tab, escape. A key with no modifier is
# refused. option+space types a non-breaking space in most apps while
# Reflex runs, and Alfred uses it by default; command+space is Spotlight.
command_key: option+space

# real: deliver real input from the start (default; the menu bar shows REAL).
# dry: show what would happen, deliver nothing.
start_mode: real

# The model for requests no saved phrase matches.
# provider: none (say \"no match\"), anthropic (key from the Keychain or
# the ANTHROPIC_API_KEY environment variable, never from this file) or
# openai_compatible (the server below; step planning only).
# With anthropic, the model picks one of your existing routines (it never
# writes steps); a safe choice runs at once (pick_auto_run), any other asks
# \"Did you mean ...?\" first, and a choice that worked is remembered as a
# phrase. Only the request text and
# the candidate routines are sent. Daily and monthly budgets apply.
# model: empty for the provider's default, for example claude-haiku-5-5.
# plan_steps: true also lets the model plan steps when no routine fits,
# only in the apps listed in plan_apps (bundle ids): that app's
# accessibility tree is sent to the provider. Empty: nowhere.
fallback:
  provider: none
  model: \"\"
  plan_steps: false
  plan_apps: []
  # off (default): the planner's model writes its plan without thinking
  # first; default: the model's own thinking (slower, more output).
  planner_thinking: off
  # An OpenAI-compatible server (LM Studio, Ollama, a compatible cloud).
  # A base URL on this Mac (localhost) needs no key and costs nothing.
  # Any other server needs https, both prices (US dollars per million
  # tokens; the daily and monthly budgets apply) and a key in the
  # Keychain: security add-generic-password -s dev.reflex.tier3
  # -a openai-compatible.<label> -w
  openai_compatible:
    label: lm-studio
    base_url: http://localhost:1234/v1
    model: \"\"
    output: lines        # lines, or tools for servers with reliable tools
    input_usd_per_mtok: null
    output_usd_per_mtok: null

# The one-line overlay.
overlay:
  position: top        # top or bottom of the main screen
  linger_ms: 2500      # how long a result stays before it fades

# Shortest countdown of the confirm prompt (the safety gate may ask for longer).
# Running out always cancels.
confirm_countdown_ms: 15000

# Project folders. When the frontmost window's title names one, its
# dependency and repository names help correct what you said.
# Example: project_dirs: [\"~/code/myapp\"]
project_dirs: []

# Keep what you said or typed in the request log (logs/requests.jsonl).
# false: every record is kept without its text (routine, outcome and
# timings stay), and no transcript or correction is written to the logs.
# Phrases Reflex learns are still saved in reflex.sqlite either way; see
# them with `reflex phrases list`, remove them with `reflex phrases forget`.
log_text: true

# Keep each talk-key press: its audio (a WAV) and its transcript, in the
# recordings folder beside this file. On this Mac only; nothing is uploaded.
# For measuring recognition with your own voice. `reflex recordings count`
# and `reflex recordings clear` show and delete them.
keep_audio: false

# Show Reflex's own cursor where it acts on screen (a live run only). false:
# no element's position is read.
show_cursor: true

# The pause after each step of a real run: deliberate (0.6 s, to follow it
# by eye), balanced (0.15 s) or fast (none). Checks are the same in every
# mode.
speed_mode: balanced

# true: real input acts inside the app without moving the pointer or
# bringing the app forward, where the app allows it.
background_mode: false

# Show each step before it acts: Reflex points at the element it presses,
# and shows a menu command as its path (View › Week) in its line.
show_me: false

# Compare each short command you say with your own earlier presses of it
# (numbers computed from the sound, never the audio; kept on this Mac), and
# ask \"Did you say ...?\" when the match is unsure.
sound_match_enabled: false

# Click at an element's position when no other way reaches it (the pixel
# route). Off until it has been tried on real apps.
pixel_route: false

# Start before you finish speaking: a clear request with no risky step
# (one Reflex can undo on its own if more words change it) starts once the
# words heard so far have matched it for act_early_stable_ms (300 is a
# target value, not measured). Risky, irreversible or unclear requests
# always wait for the key release.
act_early: false
act_early_stable_ms: 300

# The microphone to listen with, by its device id. Empty: the system's
# default input. Restart Reflex after a change.
mic_device: \"\"

# Mute: nothing is captured; a press says the microphone is muted.
mic_muted: false

# Hands-free: listen without the talk key, and act only on what follows
# the wake phrase (\"Reflex, open Slack\"); everything else is dropped on
# this Mac. A press of the talk key always wins. Off by default.
hands_free: false

# Custom instructions for the planner, sent only with its requests and
# placed below its own rules: they can choose among ways to do something,
# never change a risk, a check or a confirmation. app_notes: a note per
# app, by bundle id, sent only when that app is the target.
instructions: \"\"
app_notes:

# The planner sees your last few requests made in apps on plan_apps
# (their words, or the command's own words when it took a name or a text,
# and how they ended; never text read from the screen). Off by default.
plan_memory: false

# A routine the model picks for a request no phrase matched runs straight
# away (\"Understood as: ...\") when it is safe: reversible, no risky step,
# nothing typed, no unknown app launched, every slot value in your own
# words. Anything else asks \"Did you mean ...?\" first. false: always ask.
pick_auto_run: true

# When \"draw around ...\" finds nothing in the app's accessibility tree,
# read the text of the front window on this Mac (Screen Recording needed)
# and draw round the words. The picture is dropped at once; nothing is sent
# or kept. Never for a window showing a password field. Off by default.
ocr_locate: false

# Routines read from each app's menu bar, so a request works in an app with
# no hand-written map. Off until it has run on real apps: when false, no
# menu is read and menu routines already stored are not used.
# `reflex menus <app>` reads one app's menus either way.
menus:
  enabled: false

# Learn a routine from a request the model planned step by step, when every
# step passed its check, so the next time is fast. Needs the fallback with
# plan_steps. One more model call per learned request, under the same
# budgets; only the request and its steps are sent, never a screen. A
# learned routine asks \"I learned this from last time: ... Run it?\" until
# it has worked with another value and twice more; a failed check puts it
# back to asking.
learn:
  enabled: false

# Tier 2: a small model on this Mac that picks among your routines when no
# phrase matched exactly. Nothing leaves the Mac. Only in a build with the
# tier2 feature, with the model fetched first (`reflex-decide fetch`). A
# routine it picks that is risky or not yet active asks \"I think you mean:
# ... Run it?\" first.
tier2:
  enabled: false
";

/// The config file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Reading or creating the file failed.
    #[error("config file {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not valid.
    #[error("config file {path}: {message}")]
    Invalid {
        /// The file.
        path: String,
        /// Why.
        message: String,
    },
}

impl Config {
    /// Parses a configuration text.
    pub fn parse(text: &str) -> Result<Config, String> {
        if text.trim().is_empty() {
            return Ok(Config::default());
        }
        serde_yaml_ng::from_str(text).map_err(|e| e.to_string())
    }

    /// Reads the file, creating it with [`DEFAULT_FILE`] when it does not
    /// exist. An existing file is never written. Returns the configuration
    /// and whether the file was created.
    pub fn load_or_create(path: &Path) -> Result<(Config, bool), ConfigError> {
        let io = |source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        };
        let created = if path.exists() {
            false
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io)?;
            }
            // `create_new` never replaces a file another process just wrote.
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut f) => {
                    use std::io::Write;
                    f.write_all(DEFAULT_FILE.as_bytes()).map_err(io)?;
                    true
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => return Err(io(e)),
            }
        };
        let text = std::fs::read_to_string(path).map_err(io)?;
        let config = Config::parse(&text).map_err(|message| ConfigError::Invalid {
            path: path.display().to_string(),
            message,
        })?;
        Ok((config, created))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses_to_the_defaults() {
        assert_eq!(Config::parse(DEFAULT_FILE).unwrap(), Config::default());
    }

    #[test]
    fn the_command_key_parses_and_needs_a_modifier() {
        let k = |t: &str| CommandKey::try_from(t.to_owned());
        assert_eq!(k("option+space").unwrap(), CommandKey::option_space());
        let c = k("Shift + CMD + k").unwrap();
        assert_eq!(c.name(), "shift+command+k");
        assert_eq!(c.keycode, 40);
        assert_eq!(k("control+f5").unwrap().keycode, 96);
        assert!(k("space").is_err(), "no modifier");
        assert!(k("option").is_err(), "no key");
        assert!(k("option+space+k").is_err());
        assert!(k("option+option+space").is_err());
        assert!(k("option+banana").is_err());
        let c = Config::parse("command_key: control+option+j").unwrap();
        assert_eq!(c.command_key.name(), "control+option+j");
        assert!(Config::parse("command_key: j").is_err());
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(Config::parse("talk_kee: fn").is_err());
    }

    #[test]
    fn created_once_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/config.yaml");
        let (c, created) = Config::load_or_create(&path).unwrap();
        assert!(created);
        assert_eq!(c, Config::default());
        std::fs::write(&path, "talk_key: fn\n").unwrap();
        let (c, created) = Config::load_or_create(&path).unwrap();
        assert!(!created);
        assert_eq!(c.talk_key, TalkKey::Fn);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "talk_key: fn\n");
    }
}
