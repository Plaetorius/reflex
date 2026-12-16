//! Virtual key codes for [`KeyChord`] keys (plan v2, 8.3: translate
//! shortcuts through the active keyboard layout before posting keys).
//!
//! - Keys that are not characters (`return`, `tab`, `space`, the arrows,
//!   `home`/`end`, the page keys, `f1` to `f12`, `delete`, `escape`) have
//!   one physical key code on every layout (`kVK_*` in `Events.h`); those
//!   stay fixed.
//! - A character key is looked up in the user's active layout
//!   ([`LayoutMap`], read by `super::layout`): the key that types that
//!   character, so `cmd+w` presses the key labelled W on AZERTY or Dvorak,
//!   not the key in the US position. With command held, the layout's
//!   command layer is asked first ("Dvorak - QWERTY ⌘" switches to QWERTY
//!   under command), then its plain layer, then its shift layer (on AZERTY
//!   the digits are shifted; `cmd+1` is the `&` key, as AppKit matches it).
//!   After the active layout, the current ASCII-capable layout is asked
//!   (a Cyrillic or Greek layout keeps shortcuts on the Latin keys).
//! - Only when no layout can be read is the fixed ANSI (US) table used.
//!   A character the readable layouts cannot type has no key code: a
//!   shortcut on it is refused rather than pressing the wrong key.
//!
//! Typed text never goes through this table: it is sent as Unicode
//! strings.

use super::ffi;
use reflex_types::KeyChord;
use std::collections::HashMap;
use std::sync::Arc;

/// The key code of a key that is not a character, on every layout.
fn named(key: &str) -> Option<u16> {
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
        _ => return None,
    })
}

/// A layer of a layout: which modifiers are held when a key is translated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// No modifier.
    Plain,
    /// Shift held.
    Shift,
    /// Command held.
    Command,
}

/// Key codes of the numeric keypad (`kVK_ANSI_Keypad*`): never chosen for
/// a character, so `1` is the key on the main row.
const KEYPAD: &[u16] = &[
    65, 67, 69, 71, 75, 76, 78, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91, 92,
];

/// One keyboard layout's map from the character a key types to its key
/// code, per [`Layer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutMap {
    /// The layout's input source id (`com.apple.keylayout.French`).
    pub id: String,
    plain: HashMap<char, u16>,
    shift: HashMap<char, u16>,
    command: HashMap<char, u16>,
}

impl LayoutMap {
    /// Builds the map by asking `translate` what each key code types in
    /// each layer (`None`: nothing, or a dead key without output). Key codes
    /// 0 to 127 are asked, keypad keys left out; the lowest code wins a
    /// character two keys type. Characters are kept lowercased, control
    /// characters dropped.
    pub fn build(id: &str, translate: impl Fn(u16, Layer) -> Option<char>) -> LayoutMap {
        let layer = |l: Layer| {
            let mut m = HashMap::new();
            for code in (0u16..128).filter(|c| !KEYPAD.contains(c)) {
                if let Some(c) = translate(code, l).filter(|c| !c.is_control()) {
                    m.entry(lower(c)).or_insert(code);
                }
            }
            m
        };
        LayoutMap {
            id: id.to_owned(),
            plain: layer(Layer::Plain),
            shift: layer(Layer::Shift),
            command: layer(Layer::Command),
        }
    }

    /// The key code that types `c` (lowercased), with command held or not.
    pub fn find(&self, c: char, command: bool) -> Option<u16> {
        let c = lower(c);
        let first = command.then(|| self.command.get(&c)).flatten();
        first
            .or_else(|| self.plain.get(&c))
            .or_else(|| self.shift.get(&c))
            .copied()
    }
}

