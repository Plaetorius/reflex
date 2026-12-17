//! The comparison task file (`compare/tasks.yaml`): its types, loading and
//! the checks every task must pass before anything may run it.

use reflex_types::Predicate;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The task file shipped with the crate.
pub const BUILTIN: &str = include_str!("../../compare/tasks.yaml");

/// The shipped task file's path, as shown in plans and results.
pub const BUILTIN_NAME: &str = "crates/reflex-bench/compare/tasks.yaml";

/// The placeholder filled per run with a unique marker.
pub const MARK: &str = "{mark}";

/// What kind of request a task is. It is the intent written in the file,
/// not a result: whether Reflex settled it at tier 1 is not checked here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// A tier 1 routine exists: no model call is expected.
    NoModel,
    /// No routine: Reflex hands it to its planner.
    NeedsPlanning,
    /// One request, several actions.
    MultiStep,
}

impl Category {
    /// Every category, in report order.
    pub const ALL: [Category; 3] = [
        Category::NoModel,
        Category::NeedsPlanning,
        Category::MultiStep,
    ];

    /// The name used in the file and the reports.
    pub fn name(self) -> &'static str {
        match self {
            Category::NoModel => "no_model",
            Category::NeedsPlanning => "needs_planning",
            Category::MultiStep => "multi_step",
        }
    }
}

/// One setup or cleanup step. None is timed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// `open -b <bundle id>`: launch the app or bring it forward.
    Open(String),
    /// `reflex run --real "<request>"`: one of Reflex's tier 1 routines.
    Reflex(String),
    /// Wait this many milliseconds.
    WaitMs(u64),
    /// Run nothing; tell the human what was left behind, at the end.
    Leave(String),
}

impl Step {
    /// The step as one line, with `{mark}` filled.
    pub fn describe(&self, mark: &str) -> String {
        match self {
            Step::Open(b) => format!("open -b {b}"),
            Step::Reflex(r) => format!("reflex run --real {:?}", fill(r, mark)),
            Step::WaitMs(ms) => format!("wait {ms} ms"),
            Step::Leave(w) => format!("leave for the human: {}", fill(w, mark)),
        }
    }
}

/// One task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareTask {
    /// Unique id.
    pub id: String,
    /// The bundle id whose accessibility tree the check reads.
    pub app: String,
    /// The intent.
    pub category: Category,
    /// True for a task on an app D29 did not name (System Settings): it
    /// runs only with `--allow-outside-d29`.
    #[serde(default)]
    pub outside_d29: bool,
    /// The typed request, with `{mark}`.
    pub request: String,
    /// Steps before the request.
    #[serde(with = "serde_yaml_ng::with::singleton_map_recursive")]
    pub setup: Vec<Step>,
    /// The success check: a predicate on the app's tree, with `{mark}`.
    pub check: String,
    /// Steps after the run.
    #[serde(with = "serde_yaml_ng::with::singleton_map_recursive")]
    pub cleanup: Vec<Step>,
}

impl CompareTask {
    /// The request of one run.
    pub fn request_for(&self, mark: &str) -> String {
        fill(&self.request, mark)
    }

    /// The check of one run.
    pub fn check_for(&self, mark: &str) -> String {
        fill(&self.check, mark)
    }
}

/// The file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareFile {
    /// The tasks, in run order.
    pub tasks: Vec<CompareTask>,
}

/// Words no request or setup step may contain: the trial limits (D29,
/// D32) allow nothing that sends, shares, moves, renames or deletes, and
/// no Calendar event.
pub const FORBIDDEN_WORDS: &[&str] = &[
    "delete", "remove", "trash", "erase", "send", "share", "move", "rename", "invite", "email",
    "mail", "message", "event", "attendee", "meeting", "reply", "post", "upload", "turn off",
    "turn on", "disable", "enable",
];

/// The apps the tasks may act on: the three D29 and D32 name, and System
/// Settings for tasks marked `outside_d29`.
pub const D29_APPS: &[&str] = &["com.apple.Notes", "md.obsidian", "com.apple.iCal"];

/// System Settings.
pub const SETTINGS_APP: &str = "com.apple.systempreferences";

/// Fills `{mark}`.
pub fn fill(text: &str, mark: &str) -> String {
    text.replace(MARK, mark)
}

impl CompareFile {
    /// Parses and validates a task file.
    pub fn parse(text: &str) -> Result<CompareFile, String> {
        let f: CompareFile =
            serde_yaml_ng::from_str(text).map_err(|e| format!("task file: {e}"))?;
        f.validate()?;
        Ok(f)
    }

    /// The shipped file.
    pub fn builtin() -> CompareFile {
        // Checked by a unit test; a broken shipped file is a build bug.
        CompareFile::parse(BUILTIN).unwrap_or(CompareFile { tasks: Vec::new() })
    }

