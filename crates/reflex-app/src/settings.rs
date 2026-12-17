//! The engine side of the Settings window: `get_settings` and
//! `set_setting` (see [`crate::protocol`]).
//!
//! A change is written to `config.yaml` first and applied only once it is
//! written, so what runs never differs from what the file says because of
//! a write that failed. The file is hand-edited: [`edit_yaml`] changes the
//! one value on its line and keeps every other byte (comments included),
//! and adds the key when it is absent. A file that cannot be read or does
//! not parse is not changed, and nothing is applied: the session keeps its
//! values (after a broken file at start, the fail-closed ones of
//! [`crate::cli::load_config`]).
//!
//! What applies at once in the running engine:
//!
//! - `log_text`: the request log's [`crate::record::LogTextSwitch`], from
//!   the next record.
//! - `keep_audio`: the transcriber's keep folder, from the next press that
//!   ends.
//! - `confirm_countdown_ms`: the next prompt.
//! - `menus_enabled`, `fallback_enabled` and `learn_enabled`: the session,
//!   between requests (a change during a request waits for its end).
//!
//! Turning the fallback on builds it exactly as at start
//! ([`crate::fallback::build`]): the stored key and the spend guard apply.

use crate::config::{Config, Fallback as FallbackConfig, FallbackProvider};
use crate::events::Input;
use crate::protocol::SettingsInfo;
use reflex_types::Planner;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The countdown values the shell may set, in milliseconds.
pub const COUNTDOWN_RANGE: std::ops::RangeInclusive<u64> = 3000..=60000;

/// One change asked by the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `keep_audio`.
    KeepAudio(bool),
    /// `log_text`.
    LogText(bool),
    /// `menus.enabled`.
    MenusEnabled(bool),
    /// `fallback.provider`: `anthropic` when on, `none` when off.
    FallbackEnabled(bool),
    /// `confirm_countdown_ms`.
    ConfirmCountdownMs(u64),
    /// `show_cursor`.
    ShowCursor(bool),
    /// `learn.enabled`.
    LearnEnabled(bool),
    /// `speed_mode`.
    SpeedMode(reflex_types::SpeedMode),
    /// `background_mode`.
    BackgroundMode(bool),
    /// `tier2.enabled`. Only in a build with the tier 2 runtime
    /// ([`crate::tier2::AVAILABLE`]).
    Tier2Enabled(bool),
    /// `show_me`.
    ShowMe(bool),
    /// `sound_match_enabled`.
    SoundMatch(bool),
    /// `act_early`.
    ActEarly(bool),
    /// `mic_device`: the microphone's device id; empty for the system
    /// default.
    MicDevice(String),
    /// `mic_muted`.
    MicMuted(bool),
    /// `hands_free`.
    HandsFree(bool),
    /// `instructions`: the planner's custom instructions.
    Instructions(String),
    /// `app_notes.<bundle id>`: the planner's note for one app; empty
    /// removes it.
    AppNote(String, String),
    /// `plan_memory`.
    PlanMemory(bool),
    /// `pick_auto_run`.
    PickAutoRun(bool),
    /// `ocr_locate` (only in a build with the `ocr` feature).
    OcrLocate(bool),
    /// `fallback.provider`.
    FallbackProvider(FallbackProvider),
    /// `fallback.planner_thinking`.
    PlannerThinking(crate::config::PlannerThinking),
    /// `fallback.openai_compatible.*`.
    OpenAi(OpenAiField),
}

/// One field of `fallback.openai_compatible`.
#[derive(Debug, Clone, PartialEq)]
pub enum OpenAiField {
    /// `label`.
    Label(String),
    /// `base_url`.
    BaseUrl(String),
    /// `model`.
    Model(String),
    /// `output`.
    Output(crate::config::OpenAiOutput),
    /// `input_usd_per_mtok`; `None` clears it.
    InputPrice(Option<f64>),
    /// `output_usd_per_mtok`; `None` clears it.
    OutputPrice(Option<f64>),
}

impl Eq for OpenAiField {}

/// The longest `instructions` text or app note accepted, in bytes (the
/// planner's own cap, [`reflex_plan::InstructionLimits`]).
pub const NOTE_MAX: usize = 1024;

/// The longest OpenAI-compatible label, base URL or model accepted, in
/// bytes.
pub const OPENAI_FIELD_MAX: usize = 256;

/// A price as written in `config.yaml`.
fn price(v: Option<f64>) -> String {
    v.map_or_else(|| "null".into(), |p| p.to_string())
}

/// A JSON string is a YAML double-quoted scalar.
fn quoted(v: &str) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into())
}

/// The longest `mic_device` accepted, in bytes.
pub const MIC_DEVICE_MAX: usize = 256;

/// The words of a speed mode, as in `config.yaml` and `settings`.
pub fn speed_name(s: reflex_types::SpeedMode) -> &'static str {
    match s {
        reflex_types::SpeedMode::Deliberate => "deliberate",
        reflex_types::SpeedMode::Balanced => "balanced",
        reflex_types::SpeedMode::Fast => "fast",
    }
}

/// One line on what a speed mode does, for the Settings window.
pub fn speed_line(s: reflex_types::SpeedMode) -> &'static str {
    match s {
        reflex_types::SpeedMode::Deliberate => {
            "Pauses 0.6 s after each step, so you can follow it. Checks are the same."
        }
        reflex_types::SpeedMode::Balanced => "Pauses 0.15 s after each step. Checks are the same.",
        reflex_types::SpeedMode::Fast => {
            "No pause between steps; each step still waits for its check."
        }
    }
}

