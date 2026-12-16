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

/// Dry run or real input at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// Print what would happen; deliver nothing (the default).
    #[default]
    Dry,
    /// Deliver real input from the start. The menu bar shows it.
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
}

/// The fallback model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fallback {
    /// The provider.
    pub provider: FallbackProvider,
    /// The model name; empty means the provider's default.
    pub model: String,
}

impl Default for Fallback {
    fn default() -> Self {
        Fallback {
            provider: FallbackProvider::None,
            model: String::new(),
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

/// Everything in `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The key held to talk.
    pub talk_key: TalkKey,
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
            start_mode: StartMode::Dry,
            fallback: Fallback::default(),
            overlay: Overlay::default(),
            confirm_countdown_ms: 8000,
            project_dirs: Vec::new(),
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

# dry: show what would happen, deliver nothing (default).
# real: deliver real input from the start (the menu bar shows REAL).
start_mode: dry

# The model that takes requests no route matches.
# provider: none (say \"no match\") or anthropic (key from the Keychain or
# the ANTHROPIC_API_KEY environment variable, never from this file).
fallback:
  provider: none
  model: \"\"

# The one-line overlay.
overlay:
  position: top        # top or bottom of the main screen
  linger_ms: 2500      # how long a result stays before it fades

# Countdown of the confirm prompt, when the safety gate gives none.
# Running out always cancels.
confirm_countdown_ms: 8000

# Project folders. When the frontmost window's title names one, its
# dependency and repository names help correct what you said.
# Example: project_dirs: [\"~/code/myapp\"]
project_dirs: []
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
