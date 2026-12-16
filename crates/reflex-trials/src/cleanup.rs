//! Removal of the artifacts a real `act` run created (D29, with the one
//! exception the human asked for).
//!
//! Only what this very run created and marked is touched:
//!
//! - Obsidian: a Markdown file in an open vault, created after the run
//!   started, whose name or whole content is exactly one of this run's
//!   marker lines; or an empty `Untitled*.md` created after the run started
//!   (a failed run's new note). It is moved to the Trash, never unlinked.
//! - Notes: a note whose whole text is exactly one of this run's marker
//!   lines, deleted through AppleScript (Notes moves it to Recently
//!   Deleted).
//!
//! Anything else is left, and counted. Results hold counts, reasons and the
//! markers themselves (the trial's own text), never a path.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Largest file whose content is compared with the markers. A marker line
/// is about 26 bytes; anything bigger than this is not a trial artifact.
const MAX_COMPARED: u64 = 256;

/// Deepest folder level searched below a vault root.
const MAX_DEPTH: usize = 6;

/// True for a line this crate types: `Reflex trial ` and 13 digits. Only
/// such markers are ever matched, so a malformed list cannot widen the
/// selection.
pub fn is_marker(s: &str) -> bool {
    s.strip_prefix(crate::trials::MARK)
        .and_then(|r| r.strip_prefix(' '))
        .is_some_and(|d| d.len() == 13 && d.bytes().all(|b| b.is_ascii_digit()))
}

/// `Untitled`, or `Untitled <n>`: the names Obsidian gives a new note.
fn untitled_stem(stem: &str) -> bool {
    match stem.strip_prefix("Untitled") {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix(' ')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        None => false,
    }
}

/// `YYYY-MM-DD`: the default name of an Obsidian daily note.
fn date_stem(stem: &str) -> bool {
    let b = stem.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Why a file was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Named exactly after a marker (the text went into the note's title).
    MarkerName,
    /// Named `Untitled*` and holding exactly a marker (the text went into
    /// the body).
    MarkerContentUntitled,
    /// Holding exactly a marker under another name.
    MarkerContentOtherName,
    /// An empty `Untitled*.md` created during the run.
    EmptyUntitled,
    /// An empty `YYYY-MM-DD.md` created during the run (a daily note the
    /// run opened, which Obsidian creates empty).
    EmptyDailyNote,
}

/// One chosen file. The path stays in memory; it is never saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// Where it is.
    pub path: PathBuf,
    /// Why.
    pub reason: Reason,
    /// The marker it matched, if any.
    pub marker: Option<String>,
}

/// What a scan found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Files to move to the Trash.
    pub chosen: Vec<Chosen>,
    /// Markdown files created after the run started that match nothing:
    /// left alone.
    pub left_new: usize,
}

/// The files under `root` that this run created and marked (see the module
/// docs). `since` is when the run started. Folders whose name starts with
/// `.` are not entered; links are not followed.
pub fn select(root: &Path, markers: &[String], since: SystemTime) -> Selection {
    let markers: Vec<&str> = markers
        .iter()
        .map(String::as_str)
        .filter(|m| is_marker(m))
        .collect();
    let mut sel = Selection::default();
    walk(root, 0, &markers, since, &mut sel);
    sel
}

fn walk(dir: &Path, depth: usize, markers: &[&str], since: SystemTime, sel: &mut Selection) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !name.starts_with('.') && depth < MAX_DEPTH {
                walk(&e.path(), depth + 1, markers, since, sel);
            }
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        let Ok(meta) = e.metadata() else { continue };
        // A file the system cannot date is never touched.
        let Ok(born) = meta.created() else { continue };
        if born < since {
            continue;
        }
        if let Some(m) = markers.iter().find(|m| **m == stem) {
            sel.chosen.push(Chosen {
                path: e.path(),
                reason: Reason::MarkerName,
                marker: Some((*m).to_owned()),
            });
            continue;
        }
        if meta.len() == 0 {
            if untitled_stem(stem) || date_stem(stem) {
                sel.chosen.push(Chosen {
                    path: e.path(),
                    reason: if date_stem(stem) {
                        Reason::EmptyDailyNote
                    } else {
                        Reason::EmptyUntitled
                    },
                    marker: None,
                });
            } else {
                sel.left_new += 1;
            }
            continue;
        }
        let matched = (meta.len() <= MAX_COMPARED)
            .then(|| std::fs::read_to_string(e.path()).ok())
            .flatten()
            .and_then(|c| {
                let c = c.strip_suffix('\n').unwrap_or(&c).to_owned();
                markers.iter().find(|m| **m == c).map(|m| (*m).to_owned())
            });
        match matched {
            Some(m) => sel.chosen.push(Chosen {
                path: e.path(),
                reason: if untitled_stem(stem) {
                    Reason::MarkerContentUntitled
                } else {
                    Reason::MarkerContentOtherName
                },
                marker: Some(m),
            }),
            None => sel.left_new += 1,
        }
    }
}

