//! What a caller may add to a planner request besides the request itself:
//! the vocabulary block, the user's custom instructions and per-app notes,
//! and a short memory of recent requests. Each is added only when passed
//! ([`PlanContext`]), only to a planner turn (never to a routine pick or a
//! spoken-forms call), and inside its own delimited block, below every rule
//! of the system prompt.

use crate::vocabulary::Vocabulary;
use reflex_types::AppId;
use std::collections::{BTreeMap, VecDeque};

/// Size caps of [`CustomInstructions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstructionLimits {
    /// Longest global text, in bytes.
    pub max_global_bytes: usize,
    /// Longest note for one app, in bytes.
    pub max_app_bytes: usize,
    /// Most apps with a note.
    pub max_apps: usize,
}

impl Default for InstructionLimits {
    fn default() -> Self {
        InstructionLimits {
            max_global_bytes: 1024,
            max_app_bytes: 1024,
            max_apps: 100,
        }
    }
}

/// Longest app key (bundle id or app id), in bytes.
pub const MAX_APP_KEY_BYTES: usize = 255;

/// The user's custom instructions: one global text and a note per app,
/// keyed by bundle id (or app id). Every text is cut to its cap when set,
/// so the caps always hold.
///
/// Only the global text and the note of the request's target app are
/// sent ([`CustomInstructions::for_request`]); notes for other apps never
/// are. They go in a `user_notes` block that the system prompt places below
/// its own rules: they can choose among ways to do a request, never change
/// the output format, a risk label, a check or a confirmation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomInstructions {
    limits: InstructionLimits,
    global: String,
    per_app: BTreeMap<String, String>,
}

/// Cuts `s` to `max` bytes at a character boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Drops control characters other than newline and tab, normalizes line
/// ends, trims, and cuts to `max` bytes.
fn clean(text: &str, max: usize) -> String {
    let t: String = text
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    cut(t.trim(), max).trim_end().to_owned()
}

fn app_key(id: &str) -> Option<String> {
    let k = id.trim().to_ascii_lowercase();
    let ok = !k.is_empty()
        && k.len() <= MAX_APP_KEY_BYTES
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    ok.then_some(k)
}

impl CustomInstructions {
    /// Empty instructions with these caps.
    pub fn new(limits: InstructionLimits) -> Self {
        CustomInstructions {
            limits,
            ..Default::default()
        }
    }

    /// Instructions from stored parts, each cut to its cap. Entries with an
    /// invalid key, empty text, or past `max_apps` (in key order) are
    /// dropped.
    pub fn from_parts(
        global: &str,
        per_app: &BTreeMap<String, String>,
        limits: InstructionLimits,
    ) -> Self {
        let mut c = CustomInstructions::new(limits);
        c.set_global(global);
        for (k, v) in per_app {
            c.set_app(k, v);
        }
        c
    }

    /// The caps.
    pub fn limits(&self) -> InstructionLimits {
        self.limits
    }

    /// Sets the global text, cut to its cap.
    pub fn set_global(&mut self, text: &str) {
        self.global = clean(text, self.limits.max_global_bytes);
    }

    /// The global text.
    pub fn global(&self) -> &str {
        &self.global
    }

    /// Sets the note for one app (a bundle id such as `com.apple.Notes`,
    /// or an app id; case ignored), cut to its cap. Empty text removes it.
    /// False, and nothing changes, for an invalid key or when `max_apps`
    /// apps already have a note.
    pub fn set_app(&mut self, app: &str, text: &str) -> bool {
        let Some(key) = app_key(app) else {
            return false;
        };
        let text = clean(text, self.limits.max_app_bytes);
        if text.is_empty() {
            self.per_app.remove(&key);
            return true;
        }
        if !self.per_app.contains_key(&key) && self.per_app.len() >= self.limits.max_apps {
            return false;
        }
        self.per_app.insert(key, text);
        true
    }

    /// The note for one app, if any.
    pub fn app(&self, app: &str) -> Option<&str> {
        self.per_app.get(&app_key(app)?).map(String::as_str)
    }

