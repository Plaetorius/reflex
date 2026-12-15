use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Modifier keys held during a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Modifiers {
    /// Command on macOS, Windows key elsewhere.
    pub cmd: bool,
    /// Control.
    pub ctrl: bool,
    /// Option on macOS, Alt elsewhere.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
}

/// A key with its modifiers, written `cmd+shift+p`, `return` or `esc`.
///
/// The key name is lowercase. Named keys are `return`, `tab`, `space`,
/// `escape`, `delete`, `up`, `down`, `left`, `right`, `home`, `end`,
/// `pageup`, `pagedown` and `f1` to `f12`. Any other key is one character.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    /// Modifiers held.
    pub mods: Modifiers,
    /// Lowercase key name.
    pub key: String,
}

impl KeyChord {
    /// True when pressing the chord types one character: a single-character
    /// key or `space`, with neither `cmd` nor `ctrl` held. `alt` does not
    /// stop a key from typing: on macOS it selects another character.
    pub fn types_character(&self) -> bool {
        let m = &self.mods;
        !(m.cmd || m.ctrl) && (self.key == "space" || self.key.chars().count() == 1)
    }
}

/// A key chord could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyError {
    /// The chord was empty or ended with `+`.
    #[error("key chord has no key: {0:?}")]
    MissingKey(String),
    /// A part before the final key was not a known modifier.
    #[error("unknown modifier {0:?}")]
    UnknownModifier(String),
    /// The key name is not a named key or a single character.
    #[error("unknown key {0:?}")]
    UnknownKey(String),
}

const NAMED: &[&str] = &[
    "return", "tab", "space", "escape", "delete", "up", "down", "left", "right", "home", "end",
    "pageup", "pagedown",
];

/// False for control characters, whitespace, and invisible format
/// characters (zero-width, direction marks, byte order mark).
fn is_visible_key(c: char) -> bool {
    !(c.is_control()
        || c.is_whitespace()
        || matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'))
}

fn canonical_key(raw: &str) -> Option<String> {
    let k = raw.to_lowercase();
    let k = match k.as_str() {
        "enter" => "return",
        "esc" => "escape",
        "backspace" => "delete",
        other => other,
    };
    if NAMED.contains(&k) {
        return Some(k.to_owned());
    }
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // A one-character key is a visible character. A newline here would
        // be a `return` press the safety gate reads as an ordinary key.
        return is_visible_key(c).then(|| k.to_owned());
    }
    if let Some(n) = k.strip_prefix('f') {
        if matches!(n.parse::<u8>(), Ok(1..=12)) {
            return Some(k.to_owned());
        }
    }
    None
}

impl FromStr for KeyChord {
    type Err = KeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        // A trailing "+" means the key itself is "+", as in "cmd++".
        let (head, key) = if trimmed == "+" {
            ("", "+")
        } else if let Some(h) = trimmed.strip_suffix("++") {
            (h, "+")
        } else {
            match trimmed.rsplit_once('+') {
                Some((h, k)) => (h, k),
                None => ("", trimmed),
            }
        };
        if key.trim().is_empty() {
            return Err(KeyError::MissingKey(s.to_owned()));
        }
        let mut mods = Modifiers::default();
        for part in head.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_lowercase().as_str() {
                "cmd" | "command" | "meta" | "super" => mods.cmd = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" | "opt" | "option" => mods.alt = true,
                "shift" => mods.shift = true,
                _ => return Err(KeyError::UnknownModifier(part.to_owned())),
            }
        }
        let key =
            canonical_key(key.trim()).ok_or_else(|| KeyError::UnknownKey(key.trim().to_owned()))?;
        Ok(KeyChord { mods, key })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.mods.cmd, "cmd"),
            (self.mods.ctrl, "ctrl"),
            (self.mods.alt, "alt"),
            (self.mods.shift, "shift"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_and_invisible_characters_are_not_keys() {
        for bad in [
            "cmd+\u{1b}",
            "\u{7}",
            "shift+\u{200b}",
            "\u{202e}",
            "alt+\u{0}",
            "\u{feff}",
        ] {
            assert!(bad.parse::<KeyChord>().is_err(), "{bad:?}");
        }
        assert!("cmd+\n".parse::<KeyChord>().is_err());
        assert!("é".parse::<KeyChord>().is_ok());
    }

    #[test]
    fn parses_and_prints() {
        let c: KeyChord = "Cmd+Shift+P".parse().unwrap();
        assert!(c.mods.cmd && c.mods.shift && !c.mods.alt);
        assert_eq!(c.key, "p");
        assert_eq!(c.to_string(), "cmd+shift+p");
        assert_eq!("enter".parse::<KeyChord>().unwrap().key, "return");
        assert_eq!("esc".parse::<KeyChord>().unwrap().key, "escape");
        assert_eq!("cmd++".parse::<KeyChord>().unwrap().key, "+");
        assert_eq!("f5".parse::<KeyChord>().unwrap().key, "f5");
    }

    #[test]
    fn rejects_bad_chords() {
        assert!(matches!(
            "hyper+k".parse::<KeyChord>(),
            Err(KeyError::UnknownModifier(_))
        ));
        assert!(matches!(
            "cmd+bogus".parse::<KeyChord>(),
            Err(KeyError::UnknownKey(_))
        ));
        assert!(matches!(
            "".parse::<KeyChord>(),
            Err(KeyError::MissingKey(_))
        ));
        assert!(matches!(
            "f13".parse::<KeyChord>(),
            Err(KeyError::UnknownKey(_))
        ));
    }
}