/// Moves `path` into `trash` under its own name, or with ` <unix ms>`
/// added before the extension when that name is taken. Never unlinks.
pub fn move_to_trash(path: &Path, trash: &Path) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let mut dest = trash.join(name);
    if dest.exists() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("trial");
        let ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        dest = trash.join(format!("{stem} {ms}.md"));
    }
    if dest.exists() {
        return Err(std::io::Error::other("trash name taken"));
    }
    std::fs::rename(path, &dest)?;
    Ok(dest)
}

/// One trashed or left item, as saved: no path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trashed {
    /// App key.
    pub app: String,
    /// Why it was chosen.
    pub reason: Reason,
    /// The marker it matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// Moved (Obsidian) or deleted to Recently Deleted (Notes).
    pub done: bool,
}

/// What cleanup did, as saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Items handled.
    pub items: Vec<Trashed>,
    /// New Markdown files left because they match nothing of this run.
    pub left_new: usize,
    /// Whole steps that could not run, as kinds.
    pub errors: Vec<String>,
    /// Notes deleted (moved to Recently Deleted).
    pub notes_deleted: usize,
}

/// The vault folders Obsidian marks open in its own config. Paths stay in
/// memory.
#[cfg(target_os = "macos")]
pub fn open_obsidian_vaults() -> Result<Vec<PathBuf>, String> {
    let home = std::env::var_os("HOME").ok_or("no HOME")?;
    let cfg = Path::new(&home).join("Library/Application Support/obsidian/obsidian.json");
    let text =
        std::fs::read_to_string(&cfg).map_err(|e| format!("obsidian config: {}", e.kind()))?;
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| "obsidian config: not JSON".to_owned())?;
    let vaults = v
        .get("vaults")
        .and_then(|v| v.as_object())
        .ok_or("obsidian config: no vaults")?;
    Ok(vaults
        .values()
        .filter(|v| v.get("open").and_then(|o| o.as_bool()) == Some(true))
        .filter_map(|v| v.get("path").and_then(|p| p.as_str()).map(PathBuf::from))
        .collect())
}

/// The user's Trash folder.
#[cfg(target_os = "macos")]
pub fn trash_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".Trash"))
}