impl Change {
    /// Reads a `set_setting` key and value. `Err` for an unknown key, a
    /// value of the wrong type or a countdown out of [`COUNTDOWN_RANGE`].
    pub fn parse(key: &str, value: &serde_json::Value) -> Result<Change, String> {
        let flag = || {
            value
                .as_bool()
                .ok_or_else(|| format!("set_setting: {key} takes true or false, not {value}"))
        };
        Ok(match key {
            "keep_audio" => Change::KeepAudio(flag()?),
            "log_text" => Change::LogText(flag()?),
            "menus_enabled" => Change::MenusEnabled(flag()?),
            "fallback_enabled" => Change::FallbackEnabled(flag()?),
            "show_cursor" => Change::ShowCursor(flag()?),
            "learn_enabled" => Change::LearnEnabled(flag()?),
            "background_mode" => Change::BackgroundMode(flag()?),
            "show_me" => Change::ShowMe(flag()?),
            "sound_match_enabled" => Change::SoundMatch(flag()?),
            "act_early" => Change::ActEarly(flag()?),
            "mic_muted" => Change::MicMuted(flag()?),
            "hands_free" => Change::HandsFree(flag()?),
            "plan_memory" => Change::PlanMemory(flag()?),
            "pick_auto_run" => Change::PickAutoRun(flag()?),
            "ocr_locate" if crate::ocr_locate::AVAILABLE => Change::OcrLocate(flag()?),
            "ocr_locate" => {
                return Err("set_setting: ocr_locate: this build cannot read the screen".into())
            }
            "instructions" => {
                let text = value.as_str().ok_or_else(|| {
                    format!("set_setting: instructions takes a string, not {value}")
                })?;
                if text.len() > NOTE_MAX {
                    return Err(format!(
                        "set_setting: instructions is longer than {NOTE_MAX} bytes"
                    ));
                }
                Change::Instructions(text.to_owned())
            }
            "app_note" => {
                let bad = || {
                    format!(
                        "set_setting: app_note takes {{\"bundle_id\": \"…\", \"text\": \"…\"}}, not {value}"
                    )
                };
                let id = value.get("bundle_id").and_then(|v| v.as_str()).ok_or_else(bad)?;
                let text = value.get("text").and_then(|v| v.as_str()).ok_or_else(bad)?;
                let id = id.trim();
                let id_ok = !id.is_empty()
                    && id.len() <= reflex_plan::MAX_APP_KEY_BYTES
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
                if !id_ok {
                    return Err(format!(
                        "set_setting: app_note: {id:?} is not a bundle id (letters, digits, '.', '-', '_')"
                    ));
                }
                if text.len() > NOTE_MAX {
                    return Err(format!(
                        "set_setting: app_note is longer than {NOTE_MAX} bytes"
                    ));
                }
                Change::AppNote(id.to_owned(), text.to_owned())
            }
            "planner_thinking" => Change::PlannerThinking(
                value
                    .as_str()
                    .and_then(crate::config::PlannerThinking::parse)
                    .ok_or_else(|| {
                        format!("set_setting: planner_thinking takes off or default, not {value}")
                    })?,
            ),
            "fallback_provider" => Change::FallbackProvider(match value.as_str() {
                Some("none") => FallbackProvider::None,
                Some("anthropic") => FallbackProvider::Anthropic,
                Some("openai_compatible") => FallbackProvider::OpenaiCompatible,
                _ => {
                    return Err(format!(
                        "set_setting: fallback_provider takes none, anthropic or openai_compatible, not {value}"
                    ))
                }
            }),
            "openai_label" | "openai_base_url" | "openai_model" => {
                let text = value
                    .as_str()
                    .ok_or_else(|| format!("set_setting: {key} takes a string, not {value}"))?;
                if text.len() > OPENAI_FIELD_MAX || text.chars().any(char::is_control) {
                    return Err(format!(
                        "set_setting: {key} must be one line of at most {OPENAI_FIELD_MAX} bytes"
                    ));
                }
                let text = text.trim().to_owned();
                Change::OpenAi(match key {
                    "openai_label" => OpenAiField::Label(text),
                    "openai_base_url" => OpenAiField::BaseUrl(text),
                    _ => OpenAiField::Model(text),
                })
            }
            "openai_output" => Change::OpenAi(OpenAiField::Output(match value.as_str() {
                Some("lines") => crate::config::OpenAiOutput::Lines,
                Some("tools") => crate::config::OpenAiOutput::Tools,
                _ => {
                    return Err(format!(
                        "set_setting: openai_output takes lines or tools, not {value}"
                    ))
                }
            })),
            "openai_input_usd_per_mtok" | "openai_output_usd_per_mtok" => {
                let price = match value {
                    serde_json::Value::Null => None,
                    v => Some(
                        v.as_f64()
                            .filter(|p| p.is_finite() && *p >= 0.0 && *p <= 1000.0)
                            .ok_or_else(|| {
                                format!(
                                    "set_setting: {key} takes a price from 0 to 1000 or null, not {value}"
                                )
                            })?,
                    ),
                };
                Change::OpenAi(if key == "openai_input_usd_per_mtok" {
                    OpenAiField::InputPrice(price)
                } else {
                    OpenAiField::OutputPrice(price)
                })
            }
            "mic_device" => {
                let id = value.as_str().ok_or_else(|| {
                    format!("set_setting: mic_device takes a device id string, not {value}")
                })?;
                if id.len() > MIC_DEVICE_MAX || id.chars().any(char::is_control) {
                    return Err(format!(
                        "set_setting: mic_device must be one line of at most {MIC_DEVICE_MAX} bytes"
                    ));
                }
                Change::MicDevice(id.trim().to_owned())
            }
            "tier2_enabled" if crate::tier2::AVAILABLE => Change::Tier2Enabled(flag()?),
            "tier2_enabled" => {
                return Err("set_setting: tier2_enabled: this build has no tier 2 runtime".into())
            }
            "speed_mode" => Change::SpeedMode(match value.as_str() {
                Some("deliberate") => reflex_types::SpeedMode::Deliberate,
                Some("balanced") => reflex_types::SpeedMode::Balanced,
                Some("fast") => reflex_types::SpeedMode::Fast,
                _ => {
                    return Err(format!(
                        "set_setting: speed_mode takes deliberate, balanced or fast, not {value}"
                    ))
                }
            }),
            "confirm_countdown_ms" => {
                let ms = value.as_u64().ok_or_else(|| {
                    format!("set_setting: confirm_countdown_ms takes a whole number, not {value}")
                })?;
                if !COUNTDOWN_RANGE.contains(&ms) {
                    return Err(format!(
                        "set_setting: confirm_countdown_ms {ms} is out of range ({} to {})",
                        COUNTDOWN_RANGE.start(),
                        COUNTDOWN_RANGE.end()
                    ));
                }
                Change::ConfirmCountdownMs(ms)
            }
            other => return Err(format!("set_setting: unknown key {other:?}")),
        })
    }

