//! Opt-in local copy of each microphone press, for development: the audio
//! the recognizer received, as a WAV, and one line in `index.jsonl`.
//!
//! Off unless the caller names a directory
//! ([`crate::TranscriberConfig::keep_audio_dir`] or
//! [`crate::LocalTranscriber::set_keep_audio_dir`]). Never active for file
//! or sample input. Nothing is uploaded: this module only writes local files.
//!
//! Layout of the directory:
//! - `<UTC>-<NNNN>.wav`, for example `20261215T212401.123Z-0001.wav`: 16 kHz
//!   mono 16-bit, exactly the audio of the press. No user text in names, and
//!   name order is time order, so the directory replays through
//!   `REFLEX_VOICE_TEST_DIR` in the order it was spoken.
//! - `index.jsonl`, one JSON object per press:
//!   `{"file","utc","started_unix_ms","duration_ms","transcript","capture"}`.
//!   `capture` is the [`CaptureTiming`] of the press, or null. A practice
//!   press (the caller showed a command and the user read it, see
//!   [`crate::LocalTranscriber::set_keep_label`]) also has `"said"`, the
//!   command shown, and `"practice": true`.
//! - Optionally `labels.jsonl`, written by hand, one `{"file","said"}` per
//!   line: labels for presses kept without one. [`read_index`] reads them;
//!   a `said` in the index line wins.
//!
//! The directory is created with mode 0700, the files with 0600.

use crate::protocol::CaptureTiming;
use reflex_types::AudioClip;
use serde_json::json;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// The index file's name in the directory.
pub const INDEX: &str = "index.jsonl";
/// The optional hand-written labels file's name in the directory.
pub const LABELS: &str = "labels.jsonl";

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// `YYYYMMDDTHHMMSS.mmmZ` for Unix ms, and the RFC 3339 form.
fn utc(unix_ms: u64) -> (String, String) {
    let secs = unix_ms / 1000;
    let ms = unix_ms % 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        format!("{y:04}{m:02}{d:02}T{h:02}{mi:02}{s:02}.{ms:03}Z"),
        format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z"),
    )
}

fn capture_json(c: &CaptureTiming) -> serde_json::Value {
    json!({
        "first_sample_ms": c.first_sample_ms,
        "start_ms": c.start_ms,
        "prepared": c.prepared,
        "held_ms": c.held_ms,
        "tail_ms": c.tail_ms,
        "tail_complete": c.tail_complete,
    })
}

/// Writes one press: its WAV, then its index line. Returns the WAV's file
/// name. `said`, when given, is what the user was asked to say (a practice
/// press): written as `"said"` with `"practice": true`.
pub fn write_press(
    dir: &Path,
    clip: &AudioClip,
    transcript: &str,
    capture: Option<&CaptureTiming>,
    said: Option<&str>,
) -> io::Result<String> {
    if !dir.is_dir() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let (stamp, rfc) = utc(clip.started_unix_ms);
    let (name, file) = loop {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
        let name = format!("{stamp}-{n:04}.wav");
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(&name))
        {
            Ok(f) => break (name, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: clip.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::new(BufWriter::new(file), spec).map_err(io::Error::other)?;
    for &s in &clip.samples {
        w.write_sample(s).map_err(io::Error::other)?;
    }
    w.finalize().map_err(io::Error::other)?;
    let duration_ms = clip.samples.len() as u64 * 1000 / u64::from(clip.sample_rate.max(1));
    let mut line = json!({
        "file": name,
        "utc": rfc,
        "started_unix_ms": clip.started_unix_ms,
        "duration_ms": duration_ms,
        "transcript": transcript,
        "capture": capture.map(capture_json),
    });
    if let Some(said) = said {
        line["said"] = json!(said);
        line["practice"] = json!(true);
    }
    let mut index = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join(INDEX))?;
    writeln!(index, "{line}")?;
    Ok(name)
}

/// One line of `index.jsonl`.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    /// WAV file name, in the same directory.
    pub file: String,
    /// Final transcript when the press was made.
    pub transcript: String,
    /// Length of the audio.
    pub duration_ms: u64,
    /// What the user was asked to say, when known: the index line's
    /// `said`, else the line of `labels.jsonl` for this file.
    pub said: Option<String>,
    /// Kept in practice mode (`"practice": true`).
    pub practice: bool,
}