    /// Every app with a note, by key, in key order.
    pub fn apps(&self) -> impl Iterator<Item = (&str, &str)> {
        self.per_app.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// True when there is nothing to send for any app.
    pub fn is_empty(&self) -> bool {
        self.global.is_empty() && self.per_app.is_empty()
    }

    /// The text sent with a request to `app` (whose map, if any, has
    /// `map_bundle`): the global text and the note keyed by the app id or
    /// the bundle id. `None` when there is neither. Notes of other apps are
    /// never included.
    pub fn for_request(&self, app: Option<&AppId>, map_bundle: Option<&str>) -> Option<String> {
        let mut notes: Vec<&str> = Vec::new();
        for key in [app.map(AppId::as_str), map_bundle].into_iter().flatten() {
            if let Some(n) = self.app(key) {
                if !notes.contains(&n) {
                    notes.push(n);
                }
            }
        }
        let mut out = String::new();
        if !self.global.is_empty() {
            out.push_str("For every app:\n");
            out.push_str(&self.global);
            out.push('\n');
        }
        for n in notes {
            out.push_str("For this app:\n");
            out.push_str(n);
            out.push('\n');
        }
        (!out.is_empty()).then_some(out)
    }
}

/// Default number of requests [`ShortMemory`] keeps.
pub const DEFAULT_MEMORY_LEN: usize = 5;

/// Longest request text kept in [`ShortMemory`], in bytes.
pub const MEMORY_REQUEST_BYTES: usize = 200;

/// One completed request: its text and how it ended. Nothing else, and
/// never text read from the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentRequest {
    /// The request text, on one line, cut to [`MEMORY_REQUEST_BYTES`].
    pub request: String,
    /// The outcome kind, one of `reflex_types::outcome::ALL`.
    pub outcome: &'static str,
}

/// The last few completed requests, oldest first, for the prompt. Kept by
/// the caller; sent only when passed in a [`PlanContext`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortMemory {
    max: usize,
    entries: VecDeque<RecentRequest>,
}

impl Default for ShortMemory {
    fn default() -> Self {
        ShortMemory::new(DEFAULT_MEMORY_LEN)
    }
}

impl ShortMemory {
    /// An empty memory of at most `max` requests.
    pub fn new(max: usize) -> Self {
        ShortMemory {
            max,
            entries: VecDeque::new(),
        }
    }

    /// Records a completed request. The text is put on one line and cut;
    /// the oldest entry goes when full. False, and nothing is kept, for an
    /// empty request or an outcome kind that is not in
    /// `reflex_types::outcome::ALL`.
    pub fn push(&mut self, request: &str, outcome: &str) -> bool {
        let Some(kind) = reflex_types::outcome::ALL
            .iter()
            .find(|k| **k == outcome)
            .copied()
        else {
            return false;
        };
        let one_line: String = request
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let text = cut(one_line.trim(), MEMORY_REQUEST_BYTES)
            .trim_end()
            .to_owned();
        if text.is_empty() || self.max == 0 {
            return false;
        }
        while self.entries.len() >= self.max {
            self.entries.pop_front();
        }
        self.entries.push_back(RecentRequest {
            request: text,
            outcome: kind,
        });
        true
    }

    /// The entries, oldest first.
    pub fn entries(&self) -> impl Iterator<Item = &RecentRequest> {
        self.entries.iter()
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Forgets every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// One line per entry, oldest first: `request -> outcome`.
    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| format!("{} -> {}", e.request, e.outcome))
            .collect()
    }
}

/// Optional additions to one planner request. Each is sent only when set.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlanContext<'a> {
    /// Spellings of names the user may say.
    pub vocabulary: Option<&'a Vocabulary>,
    /// Custom instructions; only the target app's note is sent.
    pub instructions: Option<&'a CustomInstructions>,
    /// Recent requests.
    pub memory: Option<&'a ShortMemory>,
    /// The pixel route is on for this request: the pointer gestures
    /// `pointer_click`, `drag` and `stroke` are offered in the turn and
    /// accepted by the validator. False by default: they are not mentioned
    /// and any such step is refused.
    pub pointer: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_and_line_ends_are_cleaned() {
        assert_eq!(clean("  a\r\nb\rc\u{7}d  ", 100), "a\nb\ncd");
        assert_eq!(clean("ééé", 3), "é");
    }
}