    /// Where it is in `config.yaml`, and the value as written there.
    fn yaml(&self) -> (Vec<String>, String) {
        let (path, value): (&[&str], String) = match self.clone() {
            Change::Instructions(v) => return (vec!["instructions".into()], quoted(&v)),
            Change::AppNote(id, v) => return (vec!["app_notes".into(), id], quoted(&v)),
            Change::OpenAi(f) => {
                let (key, value) = match f {
                    OpenAiField::Label(v) => ("label", quoted(&v)),
                    OpenAiField::BaseUrl(v) => ("base_url", quoted(&v)),
                    OpenAiField::Model(v) => ("model", quoted(&v)),
                    OpenAiField::Output(v) => ("output", v.name().to_owned()),
                    OpenAiField::InputPrice(v) => ("input_usd_per_mtok", price(v)),
                    OpenAiField::OutputPrice(v) => ("output_usd_per_mtok", price(v)),
                };
                return (
                    vec!["fallback".into(), "openai_compatible".into(), key.into()],
                    value,
                );
            }
            Change::PlanMemory(v) => (&["plan_memory"], v.to_string()),
            Change::PickAutoRun(v) => (&["pick_auto_run"], v.to_string()),
            Change::OcrLocate(v) => (&["ocr_locate"], v.to_string()),
            Change::FallbackProvider(p) => (&["fallback", "provider"], p.name().to_owned()),
            Change::PlannerThinking(t) => (
                &["fallback", "planner_thinking"],
                match t {
                    crate::config::PlannerThinking::Off => "off",
                    crate::config::PlannerThinking::Default => "default",
                }
                .to_owned(),
            ),
            Change::KeepAudio(v) => (&["keep_audio"], v.to_string()),
            Change::LogText(v) => (&["log_text"], v.to_string()),
            Change::MenusEnabled(v) => (&["menus", "enabled"], v.to_string()),
            Change::FallbackEnabled(v) => (
                &["fallback", "provider"],
                if v { "anthropic" } else { "none" }.into(),
            ),
            Change::ConfirmCountdownMs(v) => (&["confirm_countdown_ms"], v.to_string()),
            Change::ShowCursor(v) => (&["show_cursor"], v.to_string()),
            Change::LearnEnabled(v) => (&["learn", "enabled"], v.to_string()),
            Change::SpeedMode(v) => (&["speed_mode"], speed_name(v).to_owned()),
            Change::BackgroundMode(v) => (&["background_mode"], v.to_string()),
            Change::Tier2Enabled(v) => (&["tier2", "enabled"], v.to_string()),
            Change::ShowMe(v) => (&["show_me"], v.to_string()),
            Change::SoundMatch(v) => (&["sound_match_enabled"], v.to_string()),
            Change::ActEarly(v) => (&["act_early"], v.to_string()),
            Change::MicMuted(v) => (&["mic_muted"], v.to_string()),
            Change::HandsFree(v) => (&["hands_free"], v.to_string()),
            // A JSON string is a YAML double-quoted scalar.
            Change::MicDevice(v) => (
                &["mic_device"],
                serde_json::to_string(&v).unwrap_or_else(|_| "\"\"".into()),
            ),
        };
        (path.iter().map(|k| (*k).to_owned()).collect(), value)
    }

    /// The configuration with this change.
    pub fn apply_to(&self, c: &mut Config) {
        match self.clone() {
            Change::KeepAudio(v) => c.keep_audio = v,
            Change::LogText(v) => c.log_text = v,
            Change::MenusEnabled(v) => c.menus.enabled = v,
            Change::FallbackEnabled(v) => {
                c.fallback.provider = match v {
                    true => FallbackProvider::Anthropic,
                    false => FallbackProvider::None,
                }
            }
            Change::ConfirmCountdownMs(v) => c.confirm_countdown_ms = v,
            Change::ShowCursor(v) => c.show_cursor = v,
            Change::LearnEnabled(v) => c.learn.enabled = v,
            Change::SpeedMode(v) => c.speed_mode = v,
            Change::BackgroundMode(v) => c.background_mode = v,
            Change::Tier2Enabled(v) => c.tier2.enabled = v,
            Change::ShowMe(v) => c.show_me = v,
            Change::SoundMatch(v) => c.sound_match_enabled = v,
            Change::ActEarly(v) => c.act_early = v,
            Change::MicDevice(v) => c.mic_device = v,
            Change::MicMuted(v) => c.mic_muted = v,
            Change::HandsFree(v) => c.hands_free = v,
            Change::Instructions(v) => c.instructions = v,
            Change::AppNote(id, v) => {
                c.app_notes.insert(id, v);
            }
            Change::PlanMemory(v) => c.plan_memory = v,
            Change::PickAutoRun(v) => c.pick_auto_run = v,
            Change::OcrLocate(v) => c.ocr_locate = v,
            Change::FallbackProvider(p) => c.fallback.provider = p,
            Change::PlannerThinking(t) => c.fallback.planner_thinking = t,
            Change::OpenAi(f) => {
                let o = &mut c.fallback.openai_compatible;
                match f {
                    OpenAiField::Label(v) => o.label = v,
                    OpenAiField::BaseUrl(v) => o.base_url = v,
                    OpenAiField::Model(v) => o.model = v,
                    OpenAiField::Output(v) => o.output = v,
                    OpenAiField::InputPrice(v) => o.input_usd_per_mtok = v,
                    OpenAiField::OutputPrice(v) => o.output_usd_per_mtok = v,
                }
            }
        }
    }
}

/// The values the shell can change, as in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    /// `keep_audio`.
    pub keep_audio: bool,
    /// `log_text`.
    pub log_text: bool,
    /// `menus.enabled`.
    pub menus_enabled: bool,
    /// `fallback.provider` is not `none`.
    pub fallback_enabled: bool,
    /// `confirm_countdown_ms`.
    pub confirm_countdown_ms: u64,
    /// `show_cursor`.
    pub show_cursor: bool,
    /// `learn.enabled`.
    pub learn_enabled: bool,
    /// `speed_mode`.
    pub speed_mode: reflex_types::SpeedMode,
    /// `background_mode`.
    pub background_mode: bool,
    /// `tier2.enabled`.
    pub tier2_enabled: bool,
    /// `show_me`.
    pub show_me: bool,
    /// `sound_match_enabled`.
    pub sound_match_enabled: bool,
    /// `act_early`.
    pub act_early: bool,
    /// `mic_device`; empty for the system default.
    pub mic_device: String,
    /// `mic_muted`.
    pub mic_muted: bool,
    /// `hands_free`, as running: `false` once it turned itself off.
    pub hands_free: bool,
}

impl From<&Config> for Values {
    fn from(c: &Config) -> Self {
        Values {
            keep_audio: c.keep_audio,
            log_text: c.log_text,
            menus_enabled: c.menus.enabled,
            fallback_enabled: c.fallback.provider != FallbackProvider::None,
            confirm_countdown_ms: c.confirm_countdown_ms,
            show_cursor: c.show_cursor,
            learn_enabled: c.learn.enabled,
            speed_mode: c.speed_mode,
            background_mode: c.background_mode,
            tier2_enabled: c.tier2.enabled,
            show_me: c.show_me,
            sound_match_enabled: c.sound_match_enabled,
            act_early: c.act_early,
            mic_device: c.mic_device.clone(),
            mic_muted: c.mic_muted,
            hands_free: c.hands_free,
        }
    }
}

/// The length of a line without its `\n` or `\r\n`.
fn body_len(line: &str) -> usize {
    let l = line.strip_suffix('\n').unwrap_or(line);
    l.strip_suffix('\r').unwrap_or(l).len()
}

/// Leading spaces of a line; `None` for a blank or comment-only line.
fn indent_of(line: &str) -> Option<usize> {
    let body = &line[..body_len(line)];
    let rest = body.trim_start_matches(' ');
    if rest.trim().is_empty() || rest.starts_with('#') {
        None
    } else {
        Some(body.len() - rest.len())
    }
}

