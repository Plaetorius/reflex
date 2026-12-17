//! Reflex's model output, kept per task run with `compare run
//! --keep-model-output` (`reflex run --model-output-file`), and how
//! `compare triage` reads it.
//!
//! The file is written by Reflex: one JSON line, `{"truncated": false,
//! "turns": ["<turn 1>", ...]}`, `turns` empty when no plan ran. The run
//! record keeps only its name, whether it was there and its SHA-256; the
//! text stays in the run directory and is shown only by `compare triage
//! --show-model-output`.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The file name Reflex is given inside a run's artifacts folder (a number
/// is added when that name is taken).
pub const FILE: &str = "model-output";

/// What the run record keeps of the model output file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOutputRecord {
    /// The file, relative to the run directory.
    pub file: String,
    /// It was there, a plain file, after the run.
    pub present: bool,
    /// Its SHA-256, lower-case hex, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Its size in bytes, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

impl ModelOutputRecord {
    /// Reads the file at `path` (a link is not followed: it counts as not
    /// there); `rel` is its name relative to the run directory.
    pub fn read(path: &Path, rel: String) -> ModelOutputRecord {
        let bytes = read_plain(path);
        ModelOutputRecord {
            file: rel,
            present: bytes.is_some(),
            sha256: bytes.as_deref().map(sha256_hex),
            bytes: bytes.map(|b| b.len() as u64),
        }
    }
}

/// The bytes of a plain file; `None` for a link, a folder or no file.
pub fn read_plain(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    std::fs::read(path).ok()
}

/// The parsed file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ModelOutput {
    /// Cut at Reflex's size limit.
    #[serde(default)]
    pub truncated: bool,
    /// The text of each turn.
    #[serde(default)]
    pub turns: Vec<String>,
}

impl ModelOutput {
    /// Parses the file's text.
    pub fn parse(text: &str) -> Result<ModelOutput, String> {
        serde_json::from_str(text.trim()).map_err(|e| format!("not model output JSON: {e}"))
    }
}

/// What a run that proposed no action got from the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoActionKind {
    /// No plan ran: no turn at all.
    NoPlan,
    /// The last turn was empty.
    EmptyTurn,
    /// The last turn said done and nothing else (a goal line allowed).
    BareDone,
    /// The last turn held a reply line.
    Reply,
    /// Anything else: an action line that did not survive, text that is
    /// not a line of the grammar.
    Other,
    /// The run kept no model output.
    NotKept,
    /// The file named in the record is not there.
    Missing,
    /// The file's SHA-256 is not the recorded one: not classified.
    Changed,
    /// The file is not model output JSON.
    Unreadable,
}

impl NoActionKind {
    /// Its name in reports.
    pub fn name(self) -> &'static str {
        match self {
            NoActionKind::NoPlan => "no plan ran",
            NoActionKind::EmptyTurn => "empty turn",
            NoActionKind::BareDone => "bare done",
            NoActionKind::Reply => "reply",
            NoActionKind::Other => "other",
            NoActionKind::NotKept => "no model output kept",
            NoActionKind::Missing => "model output file missing",
            NoActionKind::Changed => "model output file changed since the run",
            NoActionKind::Unreadable => "model output file unreadable",
        }
    }
}

/// Classifies the model output of a run that proposed no action, by its
/// last turn.
pub fn classify(out: &ModelOutput) -> NoActionKind {
    let Some(last) = out.turns.last() else {
        return NoActionKind::NoPlan;
    };
    let lines: Vec<&str> = last
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("```"))
        .collect();
    if lines.is_empty() {
        return NoActionKind::EmptyTurn;
    }
    let mut done = false;
    let mut other = false;
    for l in &lines {
        let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(l) else {
            other = true;
            continue;
        };
        if o.contains_key("reply") {
            return NoActionKind::Reply;
        }
        for k in o.keys() {
            match k.as_str() {
                "done" => done = true,
                "goal" => {}
                _ => other = true,
            }
        }
    }
    if done && !other {
        NoActionKind::BareDone
    } else {
        NoActionKind::Other
    }
}