fn lower(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// The key code of a chord's key. `layouts` are the layouts read now, the
/// active one first; `None` when none could be read, and only then is the
/// fixed ANSI table used. `None` when the key has no code: a named key
/// this table does not know, or a character no readable layout types.
pub fn keycode(key: &str, command: bool, layouts: Option<&[Arc<LayoutMap>]>) -> Option<u16> {
    if let Some(code) = named(key) {
        return Some(code);
    }
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match layouts {
        Some(maps) => maps.iter().find_map(|m| m.find(c, command)),
        None => ansi(c),
    }
}

/// The US (ANSI) position of a character: the fallback when no layout can
/// be read.
pub fn ansi(c: char) -> Option<u16> {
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
    modifier_keys_of(flags(chord))
}

/// The modifier keys behind `flags`, as (key code, flag), in pressing
/// order. Flags with no key of their own (function, numeric pad) are left
/// on the events only.
pub fn modifier_keys_of(flags: ffi::CGEventFlags) -> Vec<(u16, ffi::CGEventFlags)> {
    [
        (55, ffi::kCGEventFlagMaskCommand),
        (56, ffi::kCGEventFlagMaskShift),
        (58, ffi::kCGEventFlagMaskAlternate),
        (59, ffi::kCGEventFlagMaskControl),
    ]
    .into_iter()
    .filter(|(_, flag)| flags & flag != 0)
    .collect()
}

#[cfg(test)]
pub(crate) mod fakes {
    //! Fake layouts: what each key types, per layer, for the keys the
    //! tests use (the rest type nothing).
    use super::*;

    /// US positions of the letters, digits and a few signs.
    fn us(code: u16) -> Option<char> {
        (' '..='~').find(|&c| ansi(c) == Some(code) && !c.is_ascii_uppercase() && c != '+')
    }

    /// The US layout: shift gives the upper case or the shifted sign.
    pub fn us_layout() -> LayoutMap {
        LayoutMap::build("com.apple.keylayout.US", |code, layer| {
            let c = us(code)?;
            Some(match layer {
                Layer::Shift => shifted_us(c),
                _ => c,
            })
        })
    }

    fn shifted_us(c: char) -> char {
        match c {
            '1' => '!',
            '2' => '@',
            '3' => '#',
            '4' => '$',
            '5' => '%',
            '6' => '^',
            '7' => '&',
            '8' => '*',
            '9' => '(',
            '0' => ')',
            '=' => '+',
            '-' => '_',
            c => c.to_ascii_uppercase(),
        }
    }

    /// French AZERTY: A/Q and Z/W swapped, M where US has `;`, the comma
    /// where US has M, and the digits only with shift (`&é"'(§è!çà`).
    pub fn azerty() -> LayoutMap {
        let plain = |code: u16| -> Option<char> {
            Some(match code {
                0 => 'q',
                12 => 'a',
                6 => 'w',
                13 => 'z',
                41 => 'm',
                46 => ',',
                18 => '&',
                19 => 'é',
                20 => '"',
                21 => '\'',
                23 => '(',
                22 => '§',
                26 => 'è',
                28 => '!',
                25 => 'ç',
                29 => 'à',
                c => us(c).filter(|ch| ch.is_ascii_lowercase())?,
            })
        };
        LayoutMap::build("com.apple.keylayout.French", move |code, layer| {
            let p = plain(code)?;
            Some(match (layer, code) {
                (Layer::Shift, 18) => '1',
                (Layer::Shift, 19) => '2',
                (Layer::Shift, 20) => '3',
                (Layer::Shift, 21) => '4',
                (Layer::Shift, 23) => '5',
                (Layer::Shift, 22) => '6',
                (Layer::Shift, 26) => '7',
                (Layer::Shift, 28) => '8',
                (Layer::Shift, 25) => '9',
                (Layer::Shift, 29) => '0',
                (Layer::Shift, _) => p.to_uppercase().next().unwrap_or(p),
                _ => p,
            })
        })
    }

    /// Dvorak letters by US position; `command_qwerty` gives the command
    /// layer the US letters ("Dvorak - QWERTY ⌘").
    pub fn dvorak(command_qwerty: bool) -> LayoutMap {
        // US key → Dvorak character for the letter rows.
        let swap: &[(char, char)] = &[
            ('q', '\''),
            ('w', ','),
            ('e', '.'),
            ('r', 'p'),
            ('t', 'y'),
            ('y', 'f'),
            ('u', 'g'),
            ('i', 'c'),
            ('o', 'r'),
            ('p', 'l'),
            ('a', 'a'),
            ('s', 'o'),
            ('d', 'e'),
            ('f', 'u'),
            ('g', 'i'),
            ('h', 'd'),
            ('j', 'h'),
            ('k', 't'),
            ('l', 'n'),
            (';', 's'),
            ('z', ';'),
            ('x', 'q'),
            ('c', 'j'),
            ('v', 'k'),
            ('b', 'x'),
            ('n', 'b'),
            ('m', 'm'),
            (',', 'w'),
            ('.', 'v'),
            ('/', 'z'),
        ];
        let swap: Vec<(char, char)> = swap.to_vec();
        let id = if command_qwerty {
            "com.apple.keylayout.DVORAK-QWERTYCMD"
        } else {
            "com.apple.keylayout.Dvorak"
        };
        LayoutMap::build(id, move |code, layer| {
            let us_char = us(code)?;
            let dv = swap
                .iter()
                .find(|(u, _)| *u == us_char)
                .map(|(_, d)| *d)
                .unwrap_or(us_char);
            Some(match layer {
                Layer::Command if command_qwerty => us_char,
                Layer::Shift => dv.to_ascii_uppercase(),
                _ => dv,
            })
        })
    }

    /// A Cyrillic layout: the letter keys type Cyrillic letters only.
    pub fn russian() -> LayoutMap {
        LayoutMap::build("com.apple.keylayout.Russian", |code, _| match code {
            13 => Some('ц'),
            0 => Some('ф'),
            12 => Some('й'),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;

    fn one(m: LayoutMap) -> Vec<Arc<LayoutMap>> {
        vec![Arc::new(m)]
    }

    #[test]
    fn named_keys_have_the_same_code_on_every_layout() {
        let fr = one(azerty());
        for (key, code) in [("return", 36), ("escape", 53), ("up", 126), ("f11", 103)] {
            assert_eq!(keycode(key, true, Some(&fr)), Some(code));
            assert_eq!(keycode(key, false, None), Some(code));
        }
    }

    #[test]
    fn azerty_presses_the_key_that_types_the_letter() {
        let fr = one(azerty());
        // cmd+w: the key labelled W, where US has Z.
        assert_eq!(keycode("w", true, Some(&fr)), Some(6));
        assert_eq!(keycode("q", true, Some(&fr)), Some(0));
        assert_eq!(keycode("a", true, Some(&fr)), Some(12));
        assert_eq!(keycode("z", true, Some(&fr)), Some(13));
        assert_eq!(keycode("m", true, Some(&fr)), Some(41));
        assert_eq!(keycode(",", true, Some(&fr)), Some(46));
        // Upper case in a chord names the same key.
        assert_eq!(keycode("W", true, Some(&fr)), Some(6));
        // Digits are shifted on AZERTY: the key on the main row, not the
        // keypad, and without adding shift.
        assert_eq!(keycode("1", true, Some(&fr)), Some(18));
        assert_eq!(keycode("0", true, Some(&fr)), Some(29));
        // Letters that keep their place.
        assert_eq!(keycode("c", true, Some(&fr)), Some(8));
    }

    #[test]
    fn dvorak_and_its_qwerty_command_layer() {
        let dv = one(dvorak(false));
        assert_eq!(keycode("w", true, Some(&dv)), Some(43));
        assert_eq!(keycode("s", true, Some(&dv)), Some(41));
        let mixed = one(dvorak(true));
        // Under command the layout is QWERTY: the US key.
        assert_eq!(keycode("w", true, Some(&mixed)), Some(13));
        // Without command it is Dvorak.
        assert_eq!(keycode("w", false, Some(&mixed)), Some(43));
    }

    #[test]
    fn a_layout_without_latin_letters_uses_the_ascii_capable_one() {
        let maps = vec![Arc::new(russian()), Arc::new(us_layout())];
        assert_eq!(keycode("w", true, Some(&maps)), Some(13));
        // Typed by the active layout itself.
        assert_eq!(keycode("ц", false, Some(&maps)), Some(13));
    }

    #[test]
    fn the_ansi_table_only_when_no_layout_can_be_read() {
        assert_eq!(keycode("w", true, None), Some(13));
        // A layout was read and nothing types "é" on US: no code, rather
        // than a guess.
        let us = one(us_layout());
        assert_eq!(keycode("é", true, Some(&us)), None);
        assert_eq!(keycode("é", true, None), None);
        assert_eq!(keycode("w", true, Some(&us)), Some(13));
        assert_eq!(keycode("1", true, Some(&us)), Some(18));
    }

    #[test]
    fn modifier_keys_follow_the_flags() {
        let all = ffi::kCGEventFlagMaskCommand
            | ffi::kCGEventFlagMaskShift
            | ffi::kCGEventFlagMaskAlternate
            | ffi::kCGEventFlagMaskControl
            | 0x0080_0000;
        let codes: Vec<u16> = modifier_keys_of(all).into_iter().map(|(c, _)| c).collect();
        assert_eq!(codes, vec![55, 56, 58, 59]);
        assert!(modifier_keys_of(0x0080_0000).is_empty());
    }
}