/// When `line` (at `indent`) is `key:` followed by a value or nothing, the
/// byte span of the value (empty at the end of the body when there is
/// none): after the spaces past the colon, up to a ` #` comment or the end,
/// trailing spaces excluded.
fn value_span(line: &str, indent: usize, key: &str) -> Option<(usize, usize)> {
    let body = &line[..body_len(line)];
    let rest = body.get(indent..)?;
    if body[..indent].bytes().any(|b| b != b' ') {
        return None;
    }
    let after = rest.strip_prefix(key)?;
    let colon = after.len() - after.trim_start_matches(' ').len();
    let after_colon = after[colon..].strip_prefix(':')?;
    // `keyx:` is another key.
    let start = indent + key.len() + colon + 1;
    let lead = after_colon.len() - after_colon.trim_start_matches([' ', '\t']).len();
    let vstart = start + lead;
    let value_part = &body[vstart..];
    let vend_rel = if value_part.starts_with('#') {
        0
    } else if value_part.starts_with('"') {
        // A double-quoted scalar ends at its closing quote: a `#` inside
        // it is no comment.
        let mut escaped = false;
        let close = value_part
            .char_indices()
            .skip(1)
            .find(|&(_, c)| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            })
            .map(|(i, _)| i + 1);
        close.unwrap_or(value_part.len())
    } else {
        value_part
            .find(" #")
            .or_else(|| value_part.find("\t#"))
            .unwrap_or(value_part.len())
    };
    let vend = vstart + value_part[..vend_rel].trim_end().len();
    Some((vstart, vend))
}

/// `text` with the value at `path` (one top-level key, or a top-level
/// mapping and one key in it) set to `value`, every other byte kept. An
/// absent key is added: a top-level one at the end of the file, a nested
/// one after the last line of its mapping (the mapping itself at the end
/// when absent). `Err` when the file has the key in a form this does not
/// edit (a flow mapping such as `menus: {enabled: true}`, a value on the
/// next line).
pub fn edit_yaml(text: &str, path: &[&str], value: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let replace = |i: usize, (s, e): (usize, usize)| {
        let mut out = String::with_capacity(text.len() + value.len());
        for (n, l) in lines.iter().enumerate() {
            if n == i {
                out.push_str(&l[..s]);
                // A key with no value gets one space after its colon.
                if s == e && !l[..s].ends_with([' ', '\t']) {
                    out.push(' ');
                }
                out.push_str(value);
                out.push_str(&l[e..]);
            } else {
                out.push_str(l);
            }
        }
        out
    };
    let ends_open = !text.is_empty() && !text.ends_with('\n');
    let top = |key: &str| {
        lines.iter().enumerate().find_map(|(i, l)| {
            (indent_of(l) == Some(0))
                .then(|| value_span(l, 0, key))?
                .map(|s| (i, s))
        })
    };
    match path {
        [key] => match top(key) {
            Some((i, span)) if span.0 == span.1 => {
                // `key:` with nothing after it: the value is on the next
                // lines, or it is null. Only the null form is edited.
                let next = lines[i + 1..].iter().find_map(|l| indent_of(l));
                if next.is_some_and(|n| n > 0) {
                    return Err(format!("{key} has its value on the next line"));
                }
                Ok(replace(i, span))
            }
            Some((i, span)) => Ok(replace(i, span)),
            None => {
                let mut out = text.to_owned();
                if ends_open {
                    out.push_str(newline);
                }
                out.push_str(&format!("{key}: {value}{newline}"));
                Ok(out)
            }
        },
        [parent, key] => {
            let Some((p, span)) = top(parent) else {
                let mut out = text.to_owned();
                if ends_open {
                    out.push_str(newline);
                }
                out.push_str(&format!("{parent}:{newline}  {key}: {value}{newline}"));
                return Ok(out);
            };
            if span.0 != span.1 {
                return Err(format!(
                    "{parent} is written on one line; change {parent}.{key} by hand"
                ));
            }
            // The mapping: the lines after the parent up to the next line
            // at column 0.
            let mut child_indent = None;
            let mut last = p;
            for (i, l) in lines.iter().enumerate().skip(p + 1) {
                let Some(ind) = indent_of(l) else { continue };
                if ind == 0 {
                    break;
                }
                last = i;
                let ci = *child_indent.get_or_insert(ind);
                if ind == ci {
                    if let Some(span) = value_span(l, ci, key) {
                        if span.0 == span.1 {
                            return Err(format!("{parent}.{key} has its value on the next line"));
                        }
                        return Ok(replace(i, span));
                    }
                }
            }
            // Absent: added after the mapping's last line.
            let ci = child_indent.unwrap_or(2);
            let mut out = String::with_capacity(text.len() + 32);
            for (n, l) in lines.iter().enumerate() {
                out.push_str(l);
                if n == last {
                    if !l.ends_with('\n') {
                        out.push_str(newline);
                    }
                    out.push_str(&format!("{}{key}: {value}{newline}", " ".repeat(ci)));
                }
            }
            Ok(out)
        }
        [parent, mid, key] => {
            let Some((p, span)) = top(parent) else {
                return Err(format!(
                    "{parent} is missing; add {parent}.{mid}.{key} by hand"
                ));
            };
            if span.0 != span.1 {
                return Err(format!(
                    "{parent} is written on one line; change {parent}.{mid}.{key} by hand"
                ));
            }
            // The middle mapping, inside the parent's.
            let mut child_indent = None;
            let mut found = None;
            for (i, l) in lines.iter().enumerate().skip(p + 1) {
                let Some(ind) = indent_of(l) else { continue };
                if ind == 0 {
                    break;
                }
                let ci = *child_indent.get_or_insert(ind);
                if ind == ci {
                    if let Some(span) = value_span(l, ci, mid) {
                        found = Some((i, ci, span));
                        break;
                    }
                }
            }
            let Some((m, ci, span)) = found else {
                return Err(format!(
                    "{parent}.{mid} is missing; add {parent}.{mid}.{key} by hand"
                ));
            };
            if span.0 != span.1 {
                return Err(format!(
                    "{parent}.{mid} is written on one line; change {parent}.{mid}.{key} by hand"
                ));
            }
            let mut key_indent = None;
            let mut last = m;
            for (i, l) in lines.iter().enumerate().skip(m + 1) {
                let Some(ind) = indent_of(l) else { continue };
                if ind <= ci {
                    break;
                }
                last = i;
                let ki = *key_indent.get_or_insert(ind);
                if ind == ki {
                    if let Some(span) = value_span(l, ki, key) {
                        if span.0 == span.1 {
                            return Err(format!(
                                "{parent}.{mid}.{key} has its value on the next line"
                            ));
                        }
                        return Ok(replace(i, span));
                    }
                }
            }
            let ki = key_indent.unwrap_or(ci + 2);
            let mut out = String::with_capacity(text.len() + 32);
            for (n, l) in lines.iter().enumerate() {
                out.push_str(l);
                if n == last {
                    if !l.ends_with('\n') {
                        out.push_str(newline);
                    }
                    out.push_str(&format!("{}{key}: {value}{newline}", " ".repeat(ki)));
                }
            }
            Ok(out)
        }
        _ => Err("a settings path has one to three keys".into()),
    }
}

