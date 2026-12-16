//! WAV files instead of the microphone, so the whole chain (speech,
//! transcript, match, action) can run without a microphone and without
//! microphone permission. The real models still run.
//!
//! The contract, read by [`crate::LocalTranscriber::new`] when the
//! configured input is the microphone:
//!
//! - `REFLEX_VOICE_TEST_WAV=<file.wav>`: every key press plays this file in
//!   real time, then silence until key up.
//! - `REFLEX_VOICE_TEST_DIR=<dir>`: each key press plays the next `*.wav` of
//!   the directory, in file-name order. The directory is listed again at
//!   each press. After the last file, `start()` returns
//!   `VoiceError::Unavailable`.
//! - If both are set, `REFLEX_VOICE_TEST_WAV` wins.
//! - Any WAV works: it is down-mixed and resampled to 16 kHz mono. A file
//!   that cannot be read makes `new()` fail (`TEST_WAV`) or that press fail
//!   (`TEST_DIR`), with `VoiceError::Unavailable` naming the file.
//! - When the source is active, `new()` writes one line to stderr saying so.
//!   The microphone is never opened and permission is never asked.
//! - Unset or empty: nothing changes.

use reflex_types::VoiceError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Plays one file at every press.
pub const TEST_WAV_ENV: &str = "REFLEX_VOICE_TEST_WAV";
/// Plays the next file of a directory at each press.
pub const TEST_DIR_ENV: &str = "REFLEX_VOICE_TEST_DIR";

/// Where the test audio comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestSource {
    /// The same file at every press.
    File(PathBuf),
    /// The next `*.wav` of this directory, in name order, at each press.
    Dir(PathBuf),
    /// The next file of this list at each press.
    Files(Vec<PathBuf>),
}

/// WAV files played instead of the microphone, one per key press.
#[derive(Debug, Clone)]
pub struct TestWavs {
    source: TestSource,
    next: Arc<AtomicUsize>,
}

fn unavailable(what: &str, path: &Path, e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Unavailable(format!("{what} {}: {e}", path.display()))
}

impl TestWavs {
    /// A test source.
    pub fn new(source: TestSource) -> Self {
        Self {
            source,
            next: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The test source the environment asks for, read through `get` (the
    /// process environment in [`TestWavs::from_env`]). `None` when neither
    /// variable is set to a non-empty value.
    pub fn from_vars(get: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let set = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        set(TEST_WAV_ENV)
            .map(TestSource::File)
            .or_else(|| set(TEST_DIR_ENV).map(TestSource::Dir))
            .map(Self::new)
    }

    /// [`TestWavs::from_vars`] on the process environment.
    pub fn from_env() -> Option<Self> {
        Self::from_vars(|k| std::env::var_os(k))
    }

    /// Where the audio comes from.
    pub fn source(&self) -> &TestSource {
        &self.source
    }

    /// The `*.wav` files of `dir` in name order.
    pub fn list(dir: &Path) -> Result<Vec<PathBuf>, VoiceError> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| unavailable("cannot list", dir, e))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")))
            .collect();
        files.sort();
        Ok(files)
    }

    /// The file the next press plays, and moves on. Reads nothing.
    pub fn next_file(&self) -> Result<PathBuf, VoiceError> {
        match &self.source {
            TestSource::File(f) => Ok(f.clone()),
            TestSource::Files(files) => {
                let i = self.next.fetch_add(1, Ordering::SeqCst);
                files.get(i).cloned().ok_or_else(|| {
                    VoiceError::Unavailable(format!("no file left ({} played)", files.len()))
                })
            }
            TestSource::Dir(d) => {
                let files = Self::list(d)?;
                let i = self.next.fetch_add(1, Ordering::SeqCst);
                files.get(i).cloned().ok_or_else(|| {
                    VoiceError::Unavailable(format!(
                        "{TEST_DIR_ENV}: no .wav left in {} ({} played)",
                        d.display(),
                        files.len()
                    ))
                })
            }
        }
    }

    /// The next press's audio: the file and its 16 kHz mono samples.
    pub fn next_press(&self) -> Result<(PathBuf, Vec<f32>), VoiceError> {
        let f = self.next_file()?;
        let samples =
            crate::audio::read_wav_16k(&f).map_err(|e| unavailable("cannot read WAV", &f, e))?;
        Ok((f, samples))
    }

    /// The line written to stderr when the source is active.
    pub fn banner(&self) -> String {
        match &self.source {
            TestSource::File(f) => format!(
                "reflex-voice: test audio source active ({TEST_WAV_ENV}={}): each talk-key press plays this file, the microphone is not used",
                f.display()
            ),
            TestSource::Files(f) => format!(
                "reflex-voice: test audio source active: {} files, one per press, the microphone is not used",
                f.len()
            ),
            TestSource::Dir(d) => format!(
                "reflex-voice: test audio source active ({TEST_DIR_ENV}={}): each talk-key press plays the next .wav in name order, the microphone is not used",
                d.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let m: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn variables_pick_the_source() {
        assert!(TestWavs::from_vars(vars(&[])).is_none());
        assert!(TestWavs::from_vars(vars(&[(TEST_WAV_ENV, "")])).is_none());
        let f = TestWavs::from_vars(vars(&[(TEST_WAV_ENV, "a.wav")])).unwrap();
        assert_eq!(f.source(), &TestSource::File("a.wav".into()));
        let d = TestWavs::from_vars(vars(&[(TEST_DIR_ENV, "d")])).unwrap();
        assert_eq!(d.source(), &TestSource::Dir("d".into()));
        let both = TestWavs::from_vars(vars(&[(TEST_WAV_ENV, "a.wav"), (TEST_DIR_ENV, "d")]));
        assert_eq!(both.unwrap().source(), &TestSource::File("a.wav".into()));
    }

    #[test]
    fn a_directory_plays_its_wavs_in_name_order_then_runs_out() {
        let dir = std::env::temp_dir().join(format!("reflex-voice-testdir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["b.wav", "a.WAV", "c.txt", "c.wav"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let t = TestWavs::new(TestSource::Dir(dir.clone()));
        let names: Vec<String> = (0..3)
            .map(|_| {
                t.next_file()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["a.WAV", "b.wav", "c.wav"]);
        assert!(
            matches!(t.next_file(), Err(VoiceError::Unavailable(m)) if m.contains("no .wav left"))
        );
        // The bytes are not a WAV: reading reports the file.
        let t = TestWavs::new(TestSource::Dir(dir.clone()));
        assert!(matches!(t.next_press(), Err(VoiceError::Unavailable(m)) if m.contains("a.WAV")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_plays_at_every_press() {
        let t = TestWavs::new(TestSource::File("same.wav".into()));
        assert_eq!(t.next_file().unwrap(), PathBuf::from("same.wav"));
        assert_eq!(t.next_file().unwrap(), PathBuf::from("same.wav"));
    }
}
