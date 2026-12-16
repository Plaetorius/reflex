//! Virtual key codes for [`KeyChord`] keys (`kVK_*` in `Events.h`, ANSI
//! layout). Typed text never goes through this table: it is sent as
//! Unicode strings.

use super::ffi;
use reflex_types::KeyChord;

/// The key code of a chord's key, or `None` when the key has no fixed code
/// (a non-ANSI character, sent through its Unicode string instead).
pub fn keycode(key: &str) -> Option<u16> {
    Some(match key {
        "return" => 36,
        "tab" => 48,
        "space" => 49,
        "delete" => 51,
        "escape" => 53,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "home" => 115,
        "end" => 119,
        "pageup" => 116,
        "pagedown" => 121,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        k => {
            let mut chars = k.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            ansi(c)?
        }
    })
}

fn ansi(c: char) -> Option<u16> {
    Some(match c.to_ascii_lowercase() {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' => 18,
        '2' => 19,
        '3' => 20,
        '4' => 21,
        '6' => 22,
        '5' => 23,
        '=' | '+' => 24,
        '9' => 25,
        '7' => 26,
        '-' => 27,
        '8' => 28,
        '0' => 29,
        ']' => 30,
        'o' => 31,
        'u' => 32,
        '[' => 33,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        '\'' => 39,
        'k' => 40,
        ';' => 41,
        '\\' => 42,
        ',' => 43,
        '/' => 44,
        'n' => 45,
        'm' => 46,
        '.' => 47,
        '`' => 50,
        _ => return None,
    })
}

/// The modifier flags of a chord.
pub fn flags(chord: &KeyChord) -> ffi::CGEventFlags {
    let m = chord.mods;
    let mut f = 0;
    if m.cmd {
        f |= ffi::kCGEventFlagMaskCommand;
    }
    if m.ctrl {
        f |= ffi::kCGEventFlagMaskControl;
    }
    if m.alt {
        f |= ffi::kCGEventFlagMaskAlternate;
    }
    if m.shift {
        f |= ffi::kCGEventFlagMaskShift;
    }
    f
}

/// The modifier keys a chord holds, as (key code, flag), in the order they
/// are pressed: command 55, shift 56, option 58, control 59.
pub fn modifier_keys(chord: &KeyChord) -> Vec<(u16, ffi::CGEventFlags)> {
    let m = chord.mods;
    [
        (m.cmd, 55, ffi::kCGEventFlagMaskCommand),
        (m.shift, 56, ffi::kCGEventFlagMaskShift),
        (m.alt, 58, ffi::kCGEventFlagMaskAlternate),
        (m.ctrl, 59, ffi::kCGEventFlagMaskControl),
    ]
    .into_iter()
    .filter(|(on, _, _)| *on)
    .map(|(_, code, flag)| (code, flag))
    .collect()
}