/// Why a change was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The shell's message was wrong (unknown key, wrong type, out of
    /// range): answered with an error.
    Bad(String),
    /// The configuration file could not be changed: answered with a
    /// notice. Nothing was applied.
    Config(String),
}

/// Writes one change to the configuration file at `path` and returns the
/// configuration the file now holds. The file is created with the
/// defaults when absent (as at start). Refused, the file untouched, when
/// it cannot be read, does not parse, holds the key in a form
/// [`edit_yaml`] does not edit, or would change anything else.
pub fn persist(path: &Path, change: &Change) -> Result<Config, String> {
    if !path.exists() {
        Config::load_or_create(path).map_err(|e| e.to_string())?;
    }
    // A link is followed: the file it names is changed, the link stays.
    let path =
        std::fs::canonicalize(path).map_err(|e| format!("config file {}: {e}", path.display()))?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("config file {}: {e}", path.display()))?;
    let before = Config::parse(&text).map_err(|e| {
        format!(
            "config file {} is not valid ({e}); fix it first",
            path.display()
        )
    })?;
    let (keys, value) = change.yaml();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let edited = edit_yaml(&text, &keys, &value)
        .map_err(|e| format!("config file {}: {e}", path.display()))?;
    let mut want = before;
    change.apply_to(&mut want);
    match Config::parse(&edited) {
        Ok(after) if after == want => {}
        _ => {
            return Err(format!(
                "config file {}: could not change {} safely; edit it by hand",
                path.display(),
                keys.join(".")
            ))
        }
    }
    write_atomic(&path, edited.as_bytes())
        .map_err(|e| format!("config file {}: {e}", path.display()))?;
    Ok(want)
}

/// Replaces `path` with `bytes` through a file beside it and a rename, with
/// the file's permissions, so a reader sees the old file or the new one.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let perms = std::fs::metadata(path)?.permissions();
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.yaml".into());
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        // Before any byte is written: never more readable than the file.
        std::fs::set_permissions(&tmp, perms)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The fallback the session uses: its planners and picker, all `None` when
/// off. Compared by identity.
#[derive(Clone, Default)]
pub struct FallbackSwap {
    /// The step planner ([`crate::fallback::Fallback::step_planner`]).
    pub planner: Option<Arc<dyn Planner>>,
    /// The routine picker.
    pub picker: Option<Arc<dyn crate::pick::RoutinePicker>>,
    /// The planner for vocabulary correction.
    pub vocab_planner: Option<Arc<dyn crate::vocab::VocabularyPlanner>>,
    /// Extra spoken forms.
    pub forms: Option<Arc<dyn crate::vocab::SpokenFormsSource>>,
    /// The apps step planning may run in (`fallback.plan_apps`).
    pub plan_apps: Vec<String>,
    /// The step planner's stats.
    pub plan_stats: Option<crate::fallback::PlanStatsSource>,
    /// Whether a pick and the planner's first turn may go out together.
    pub parallel_spend: Option<crate::fallback::ParallelSpend>,
    /// The provider's warm-up.
    pub warm: Option<crate::fallback::Warm>,
    /// The provider learning calls (see [`crate::learn`]).
    pub learn: Option<crate::learn::LearnSource>,
}

impl FallbackSwap {
    /// The parts of a built fallback, as the session takes them at start.
    pub fn of(fb: &crate::fallback::Fallback, cfg: &FallbackConfig) -> Self {
        FallbackSwap {
            planner: fb.step_planner(cfg),
            picker: fb.picker.clone(),
            vocab_planner: fb.vocab_planner.clone(),
            forms: fb.forms.clone(),
            plan_apps: cfg.plan_apps.clone(),
            plan_stats: fb.step_stats(cfg),
            learn: fb.learn.clone(),
            parallel_spend: fb.parallel_spend.clone(),
            warm: fb.warm.clone(),
        }
    }
}

impl std::fmt::Debug for FallbackSwap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FallbackSwap")
            .field("planner", &self.planner.is_some())
            .field("picker", &self.picker.is_some())
            .finish_non_exhaustive()
    }
}

fn same<T: ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl PartialEq for FallbackSwap {
    fn eq(&self, o: &Self) -> bool {
        same(&self.planner, &o.planner)
            && same(&self.picker, &o.picker)
            && same(&self.vocab_planner, &o.vocab_planner)
            && same(&self.forms, &o.forms)
            && same(&self.plan_stats, &o.plan_stats)
            && same(
                &self.learn.as_ref().map(|l| l.provider.clone()),
                &o.learn.as_ref().map(|l| l.provider.clone()),
            )
            && self.plan_apps == o.plan_apps
    }
}

impl Eq for FallbackSwap {}

/// A change the session applies itself, between requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSetting {
    /// Use menu routines or not.
    Menus(bool),
    /// The countdown of the prompts the session asks itself.
    Countdown(u64),
    /// A new fallback (or none).
    Fallback(FallbackSwap),
    /// Send the drawn cursor's positions or not (see
    /// [`crate::session::PointerParts`]).
    ShowCursor(bool),
    /// Learn routines from step-planned requests or not (see
    /// [`crate::learn`]).
    Learn(bool),
    /// The pause after each step of a live run.
    Speed(reflex_types::SpeedMode),
    /// Real input inside the app (pointer left alone) or driving.
    Background(bool),
    /// Use tier 2, the local decision model, or not (see [`crate::tier2`]).
    Tier2(bool),
    /// Show each step before it acts (see [`crate::session::Parts::show_me`]).
    ShowMe(bool),
    /// Compare short presses with the user's own sound exemplars.
    SoundMatch(bool),
    /// Start a clear, safe request before the key is released (see
    /// [`crate::early`]).
    ActEarly(bool),
    /// The planner's custom instructions and per-app notes.
    Instructions(reflex_plan::CustomInstructions),
    /// Pass the last few requests to the planner or not.
    PlanMemory(bool),
    /// Run a safe model pick straight away or always ask (see
    /// [`crate::pick::auto_run`]).
    PickAutoRun(bool),
    /// Read the text of the front window when a locate request finds
    /// nothing (see [`crate::ocr_locate`]).
    OcrLocate(bool),
}

/// The planner's custom instructions in `config`.
pub fn instructions_of(config: &Config) -> reflex_plan::CustomInstructions {
    reflex_plan::CustomInstructions::from_parts(
        &config.instructions,
        &config.app_notes,
        reflex_plan::InstructionLimits::default(),
    )
}

/// Builds the fallback when it is turned on, and its note.
pub type FallbackBuilder = Box<dyn Fn(&FallbackConfig) -> (FallbackSwap, String) + Send>;

