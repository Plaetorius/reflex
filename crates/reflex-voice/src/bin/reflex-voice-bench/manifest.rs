//! The audio manifest: `manifest.jsonl` in the audio directory, one JSON
//! object per recording. Written by `record` and `synth`, read by `run`.

use std::io::Write;
use std::path::Path;

/// File name of the manifest inside an audio directory.
pub const MANIFEST: &str = "manifest.jsonl";

/// One recording.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// Command id, `c001`..`c100`.
    pub id: String,
    /// WAV file name relative to the audio directory.
    pub file: String,
    /// Reference text (what was meant to be said).
    pub text: String,
    /// Trigger phrase inside `text`.
    pub trigger: String,
    /// `human` for microphone recordings, `synthetic:say:<voice>` for
    /// macOS text to speech.
    #[serde(default)]
    pub source: String,
    /// Length of the recording in seconds.
    #[serde(default)]
    pub duration_s: f64,
}

/// Reads a manifest. A missing file is an empty manifest.
pub fn read(dir: &Path) -> Result<Vec<Entry>, String> {
    let p = dir.join(MANIFEST);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", p.display())),
    };
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|e| format!("{}:{}: {e}", p.display(), i + 1))
        })
        .collect()
}

/// Writes the whole manifest atomically (temp file, then rename), sorted by id.
pub fn write(dir: &Path, entries: &[Entry]) -> Result<(), String> {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let tmp = dir.join(format!("{MANIFEST}.tmp"));
    let mut f = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    for e in &sorted {
        let line = serde_json::to_string(e).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())?;
    }
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(MANIFEST)).map_err(|e| e.to_string())
}

/// Inserts or replaces the entry with the same id.
pub fn upsert(entries: &mut Vec<Entry>, entry: Entry) {
    entries.retain(|e| e.id != entry.id);
    entries.push(entry);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_upsert() {
        let dir =
            std::env::temp_dir().join(format!("reflex-voice-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read(&dir).unwrap().is_empty());
        let e = |id: &str, text: &str| Entry {
            id: id.into(),
            file: format!("{id}.wav"),
            text: text.into(),
            trigger: text.into(),
            source: "human".into(),
            duration_s: 1.0,
        };
        let mut v = vec![e("c002", "b"), e("c001", "a")];
        upsert(&mut v, e("c002", "b2"));
        write(&dir, &v).unwrap();
        let back = read(&dir).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].id, "c001");
        assert_eq!(back[1].text, "b2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