    /// Loads a task file from disk.
    pub fn load(path: &Path) -> Result<CompareFile, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("{}: {e}", crate::log::shown_path(path)))?;
        CompareFile::parse(&text)
    }

    /// Every rule a task must meet before it may run.
    pub fn validate(&self) -> Result<(), String> {
        if self.tasks.is_empty() {
            return Err("task file: no task".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for t in &self.tasks {
            let bad = |why: String| Err(format!("task {}: {why}", t.id));
            if t.id.is_empty()
                || !t
                    .id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                return bad("the id must be lowercase letters, digits and dashes".into());
            }
            if !ids.insert(t.id.as_str()) {
                return bad("the id is used twice".into());
            }
            let allowed =
                D29_APPS.contains(&t.app.as_str()) || (t.outside_d29 && t.app == SETTINGS_APP);
            if !allowed {
                return bad(format!(
                    "app {} is not in scope (D29: Notes, Obsidian, Calendar; System Settings only when outside_d29)",
                    t.app
                ));
            }
            if t.app == SETTINGS_APP && !t.outside_d29 {
                return bad("a System Settings task must be marked outside_d29".into());
            }
            if t.request.trim().is_empty() {
                return bad("empty request".into());
            }
            if t.setup.is_empty() || t.cleanup.is_empty() {
                return bad("needs at least one setup step and one cleanup step".into());
            }
            let mut texts: Vec<&str> = vec![t.request.as_str()];
            for s in t.setup.iter().chain(&t.cleanup) {
                match s {
                    Step::Reflex(r) => texts.push(r),
                    Step::Open(b) => {
                        let ok =
                            D29_APPS.contains(&b.as_str()) || (t.outside_d29 && b == SETTINGS_APP);
                        if !ok {
                            return bad(format!("opens {b}, which is not in scope"));
                        }
                    }
                    Step::WaitMs(ms) if *ms > 30_000 => {
                        return bad("a wait over 30 s".into());
                    }
                    Step::WaitMs(_) | Step::Leave(_) => {}
                }
            }
            for text in texts {
                let lower = text.to_lowercase();
                if let Some(w) = FORBIDDEN_WORDS.iter().find(|w| contains_word(&lower, w)) {
                    return bad(format!("{text:?} contains {w:?} (trial limits, D29)"));
                }
            }
            // The check must parse once the marker is filled.
            let filled = t.check_for("R1-0000");
            filled
                .parse::<Predicate>()
                .map_err(|e| format!("task {}: check: {e}", t.id))?;
            // Typed content is invented: anything the request asks to type
            // carries the marker or the word "Bench".
            if t.request.contains(MARK) && !t.check.contains(MARK) {
                return bad("the request carries {mark} but the check does not".into());
            }
        }
        Ok(())
    }

    /// Tasks that may run: all of them, or only those inside D29.
    pub fn runnable(&self, allow_outside_d29: bool) -> Vec<&CompareTask> {
        self.tasks
            .iter()
            .filter(|t| allow_outside_d29 || !t.outside_d29)
            .collect()
    }
}

/// True when `word` occurs in `text` as whole words (both lowercased).
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        edge(before) && edge(after)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_file_is_valid() {
        let f = CompareFile::parse(BUILTIN).unwrap();
        assert_eq!(f.tasks.len(), 20);
        let count = |c: Category| f.tasks.iter().filter(|t| t.category == c).count();
        assert!(count(Category::NoModel) >= 5);
        assert!(count(Category::NeedsPlanning) >= 3);
        assert!(count(Category::MultiStep) >= 3);
        for app in D29_APPS.iter().chain([&SETTINGS_APP]) {
            assert!(f.tasks.iter().any(|t| t.app == *app), "{app}");
        }
        // Only System Settings tasks are outside D29.
        for t in &f.tasks {
            assert_eq!(t.outside_d29, t.app == SETTINGS_APP, "{}", t.id);
        }
    }

    #[test]
    fn whole_words_only() {
        assert!(contains_word("please delete it", "delete"));
        assert!(!contains_word("undeleted", "delete"));
        assert!(contains_word("turn off wifi", "turn off"));
        assert!(!contains_word("messages", "message"));
    }

    #[test]
    fn a_forbidden_request_is_refused() {
        let text = BUILTIN.replacen(
            "new apple note saying Bench note 1 {mark}",
            "delete the apple note Bench note 1 {mark}",
            1,
        );
        let e = CompareFile::parse(&text).unwrap_err();
        assert!(e.contains("delete"), "{e}");
    }

    #[test]
    fn an_app_out_of_scope_is_refused() {
        let text = BUILTIN.replacen("app: com.apple.Notes", "app: com.apple.mail", 1);
        assert!(CompareFile::parse(&text)
            .unwrap_err()
            .contains("not in scope"));
    }

    #[test]
    fn a_bad_check_is_refused() {
        let text = BUILTIN.replacen("check: '!exists(role=Outline)'", "check: 'exists('", 1);
        assert!(CompareFile::parse(&text).unwrap_err().contains("check"));
    }

    #[test]
    fn outside_d29_tasks_are_left_out_by_default() {
        let f = CompareFile::builtin();
        let inside = f.runnable(false);
        assert!(inside.iter().all(|t| !t.outside_d29));
        assert_eq!(f.runnable(true).len(), f.tasks.len());
        assert!(inside.len() < f.tasks.len());
    }
}