/// What `reflex serve` needs to answer the Settings window.
pub struct SettingsHost {
    /// `config.yaml`. `None`: changes are refused (no support folder).
    pub config_path: Option<PathBuf>,
    /// The configuration as read at start or last written: the custom
    /// instructions, the OpenAI-compatible server and the destinations
    /// are read from it.
    pub config: Config,
    /// The values in effect.
    pub values: Values,
    /// The fallback's other settings (model, plan steps), for turning it
    /// on.
    pub fallback_config: FallbackConfig,
    /// The request log's switch (see [`crate::record::LogTextSwitch`]).
    /// `None`: a change applies at the next start.
    pub log_text: Option<Arc<AtomicBool>>,
    /// Starts or stops keeping presses. `None`: no transcriber; a change
    /// applies at the next start.
    pub keep_audio: Option<Box<dyn Fn(bool) + Send>>,
    /// Mutes or unmutes the transcriber. `None`: no transcriber; a change
    /// applies at the next start.
    pub mic_muted: Option<Box<dyn Fn(bool) + Send>>,
    /// Turns hands-free on or off. `None`: no transcriber; a change
    /// applies at the next start.
    pub hands_free: Option<Box<dyn Fn(bool) + Send>>,
    /// Builds the fallback. `None`: a change applies at the next start.
    pub build_fallback: Option<FallbackBuilder>,
    /// How many presses are kept.
    pub recordings: Box<dyn Fn() -> Option<u64> + Send>,
    /// Fallback spend today and this month, in US dollars.
    pub spend: Box<dyn Fn() -> Option<(f64, f64)> + Send>,
}

/// What a change asks of the rest of the engine.
#[derive(Debug, Default)]
pub struct Applied {
    /// For the session.
    pub session: Option<Input>,
    /// The confirmer's new countdown.
    pub countdown_ms: Option<u64>,
    /// A line for the user.
    pub notice: Option<String>,
}

impl SettingsHost {
    /// Where data may go under the configuration now (the `destinations`
    /// message).
    pub fn destinations(&self) -> Vec<crate::protocol::DestinationInfo> {
        crate::fallback::destinations(&self.config)
    }

    /// Builds the fallback [`Self::fallback_config`] names and hands it to
    /// the session (none when off).
    fn rebuild_fallback(&self, applied: &mut Applied) {
        if self.fallback_config.provider == FallbackProvider::None {
            applied.session = Some(Input::Setting(SessionSetting::Fallback(
                FallbackSwap::default(),
            )));
            applied.notice = Some("fallback off: unmatched requests say \"no match\"".into());
            return;
        }
        match &self.build_fallback {
            Some(build) => {
                let (swap, note) = build(&self.fallback_config);
                applied.session = Some(Input::Setting(SessionSetting::Fallback(swap)));
                applied.notice = Some(note);
            }
            None => {
                applied.notice = Some("fallback takes effect when Reflex restarts".into());
            }
        }
    }

    /// The full state for the shell. Reads the recordings folder and the
    /// spend ledger now.
    pub fn snapshot(&self) -> SettingsInfo {
        let v = &self.values;
        let spend = (self.spend)();
        SettingsInfo {
            keep_audio: v.keep_audio,
            log_text: v.log_text,
            menus_enabled: v.menus_enabled,
            fallback_enabled: v.fallback_enabled,
            confirm_countdown_ms: v.confirm_countdown_ms,
            show_cursor: v.show_cursor,
            learn_enabled: v.learn_enabled,
            speed_mode: Some(speed_name(v.speed_mode).to_owned()),
            background_mode: Some(v.background_mode),
            // Offered only when this build can run it: the shell's switch
            // stays disabled otherwise.
            tier2_enabled: crate::tier2::AVAILABLE.then_some(v.tier2_enabled),
            show_me: Some(v.show_me),
            sound_match_enabled: Some(v.sound_match_enabled),
            act_early: Some(v.act_early),
            mic_device: Some(v.mic_device.clone()),
            mic_muted: Some(v.mic_muted),
            hands_free: Some(v.hands_free),
            instructions: Some(self.config.instructions.clone()),
            app_notes: Some(
                self.config
                    .app_notes
                    .iter()
                    .filter(|(_, n)| !n.trim().is_empty())
                    .map(|(k, n)| (k.clone(), n.clone()))
                    .collect(),
            ),
            plan_memory: Some(self.config.plan_memory),
            pick_auto_run: Some(self.config.pick_auto_run),
            // Offered only when this build can read the screen.
            ocr_locate: crate::ocr_locate::AVAILABLE.then_some(self.config.ocr_locate),
            preferences: self
                .config_path
                .as_deref()
                .and_then(std::path::Path::parent)
                .and_then(|d| {
                    crate::prefs::Preferences::load(&d.join(crate::prefs::PREFERENCES_FILE))
                        .ok()
                        .map(Box::new)
                }),
            fallback_provider: Some(self.config.fallback.provider.name().to_owned()),
            openai: Some(crate::protocol::OpenAiInfo::of(
                &self.config.fallback.openai_compatible,
            )),
            recordings: (self.recordings)(),
            spend_today_usd: spend.map(|s| s.0),
            spend_month_usd: spend.map(|s| s.1),
        }
    }

