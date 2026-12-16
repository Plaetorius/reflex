//! An app's menu bar as a flat list of commands ([`MenuItem`]): the
//! platform-neutral part. The platform reads the menu bar into [`RawItem`]s
//! (see `mac.rs`); this module turns them into leaf items, skipping what is
//! not a command, and turns shortcut attributes into [`reflex_types::KeyChord`]
//! text.
//!
//! What is skipped:
//! - the first top-level menu (the Apple menu: system commands, not the
//!   app's);
//! - separators and items with an empty title;
//! - the contents of a submenu named `Open Recent` or starting with
//!   `Recent` (recent documents: user content);
//! - the `Services` submenu (other apps' commands, listed by the system);
//! - in the top-level menus `Window`, `History` and `Bookmarks`, every item
//!   after the last separator (open windows, visited pages, saved pages:
//!   user content after the fixed commands);
//! - anything nested deeper than [`MAX_DEPTH`] menus.
//!
//! Titles are compared in English only: a localised `Open Recent` is not
//! recognised. Titles are app interface text, but are never logged here.

use reflex_types::{KeyChord, MenuItem};

/// Most menus on a path, top-level menu included.
pub(crate) const MAX_DEPTH: usize = 4;

/// One item of a menu as read, before any rule is applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RawItem {
    /// `AXTitle`; `None` or empty for a separator.
    pub title: Option<String>,
    /// `AXEnabled` (true when it could not be read).
    pub enabled: bool,
    /// The shortcut attributes, when present.
    pub keys: Keys,
    /// The items of its submenu, when it has one (`Some(empty)` for an
    /// empty submenu, which is not a command either).
    pub submenu: Option<Vec<RawItem>>,
}

/// A menu item's shortcut attributes, as the accessibility API gives them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Keys {
    /// `AXMenuItemCmdChar`: the key's character, if any.
    pub char: Option<char>,
    /// `AXMenuItemCmdModifiers`: 1 shift, 2 option, 4 control, 8 no
    /// command (so 0 is command alone).
    pub modifiers: Option<i64>,
    /// `AXMenuItemCmdVirtualKey`: a hardware key code.
    pub virtual_key: Option<i64>,
    /// `AXMenuItemCmdGlyph`: a glyph code for keys with no character.
    pub glyph: Option<i64>,
}

/// One top-level menu as read: its title and items.
pub(crate) type RawMenu = (String, Vec<RawItem>);

/// The shortcut as [`KeyChord`] text (`cmd+shift+f`), or `None` when the
/// item has none or it cannot be written as one.
pub(crate) fn chord(keys: &Keys) -> Option<String> {
    let key = keys
        .char
        .and_then(char_key)
        .or_else(|| keys.glyph.and_then(glyph_key))
        .or_else(|| keys.virtual_key.and_then(virtual_key))?;
    let m = keys.modifiers.unwrap_or(0);
    let mut text = String::new();
    for (on, name) in [
        (m & 8 == 0, "cmd"),
        (m & 4 != 0, "ctrl"),
        (m & 2 != 0, "alt"),
        (m & 1 != 0, "shift"),
    ] {
        if on {
            text.push_str(name);
            text.push('+');
        }
    }
    text.push_str(&key);
    // Only what the chord parser accepts; written in its own form.
    text.parse::<KeyChord>().ok().map(|c| c.to_string())
}

/// A key from `AXMenuItemCmdChar`: AppKit's function-key characters, a few
/// control characters, else the character itself in lower case.
fn char_key(c: char) -> Option<String> {
    let named = match c {
        '\u{F700}' => "up",
        '\u{F701}' => "down",
        '\u{F702}' => "left",
        '\u{F703}' => "right",
        '\u{F729}' => "home",
        '\u{F72B}' => "end",
        '\u{F72C}' => "pageup",
        '\u{F72D}' => "pagedown",
        '\r' | '\n' | '\u{3}' => "return",
        '\t' => "tab",
        ' ' => "space",
        '\u{1b}' => "escape",
        '\u{8}' | '\u{7f}' => "delete",
        '\u{F704}'..='\u{F70F}' => {
            return Some(format!("f{}", c as u32 - 0xF704 + 1));
        }
        c if c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c) => return None,
        c => return Some(c.to_lowercase().collect()),
    };
    Some(named.to_owned())
}

