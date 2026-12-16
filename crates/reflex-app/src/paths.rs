//! Where Reflex keeps its files. Every path is resolved at run time from the
//! home directory; nothing here is fixed at build time.

use std::path::PathBuf;

/// Environment variable that replaces the support folder, for tests and for
/// trying Reflex without touching the real one.
pub const HOME_ENV: &str = "REFLEX_HOME";

/// The support folder: `~/Library/Application Support/Reflex`, or the
/// folder named by [`HOME_ENV`]. `None` when the home directory is unknown.
pub fn support_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Reflex"),
    )
}

/// The hand-editable configuration file.
pub fn config_file() -> Option<PathBuf> {
    support_dir().map(|d| d.join("config.yaml"))
}

/// Kept talk-key presses (config `keep_audio`): a WAV and a line in
/// `index.jsonl` each. Only on this Mac.
pub fn recordings_dir() -> Option<PathBuf> {
    support_dir().map(|d| d.join("recordings"))
}

/// The user's own routes: every `*.yaml` in this folder is loaded at start.
pub fn routes_dir() -> Option<PathBuf> {
    support_dir().map(|d| d.join("routes"))
}

/// The user's entity file (people, channels): `entities.yaml`.
pub fn entities_file() -> Option<PathBuf> {
    support_dir().map(|d| d.join("entities.yaml"))
}

/// The request log the app writes. Under [`HOME_ENV`] it moves with the
/// support folder; otherwise it is the logger's default file.
pub fn log_file() -> Option<PathBuf> {
    if std::env::var_os(HOME_ENV).is_some_and(|v| !v.is_empty()) {
        return support_dir().map(|d| d.join("logs").join("requests.jsonl"));
    }
    reflex_log::Store::default_path().ok()
}