/// Reads and classifies a run's kept model output (`root` is the run
/// directory). Returns the parsed output too, when it could be read and
/// its hash matched.
pub fn classify_kept(
    root: &Path,
    rec: Option<&ModelOutputRecord>,
) -> (NoActionKind, Option<ModelOutput>) {
    let Some(rec) = rec else {
        return (NoActionKind::NotKept, None);
    };
    if !rec.present {
        return (NoActionKind::Missing, None);
    }
    let Some(bytes) = read_plain(&root.join(&rec.file)) else {
        return (NoActionKind::Missing, None);
    };
    if rec.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
        return (NoActionKind::Changed, None);
    }
    match ModelOutput::parse(&String::from_utf8_lossy(&bytes)) {
        Ok(out) => (classify(&out), Some(out)),
        Err(_) => (NoActionKind::Unreadable, None),
    }
}

/// SHA-256 of `data`, lower-case hex.
pub fn sha256_hex(data: &[u8]) -> String {
    super::sha256::hex(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(turns: &[&str]) -> ModelOutput {
        ModelOutput {
            truncated: false,
            turns: turns.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    #[test]
    fn a_run_that_proposed_no_action_is_classified_by_its_last_turn() {
        assert_eq!(classify(&out(&[])), NoActionKind::NoPlan);
        assert_eq!(classify(&out(&["  \n"])), NoActionKind::EmptyTurn);
        assert_eq!(classify(&out(&["```\n```"])), NoActionKind::EmptyTurn);
        assert_eq!(
            classify(&out(&[r#"{"done": true}"#])),
            NoActionKind::BareDone
        );
        assert_eq!(
            classify(&out(&[
                "{\"goal\": \"exists(role=Window)\"}\n{\"done\": true}"
            ])),
            NoActionKind::BareDone
        );
        assert_eq!(
            classify(&out(&[
                r#"{"action": {"press": "cmd+n"}}"#,
                r#"{"reply": "I cannot see it."}"#
            ])),
            NoActionKind::Reply
        );
        assert_eq!(
            classify(&out(&[r#"{"action": {"press": "cmd+n"}}"#])),
            NoActionKind::Other
        );
        assert_eq!(
            classify(&out(&["I will open the menu."])),
            NoActionKind::Other
        );
    }

    #[test]
    fn kept_output_is_read_only_when_its_hash_matches() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.json");
        std::fs::write(
            &p,
            "{\"truncated\":false,\"turns\":[\"{\\\"done\\\": true}\"]}\n",
        )
        .unwrap();
        let rec = ModelOutputRecord::read(&p, "m.json".into());
        assert!(rec.present);
        assert_eq!(rec.sha256.as_ref().map(String::len), Some(64));
        let (k, o) = classify_kept(dir.path(), Some(&rec));
        assert_eq!(k, NoActionKind::BareDone);
        assert_eq!(o.map(|o| o.turns.len()), Some(1));
        std::fs::write(&p, "{\"truncated\":false,\"turns\":[]}\n").unwrap();
        assert_eq!(
            classify_kept(dir.path(), Some(&rec)).0,
            NoActionKind::Changed
        );
        std::fs::remove_file(&p).unwrap();
        assert_eq!(
            classify_kept(dir.path(), Some(&rec)).0,
            NoActionKind::Missing
        );
        assert_eq!(classify_kept(dir.path(), None).0, NoActionKind::NotKept);
        // A link is not followed.
        let real = dir.path().join("real.json");
        std::fs::write(&real, "{\"turns\":[]}").unwrap();
        std::os::unix::fs::symlink(&real, &p).unwrap();
        assert!(!ModelOutputRecord::read(&p, "m.json".into()).present);
    }
}