/// A key from `AXMenuItemCmdGlyph` (the menu glyph codes of `Menus.h`).
fn glyph_key(g: i64) -> Option<String> {
    let named = match g {
        0x02 => "tab",
        0x04 | 0x0B | 0x0D => "return",
        0x09 => "space",
        0x17 => "delete",
        0x1B => "escape",
        0x62 => "pageup",
        0x6B => "pagedown",
        0x64 => "left",
        0x65 => "right",
        0x68 => "up",
        0x6A => "down",
        0x66 => "home",
        0x69 => "end",
        0x6F..=0x7A => return Some(format!("f{}", g - 0x6F + 1)),
        _ => return None,
    };
    Some(named.to_owned())
}

/// A named key from `AXMenuItemCmdVirtualKey`. Letter and digit codes are
/// left out: code 0 (`a`) is also what an item with no shortcut reports.
fn virtual_key(k: i64) -> Option<String> {
    let named = match k {
        0x24 => "return",
        0x30 => "tab",
        0x31 => "space",
        0x33 => "delete",
        0x35 => "escape",
        0x7B => "left",
        0x7C => "right",
        0x7D => "down",
        0x7E => "up",
        0x73 => "home",
        0x77 => "end",
        0x74 => "pageup",
        0x79 => "pagedown",
        0x7A => "f1",
        0x78 => "f2",
        0x63 => "f3",
        0x76 => "f4",
        0x60 => "f5",
        0x61 => "f6",
        0x62 => "f7",
        0x64 => "f8",
        0x65 => "f9",
        0x6D => "f10",
        0x67 => "f11",
        0x6F => "f12",
        _ => return None,
    };
    Some(named.to_owned())
}

/// True for a submenu whose contents are not commands: recent documents,
/// and the system's Services list.
pub(crate) fn skips_contents(title: &str) -> bool {
    title == "Open Recent" || title.starts_with("Recent") || title == "Services"
}

/// The leaf commands of a menu bar, in menu order.
pub(crate) fn leaves(bar: &[RawMenu]) -> Vec<MenuItem> {
    let mut out = Vec::new();
    // The first top-level menu is the Apple menu.
    for (title, items) in bar.iter().skip(1) {
        if title.is_empty() {
            continue;
        }
        let items = if matches!(title.as_str(), "Window" | "History" | "Bookmarks") {
            before_last_separator(items)
        } else {
            items
        };
        let mut path = vec![title.clone()];
        collect(items, &mut path, &mut out);
    }
    out
}

/// The items before the last separator (all of them when there is none).
fn before_last_separator(items: &[RawItem]) -> &[RawItem] {
    match items.iter().rposition(is_separator) {
        Some(i) => &items[..i],
        None => items,
    }
}

fn is_separator(item: &RawItem) -> bool {
    item.title.as_deref().is_none_or(|t| t.trim().is_empty())
}

