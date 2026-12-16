//! What an app's menu bar offers, as read through the accessibility API.
//!
//! The menu bar is the app's own list of what it can do: each item has a
//! name, often a shortcut, and an enabled flag. Routines are generated
//! from it, so an app needs no hand-written map to be usable.

use serde::{Deserialize, Serialize};

/// One leaf item of an app's menu bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuItem {
    /// Titles from the top-level menu down to the item, for example
    /// `["View", "Show Sidebar"]`. Never empty; the last entry is the item.
    pub path: Vec<String>,
    /// The item's shortcut in the form [`crate::KeyChord`] parses
    /// (`cmd+shift+f`), when it has one that can be expressed that way.
    pub shortcut: Option<String>,
    /// Whether the item was enabled when read. State, not a property: an
    /// item disabled now may be enabled later.
    pub enabled: bool,
}

impl MenuItem {
    /// The item's own title.
    pub fn title(&self) -> &str {
        self.path.last().map_or("", String::as_str)
    }
}