    /// Handles one `set_setting`: checks it, writes it to `config.yaml`,
    /// then applies it. Nothing is applied unless it was written.
    pub fn set(&mut self, key: &str, value: &serde_json::Value) -> Result<Applied, Refused> {
        let change = Change::parse(key, value).map_err(Refused::Bad)?;
        let Some(path) = self.config_path.clone() else {
            return Err(Refused::Config(
                "settings: no support folder (HOME is not set); nothing changed".into(),
            ));
        };
        let written = persist(&path, &change)
            .map_err(|e| Refused::Config(format!("settings: {e}; nothing changed")))?;
        self.config = written.clone();
        let mut applied = Applied::default();
        let restart = |what: &str| Some(format!("{what} takes effect when Reflex restarts"));
        match change {
            Change::Instructions(_) | Change::AppNote(..) => {
                applied.session = Some(Input::Setting(SessionSetting::Instructions(
                    instructions_of(&written),
                )));
            }
            Change::PlanMemory(on) => {
                applied.session = Some(Input::Setting(SessionSetting::PlanMemory(on)));
            }
            Change::PickAutoRun(on) => {
                applied.session = Some(Input::Setting(SessionSetting::PickAutoRun(on)));
            }
            Change::OcrLocate(on) => {
                applied.session = Some(Input::Setting(SessionSetting::OcrLocate(on)));
            }
            Change::FallbackProvider(p) => {
                self.values.fallback_enabled = p != FallbackProvider::None;
                self.fallback_config = written.fallback.clone();
                self.rebuild_fallback(&mut applied);
            }
            Change::PlannerThinking(_) => {
                self.fallback_config = written.fallback.clone();
                self.rebuild_fallback(&mut applied);
            }
            Change::OpenAi(_) => {
                self.fallback_config = written.fallback.clone();
                if written.fallback.provider == FallbackProvider::OpenaiCompatible {
                    self.rebuild_fallback(&mut applied);
                }
            }
            Change::LogText(on) => {
                self.values.log_text = on;
                match &self.log_text {
                    Some(flag) => flag.store(on, Ordering::SeqCst),
                    None => applied.notice = restart("log_text"),
                }
            }
            Change::KeepAudio(on) => {
                self.values.keep_audio = on;
                match &self.keep_audio {
                    Some(set) => {
                        set(on);
                        applied.notice = crate::cli::keep_audio_note(on);
                    }
                    None => applied.notice = restart("keep_audio"),
                }
            }
            Change::ConfirmCountdownMs(ms) => {
                self.values.confirm_countdown_ms = ms;
                applied.countdown_ms = Some(ms);
                applied.session = Some(Input::Setting(SessionSetting::Countdown(ms)));
            }
            Change::ShowCursor(on) => {
                self.values.show_cursor = on;
                applied.session = Some(Input::Setting(SessionSetting::ShowCursor(on)));
            }
            Change::SpeedMode(m) => {
                self.values.speed_mode = m;
                applied.session = Some(Input::Setting(SessionSetting::Speed(m)));
            }
            Change::BackgroundMode(on) => {
                self.values.background_mode = on;
                applied.session = Some(Input::Setting(SessionSetting::Background(on)));
            }
            Change::Tier2Enabled(on) => {
                self.values.tier2_enabled = on;
                applied.session = Some(Input::Setting(SessionSetting::Tier2(on)));
            }
            Change::ShowMe(on) => {
                self.values.show_me = on;
                applied.session = Some(Input::Setting(SessionSetting::ShowMe(on)));
            }
            Change::SoundMatch(on) => {
                self.values.sound_match_enabled = on;
                applied.session = Some(Input::Setting(SessionSetting::SoundMatch(on)));
            }
            Change::ActEarly(on) => {
                self.values.act_early = on;
                applied.session = Some(Input::Setting(SessionSetting::ActEarly(on)));
            }
            Change::MicMuted(on) => {
                self.values.mic_muted = on;
                match &self.mic_muted {
                    Some(set) => set(on),
                    None => applied.notice = restart("mic_muted"),
                }
            }
            Change::HandsFree(on) => {
                self.values.hands_free = on;
                match &self.hands_free {
                    Some(set) => {
                        set(on);
                        if on && self.values.mic_muted {
                            applied.notice = Some(
                                "hands-free is on, but the microphone is muted: it listens once unmuted"
                                    .into(),
                            );
                        }
                    }
                    None => applied.notice = restart("hands_free"),
                }
            }
            Change::MicDevice(id) => {
                // The recognizer opens its device when it starts.
                self.values.mic_device = id;
                applied.notice = restart("mic_device");
            }
            Change::LearnEnabled(on) => {
                self.values.learn_enabled = on;
                applied.session = Some(Input::Setting(SessionSetting::Learn(on)));
                if on && !self.values.fallback_enabled {
                    applied.notice =
                        Some("learning is on, but needs the fallback on to learn anything".into());
                }
            }
            Change::MenusEnabled(on) => {
                self.values.menus_enabled = on;
                applied.session = Some(Input::Setting(SessionSetting::Menus(on)));
            }
            Change::FallbackEnabled(on) => {
                self.values.fallback_enabled = on;
                // The model and plan_steps as the file says now.
                self.fallback_config = written.fallback.clone();
                match (&self.build_fallback, on) {
                    (_, false) => {
                        applied.session = Some(Input::Setting(SessionSetting::Fallback(
                            FallbackSwap::default(),
                        )));
                        applied.notice =
                            Some("fallback off: unmatched requests say \"no match\"".into());
                    }
                    (Some(build), true) => {
                        let (swap, note) = build(&self.fallback_config);
                        applied.session = Some(Input::Setting(SessionSetting::Fallback(swap)));
                        applied.notice = Some(note);
                    }
                    (None, true) => applied.notice = restart("fallback"),
                }
            }
        }
        Ok(applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_FILE;

    fn edit(text: &str, path: &[&str], v: &str) -> String {
        edit_yaml(text, path, v).unwrap()
    }

    #[test]
    fn only_the_value_changes_and_comments_stay() {
        let t = "a: 1\nkeep_audio: false   # note\n# keep_audio: true\nb: 2\n";
        assert_eq!(
            edit(t, &["keep_audio"], "true"),
            "a: 1\nkeep_audio: true   # note\n# keep_audio: true\nb: 2\n"
        );
        // `keep_audio_x` is another key; absent keys go at the end.
        let t = "keep_audio_x: 1";
        assert_eq!(
            edit(t, &["keep_audio"], "true"),
            "keep_audio_x: 1\nkeep_audio: true\n"
        );
        assert_eq!(edit("", &["log_text"], "false"), "log_text: false\n");
        // CRLF is kept.
        assert_eq!(
            edit("log_text: true\r\nx: 1\r\n", &["log_text"], "false"),
            "log_text: false\r\nx: 1\r\n"
        );
    }

    #[test]
    fn nested_values_are_found_added_or_refused() {
        let t = "menus:\n  # comment\n  enabled: false  # off\nother: 1\n";
        assert_eq!(
            edit(t, &["menus", "enabled"], "true"),
            "menus:\n  # comment\n  enabled: true  # off\nother: 1\n"
        );
        let t = "fallback:\n    model: \"\"\n\nlog_text: true\n";
        assert_eq!(
            edit(t, &["fallback", "provider"], "anthropic"),
            "fallback:\n    model: \"\"\n    provider: anthropic\n\nlog_text: true\n"
        );
        assert_eq!(
            edit("log_text: true\n", &["menus", "enabled"], "true"),
            "log_text: true\nmenus:\n  enabled: true\n"
        );
        assert!(edit_yaml("menus: {enabled: false}\n", &["menus", "enabled"], "true").is_err());
        // A deeper `enabled` is not the mapping's own.
        let t = "menus:\n  x:\n    enabled: 1\n";
        assert_eq!(
            edit(t, &["menus", "enabled"], "true"),
            "menus:\n  x:\n    enabled: 1\n  enabled: true\n"
        );
    }

    #[test]
    fn every_key_of_the_default_file_is_edited_in_place() {
        for (key, value) in [
            ("keep_audio", serde_json::json!(true)),
            ("log_text", serde_json::json!(false)),
            ("menus_enabled", serde_json::json!(true)),
            ("fallback_enabled", serde_json::json!(true)),
            ("confirm_countdown_ms", serde_json::json!(30000)),
            ("show_cursor", serde_json::json!(false)),
            ("learn_enabled", serde_json::json!(true)),
            ("speed_mode", serde_json::json!("fast")),
            ("background_mode", serde_json::json!(true)),
            ("show_me", serde_json::json!(true)),
            ("sound_match_enabled", serde_json::json!(true)),
            ("act_early", serde_json::json!(true)),
            ("mic_device", serde_json::json!("BuiltInMicrophoneDevice")),
            ("mic_muted", serde_json::json!(true)),
            ("hands_free", serde_json::json!(true)),
            ("plan_memory", serde_json::json!(true)),
            ("pick_auto_run", serde_json::json!(false)),
            (
                "instructions",
                serde_json::json!("Prefer keyboard shortcuts. Use #general"),
            ),
            ("fallback_provider", serde_json::json!("openai_compatible")),
            ("openai_label", serde_json::json!("ollama")),
            (
                "openai_base_url",
                serde_json::json!("http://localhost:11434/v1"),
            ),
            ("openai_model", serde_json::json!("qwen3:8b")),
            ("openai_output", serde_json::json!("tools")),
            ("openai_input_usd_per_mtok", serde_json::json!(0.5)),
            ("openai_output_usd_per_mtok", serde_json::json!(1.5)),
        ] {
            let change = Change::parse(key, &value).unwrap();
            let (path, v) = change.yaml();
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            let out = edit(DEFAULT_FILE, &path, &v);
            assert_eq!(
                out.lines().count(),
                DEFAULT_FILE.lines().count(),
                "{key}: no line added"
            );
            let changed: Vec<_> = DEFAULT_FILE
                .lines()
                .zip(out.lines())
                .filter(|(a, b)| a != b)
                .collect();
            assert_eq!(changed.len(), 1, "{key}: one line: {changed:?}");
            let mut want = Config::default();
            change.apply_to(&mut want);
            assert_eq!(Config::parse(&out).unwrap(), want);
        }
    }

    #[test]
    fn ocr_locate_is_offered_only_in_a_build_that_can_read_the_screen() {
        let parsed = Change::parse("ocr_locate", &serde_json::json!(true));
        if crate::ocr_locate::AVAILABLE {
            assert_eq!(parsed.unwrap(), Change::OcrLocate(true));
        } else {
            assert!(parsed.unwrap_err().contains("cannot read the screen"));
        }
        // Written in place either way, on its own line of the default file.
        let change = Change::OcrLocate(true);
        let (path, v) = change.yaml();
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let out = edit(DEFAULT_FILE, &path, &v);
        assert_eq!(out.lines().count(), DEFAULT_FILE.lines().count());
        assert!(Config::parse(&out).unwrap().ocr_locate);
        assert!(!Config::default().ocr_locate, "off by default");
    }

    #[test]
    fn app_notes_are_added_changed_and_cleared_under_their_mapping() {
        let note = |id: &str, text: &str| {
            Change::parse(
                "app_note",
                &serde_json::json!({"bundle_id": id, "text": text}),
            )
            .unwrap()
        };
        let mut text = DEFAULT_FILE.to_owned();
        let mut want = Config::default();
        for change in [
            note(
                "com.apple.Notes",
                "New notes go in the \"Inbox\" folder # not a comment",
            ),
            note("com.tinyspeck.slackmacgap", "Post in #general"),
            note("com.apple.Notes", "Use the Work folder"),
            note("com.tinyspeck.slackmacgap", ""),
        ] {
            let (path, v) = change.yaml();
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            text = edit(&text, &path, &v);
            change.apply_to(&mut want);
            assert_eq!(Config::parse(&text).unwrap(), want, "{text}");
        }
        assert_eq!(want.app_notes["com.apple.Notes"], "Use the Work folder");
        // An empty note is none for the planner.
        let i = instructions_of(&want);
        assert_eq!(i.app("com.apple.notes"), Some("Use the Work folder"));
        assert_eq!(i.app("com.tinyspeck.slackmacgap"), None);
        for bad in [
            serde_json::json!({"bundle_id": "../x", "text": "a"}),
            serde_json::json!({"bundle_id": "com.a"}),
            serde_json::json!("com.a"),
            serde_json::json!({"bundle_id": "com.a", "text": "x".repeat(NOTE_MAX + 1)}),
        ] {
            assert!(Change::parse("app_note", &bad).is_err(), "{bad}");
        }
        assert!(Change::parse("openai_base_url", &serde_json::json!("a\nb")).is_err());
        assert!(Change::parse("openai_input_usd_per_mtok", &serde_json::json!(-1)).is_err());
        assert!(Change::parse("openai_output", &serde_json::json!("xml")).is_err());
        assert!(Change::parse("fallback_provider", &serde_json::json!("gpt")).is_err());
    }

    #[test]
    fn bad_keys_types_and_ranges_are_refused() {
        fn j(v: impl serde::Serialize) -> serde_json::Value {
            serde_json::to_value(v).unwrap()
        }
        assert!(Change::parse("talk_key", &j("fn")).is_err());
        assert!(Change::parse("log_text", &j(1)).is_err());
        assert!(Change::parse("log_text", &j("true")).is_err());
        assert!(Change::parse("confirm_countdown_ms", &j(true)).is_err());
        assert!(Change::parse("confirm_countdown_ms", &j(2999)).is_err());
        assert!(Change::parse("confirm_countdown_ms", &j(60001)).is_err());
        assert!(Change::parse("confirm_countdown_ms", &j(-5)).is_err());
        assert!(Change::parse("confirm_countdown_ms", &j(4000.5)).is_err());
        assert_eq!(
            Change::parse("confirm_countdown_ms", &j(3000)),
            Ok(Change::ConfirmCountdownMs(3000))
        );
        assert_eq!(
            Change::parse("speed_mode", &j("deliberate")),
            Ok(Change::SpeedMode(reflex_types::SpeedMode::Deliberate))
        );
        assert!(Change::parse("speed_mode", &j("slow")).is_err());
        assert!(Change::parse("background_mode", &j("yes")).is_err());
        assert!(Change::parse("x", &j(true))
            .unwrap_err()
            .contains("set_setting"));
    }

    #[test]
    fn the_planners_thinking_is_a_setting_written_under_fallback() {
        use crate::config::PlannerThinking;
        let c = Change::parse("planner_thinking", &serde_json::json!("default")).unwrap();
        assert_eq!(c, Change::PlannerThinking(PlannerThinking::Default));
        assert_eq!(
            c.yaml(),
            (
                vec!["fallback".to_owned(), "planner_thinking".to_owned()],
                "default".to_owned()
            )
        );
        let mut config = Config::default();
        assert_eq!(config.fallback.planner_thinking, PlannerThinking::Off);
        c.apply_to(&mut config);
        assert_eq!(config.fallback.planner_thinking, PlannerThinking::Default);
        assert!(Change::parse("planner_thinking", &serde_json::json!("high")).is_err());
    }
}