fn collect(items: &[RawItem], path: &mut Vec<String>, out: &mut Vec<MenuItem>) {
    for item in items {
        if is_separator(item) {
            continue;
        }
        let title = item.title.clone().unwrap_or_default();
        match &item.submenu {
            None => {
                path.push(title);
                out.push(MenuItem {
                    path: path.clone(),
                    shortcut: chord(&item.keys),
                    enabled: item.enabled,
                });
                path.pop();
            }
            Some(sub) => {
                // `path` holds the menus so far; this would add one more.
                if skips_contents(&title) || path.len() >= MAX_DEPTH {
                    continue;
                }
                path.push(title);
                collect(sub, path, out);
                path.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(char: Option<char>, modifiers: i64) -> Keys {
        Keys {
            char,
            modifiers: Some(modifiers),
            ..Keys::default()
        }
    }

    #[test]
    fn modifiers_and_keys_become_chords() {
        let glyph = |g: i64, m: i64| Keys {
            glyph: Some(g),
            modifiers: Some(m),
            ..Keys::default()
        };
        let vk = |k: i64, m: i64| Keys {
            virtual_key: Some(k),
            modifiers: Some(m),
            ..Keys::default()
        };
        let cases: Vec<(Keys, Option<&str>)> = vec![
            (keys(Some('N'), 0), Some("cmd+n")),
            (keys(Some('F'), 1), Some("cmd+shift+f")),
            (keys(Some('P'), 2 | 1), Some("cmd+alt+shift+p")),
            (keys(Some('F'), 4), Some("cmd+ctrl+f")),
            (keys(Some('1'), 8 | 4), Some("ctrl+1")),
            (keys(Some(','), 0), Some("cmd+,")),
            (keys(Some('+'), 0), Some("cmd++")),
            (keys(Some('\u{F700}'), 2), Some("cmd+alt+up")),
            (keys(Some('\u{F703}'), 0), Some("cmd+right")),
            (keys(Some('\u{F704}'), 8), Some("f1")),
            (keys(Some('\u{F70F}'), 0), Some("cmd+f12")),
            (keys(Some('\r'), 0), Some("cmd+return")),
            (keys(Some('\u{8}'), 0), Some("cmd+delete")),
            (keys(Some('\u{1b}'), 8), Some("escape")),
            (keys(Some(' '), 4), Some("cmd+ctrl+space")),
            (glyph(0x68, 0), Some("cmd+up")),
            (glyph(0x17, 0), Some("cmd+delete")),
            (glyph(0x1B, 8), Some("escape")),
            (glyph(0x0B, 1), Some("cmd+shift+return")),
            (glyph(0x6F, 8), Some("f1")),
            (glyph(0x7A, 0), Some("cmd+f12")),
            (vk(0x7E, 0), Some("cmd+up")),
            (vk(0x31, 4), Some("cmd+ctrl+space")),
            (vk(0x60, 8), Some("f5")),
            // No shortcut, or one a chord cannot express.
            (Keys::default(), None),
            (vk(0, 0), None),
            (glyph(0x0A, 0), None),
            (keys(Some('\u{F710}'), 0), None),
            (keys(Some('\u{7}'), 0), None),
        ];
        for (k, want) in cases {
            assert_eq!(chord(&k).as_deref(), want, "{k:?}");
        }
        // The character wins over the glyph and the key code.
        let both = Keys {
            char: Some('K'),
            glyph: Some(0x68),
            virtual_key: Some(0x7E),
            modifiers: Some(0),
        };
        assert_eq!(chord(&both).as_deref(), Some("cmd+k"));
    }

    fn item(title: &str, k: Option<char>) -> RawItem {
        RawItem {
            title: Some(title.into()),
            enabled: true,
            keys: keys(k, 0),
            submenu: None,
        }
    }

    fn sep() -> RawItem {
        RawItem {
            title: Some(String::new()),
            ..RawItem::default()
        }
    }

    fn sub(title: &str, items: Vec<RawItem>) -> RawItem {
        RawItem {
            submenu: Some(items),
            ..item(title, None)
        }
    }

    #[test]
    fn leaves_skip_what_is_not_a_command() {
        let deep = sub(
            "A",
            vec![sub(
                "B",
                vec![sub(
                    "C",
                    vec![sub("D", vec![item("Too Deep", None)]), item("Kept", None)],
                )],
            )],
        );
        let mut disabled = item("Close", Some('W'));
        disabled.enabled = false;
        let bar: Vec<RawMenu> = vec![
            ("Apple".into(), vec![item("About This Mac", None)]),
            (
                "Fixture".into(),
                vec![
                    item("About Fixture", None),
                    sep(),
                    sub("Services", vec![item("Some Service", None)]),
                    item("Quit Fixture", Some('Q')),
                ],
            ),
            (
                "File".into(),
                vec![
                    item("New", Some('N')),
                    sub("Open Recent", vec![item("report.txt", None)]),
                    sub("Recent Items", vec![item("a", None)]),
                    sep(),
                    disabled,
                    RawItem {
                        title: None,
                        ..RawItem::default()
                    },
                    sub("Empty", vec![]),
                    deep,
                ],
            ),
            (
                "Window".into(),
                vec![
                    item("Minimize", Some('M')),
                    sep(),
                    item("Bring All to Front", None),
                    sep(),
                    item("My Document", None),
                    sub("Other Doc", vec![item("x", None)]),
                ],
            ),
        ];
        let got: Vec<(String, Option<String>, bool)> = leaves(&bar)
            .into_iter()
            .map(|m| (m.path.join(" > "), m.shortcut, m.enabled))
            .collect();
        let want: Vec<(String, Option<String>, bool)> = [
            ("Fixture > About Fixture", None, true),
            ("Fixture > Quit Fixture", Some("cmd+q"), true),
            ("File > New", Some("cmd+n"), true),
            ("File > Close", Some("cmd+w"), false),
            ("File > A > B > C > Kept", None, true),
            ("Window > Minimize", Some("cmd+m"), true),
            ("Window > Bring All to Front", None, true),
        ]
        .into_iter()
        .map(|(p, s, e)| (p.to_owned(), s.map(str::to_owned), e))
        .collect();
        assert_eq!(got, want);
    }
}