fn json_lines(path: &Path) -> io::Result<Vec<serde_json::Value>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .collect())
}

/// Reads `index.jsonl` of a kept directory, with the labels of
/// `labels.jsonl` when that file exists. Lines that do not parse are
/// skipped.
pub fn read_index(dir: &Path) -> io::Result<Vec<IndexEntry>> {
    let str_of =
        |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    let labels: std::collections::HashMap<String, String> = match json_lines(&dir.join(LABELS)) {
        Ok(lines) => lines
            .iter()
            .filter_map(|v| Some((str_of(v, "file")?, str_of(v, "said")?)))
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e),
    };
    Ok(json_lines(&dir.join(INDEX))?
        .iter()
        .filter_map(|v| {
            let file = str_of(v, "file")?;
            Some(IndexEntry {
                said: str_of(v, "said").or_else(|| labels.get(&file).cloned()),
                practice: v.get("practice").and_then(|x| x.as_bool()).unwrap_or(false),
                transcript: str_of(v, "transcript").unwrap_or_default(),
                duration_ms: v.get("duration_ms").and_then(|x| x.as_u64()).unwrap_or(0),
                file,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn utc_formats() {
        assert_eq!(utc(0).0, "19700101T000000.000Z");
        // 2026-12-15T21:24:01.123Z
        assert_eq!(utc(1_797_369_841_123).1, "2026-12-15T21:24:01.123Z");
        assert_eq!(utc(951_782_400_000).1, "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn writes_wav_and_index_with_private_modes() {
        let root = std::env::temp_dir().join(format!("reflex-voice-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("kept");
        let clip = AudioClip {
            started_unix_ms: 1_797_369_841_123,
            sample_rate: 16_000,
            samples: (0..8000).map(|i| (i % 200) as i16 * 100).collect(),
        };
        let cap = CaptureTiming {
            first_sample_ms: Some(31.5),
            start_ms: 20.0,
            prepared: true,
            held_ms: Some(500.0),
            tail_ms: Some(0.0),
            tail_complete: true,
        };
        let a = write_press(&dir, &clip, "Open calendar.", Some(&cap), None).unwrap();
        let b = write_press(&dir, &clip, "", None, Some("open calendar")).unwrap();
        assert!(
            a.starts_with("20261215T212401.123Z-") && a.ends_with(".wav"),
            "{a}"
        );
        assert!(a < b, "name order is press order: {a} {b}");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(&a)), 0o600);
        assert_eq!(mode(&dir.join(INDEX)), 0o600);
        let back = crate::audio::read_wav_16k(&dir.join(&a)).unwrap();
        assert_eq!(back.len(), 8000);
        let mut r = hound::WavReader::open(dir.join(&a)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().map(Result::unwrap).collect();
        assert_eq!(s, clip.samples);
        let idx = read_index(&dir).unwrap();
        assert_eq!(idx.len(), 2);
        assert_eq!(idx[0].file, a);
        assert_eq!(idx[0].transcript, "Open calendar.");
        assert_eq!(idx[0].duration_ms, 500);
        let line = std::fs::read_to_string(dir.join(INDEX)).unwrap();
        let v: serde_json::Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
        assert_eq!(v["utc"], "2026-12-15T21:24:01.123Z");
        assert_eq!(v["capture"]["first_sample_ms"], 31.5);
        assert!(line.lines().nth(1).unwrap().contains("\"capture\":null"));
        // An unlabelled press has no label fields; a practice press has both.
        assert!(v.get("said").is_none() && v.get("practice").is_none());
        assert_eq!(idx[0].said, None);
        assert!(!idx[0].practice);
        assert_eq!(idx[1].said.as_deref(), Some("open calendar"));
        assert!(idx[1].practice);
        // A labels file fills the missing label; the index's own wins.
        std::fs::write(
            dir.join(LABELS),
            format!("{{\"file\":\"{a}\",\"said\":\"open notes\"}}\n{{\"file\":\"{b}\",\"said\":\"other\"}}\nnot json\n"),
        )
        .unwrap();
        let idx = read_index(&dir).unwrap();
        assert_eq!(idx[0].said.as_deref(), Some("open notes"));
        assert_eq!(idx[1].said.as_deref(), Some("open calendar"));
        assert!(!idx[0].practice);
        let _ = std::fs::remove_dir_all(&root);
    }
}