/// Deletes, in Notes, every note whose whole text is exactly one of
/// `markers` and that is not already in Recently Deleted. Notes moves a
/// deleted note to Recently Deleted. Returns how many were deleted.
#[cfg(target_os = "macos")]
pub fn delete_notes(markers: &[String]) -> Result<usize, String> {
    let markers: Vec<&String> = markers.iter().filter(|m| is_marker(m)).collect();
    if markers.is_empty() {
        return Ok(0);
    }
    // Folder by folder, so a note already in Recently Deleted is never
    // touched (deleting it there would remove it for good); ids are
    // collected first so a note listed twice is deleted once.
    const SCRIPT: &str = r#"on run argv
    set found to {}
    tell application "Notes"
        set fs to every folder
        repeat with k from 1 to count of fs
            set f to item k of fs
            if (name of f as text) is not "Recently Deleted" then
                repeat with m in argv
                    set t to m as text
                    set ids to (id of every note of f whose plaintext is t)
                    repeat with j from 1 to count of ids
                        set i to item j of ids
                        if found does not contain i then set end of found to i
                    end repeat
                end repeat
            end if
        end repeat
        repeat with i in found
            delete note id (contents of i)
        end repeat
    end tell
    return count of found
end run"#;
    let out = std::process::Command::new("osascript")
        .arg("-e")
        .arg(SCRIPT)
        .args(markers)
        .output()
        .map_err(|e| format!("osascript: {}", e.kind()))?;
    if !out.status.success() {
        return Err("osascript failed".into());
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| "osascript: no count".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    const M1: &str = "Reflex trial 1765800000001";
    const M2: &str = "Reflex trial 1765800000002";

    fn markers() -> Vec<String> {
        vec![M1.into(), M2.into()]
    }

    #[test]
    fn markers_are_exact() {
        assert!(is_marker(M1));
        assert!(!is_marker("Reflex trial 123"));
        assert!(!is_marker("Reflex trial 17658000000012"));
        assert!(!is_marker("Reflex trial"));
        assert!(!is_marker("reflex trial 1765800000001"));
        assert!(untitled_stem("Untitled") && untitled_stem("Untitled 12"));
        assert!(
            !untitled_stem("Untitled draft")
                && !untitled_stem("Untitled ")
                && !untitled_stem("My Untitled")
        );
    }

    #[test]
    fn selects_only_this_runs_marked_and_new_empty_untitled_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Older than the run: never chosen, whatever they hold.
        fs::write(root.join("Untitled.md"), "").unwrap();
        fs::write(root.join("2026-12-13.md"), "").unwrap();
        fs::write(root.join(format!("{M1}.md")), "").unwrap();
        fs::write(root.join("old.md"), M1).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let since = SystemTime::now();
        std::thread::sleep(Duration::from_millis(50));
        fs::create_dir(root.join("sub")).unwrap();
        fs::create_dir(root.join(".obsidian")).unwrap();
        // Created during the run.
        fs::write(root.join("Untitled 1.md"), format!("{M1}\n")).unwrap();
        fs::write(root.join(format!("{M2}.md")), "").unwrap();
        fs::write(root.join("sub/Untitled 2.md"), "").unwrap();
        fs::write(root.join("2026-12-15.md"), "").unwrap();
        fs::write(root.join("2026-12-14.md"), "kept: not empty").unwrap();
        fs::write(root.join("sub/Other.md"), M2).unwrap();
        // Created during the run but not ours: left.
        fs::write(root.join("Untitled 3.md"), "something else").unwrap();
        fs::write(root.join("Untitled 4.md"), format!("{M1} and more")).unwrap();
        fs::write(root.join("Empty but named.md"), "").unwrap();
        fs::write(root.join("Untitled 5.md"), "Reflex trial 1765800000009").unwrap();
        fs::write(root.join(".obsidian/Untitled.md"), "").unwrap();
        fs::write(root.join("Untitled 6.txt"), "").unwrap();

        let sel = select(root, &markers(), since);
        let mut got: Vec<(String, Reason, Option<String>)> = sel
            .chosen
            .iter()
            .map(|c| {
                (
                    c.path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    c.reason.clone(),
                    c.marker.clone(),
                )
            })
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            got,
            vec![
                ("2026-12-15.md".into(), Reason::EmptyDailyNote, None),
                (format!("{M2}.md"), Reason::MarkerName, Some(M2.into())),
                (
                    "Untitled 1.md".into(),
                    Reason::MarkerContentUntitled,
                    Some(M1.into())
                ),
                (
                    "sub/Other.md".into(),
                    Reason::MarkerContentOtherName,
                    Some(M2.into())
                ),
                ("sub/Untitled 2.md".into(), Reason::EmptyUntitled, None),
            ]
        );
        assert_eq!(sel.left_new, 5);
    }

    #[test]
    fn malformed_markers_select_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let since = SystemTime::now() - Duration::from_secs(1);
        fs::write(dir.path().join("x.md"), "Reflex trial").unwrap();
        fs::write(dir.path().join("y.md"), "").unwrap();
        let sel = select(dir.path(), &["Reflex trial".into(), String::new()], since);
        assert!(sel.chosen.is_empty());
        assert_eq!(sel.left_new, 2);
    }

    #[test]
    fn moving_keeps_the_file_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("trash");
        fs::create_dir(&trash).unwrap();
        let a = dir.path().join("Untitled.md");
        fs::write(&a, M1).unwrap();
        fs::write(trash.join("Untitled.md"), "already there").unwrap();
        let dest = move_to_trash(&a, &trash).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), M1);
        assert_eq!(
            fs::read_to_string(trash.join("Untitled.md")).unwrap(),
            "already there"
        );
    }
}
