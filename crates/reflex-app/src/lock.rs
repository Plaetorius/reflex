//! One engine acts at a time: a lock file in the support folder, held with
//! `flock` for as long as the engine runs. The system drops the lock when
//! the process exits, however it exits (a crash included), so a stale file
//! never blocks the next start.
//!
//! Taken by `reflex serve` on this Mac (it can switch to real input at any
//! time) and by `reflex run` / `reflex repl` with `--real`. A dry run and
//! the fixture target need none. A second engine refuses with
//! [`ALREADY_RUNNING`] and exits with [`EXIT_ALREADY_RUNNING`].

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// The lock file, in the support folder.
pub const LOCK_FILE: &str = "engine.lock";

/// The fixed word of the refusal, first on its line.
pub const ALREADY_RUNNING: &str = "already_running";

/// The exit code of a refused start (`EX_TEMPFAIL`).
pub const EXIT_ALREADY_RUNNING: i32 = 75;

/// How long a held lock is tried again before the start is refused. A lock
/// just let go can outlive its holder for an instant: a child being started
/// at that moment holds a copy of the descriptor until it runs its program
/// (which closes it). A restart right after a quit must not be refused for
/// that.
pub const RETRY_FOR: std::time::Duration = std::time::Duration::from_millis(200);

/// The pause between two tries.
const RETRY_EVERY: std::time::Duration = std::time::Duration::from_millis(10);

/// The lock, held until dropped (or the process ends).
#[derive(Debug)]
pub struct EngineLock {
    _file: File,
    path: PathBuf,
}

impl EngineLock {
    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why the lock was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    /// Another engine holds it. Its process id, when the file says.
    Held(Option<u32>),
    /// The folder or the file could not be used.
    Io(String),
}

impl LockError {
    /// The line for the user: [`ALREADY_RUNNING`] first.
    pub fn line(&self) -> String {
        match self {
            LockError::Held(pid) => format!(
                "{ALREADY_RUNNING}: another Reflex engine is already acting on this Mac{}; \
                 quit it first (a dry run needs no lock)",
                pid.map(|p| format!(" (process {p})")).unwrap_or_default()
            ),
            LockError::Io(e) => format!("engine lock: {e}"),
        }
    }
}

/// Takes the lock in `dir` (created when missing). A held lock is tried
/// again for [`RETRY_FOR`] at most, then refused.
pub fn acquire(dir: &Path) -> Result<EngineLock, LockError> {
    std::fs::create_dir_all(dir).map_err(|e| LockError::Io(e.to_string()))?;
    let path = dir.join(LOCK_FILE);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| LockError::Io(e.to_string()))?;
    let deadline = std::time::Instant::now() + RETRY_FOR;
    loop {
        // SAFETY: a valid open descriptor, owned by `file` for the whole call.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EWOULDBLOCK) if std::time::Instant::now() < deadline => {
                std::thread::sleep(RETRY_EVERY)
            }
            Some(libc::EWOULDBLOCK) => return Err(LockError::Held(holder(&path))),
            _ => return Err(LockError::Io(err.to_string())),
        }
    }
    // The holder's process id, for the refusal line of the next one.
    let _ = file.set_len(0);
    let _ = writeln!(file, "{}", std::process::id());
    Ok(EngineLock { _file: file, path })
}

/// The process id written by the holder.
fn holder(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_lock_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        assert_eq!(first.path(), dir.path().join(LOCK_FILE));
        let second = acquire(dir.path()).unwrap_err();
        assert_eq!(second, LockError::Held(Some(std::process::id())));
        assert!(second.line().starts_with("already_running: "));
        drop(first);
        assert!(acquire(dir.path()).is_ok());
    }

    #[test]
    fn a_lock_let_go_within_the_retry_time_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        let let_go = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(first);
        });
        assert!(acquire(dir.path()).is_ok(), "taken once let go");
        let_go.join().unwrap();
        // Still held after the retry time: refused, without waiting longer.
        let held = acquire(dir.path()).unwrap();
        let t = std::time::Instant::now();
        assert!(acquire(dir.path()).is_err());
        assert!(t.elapsed() < RETRY_FOR * 5);
        drop(held);
    }

    #[test]
    fn a_missing_folder_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b");
        assert!(acquire(&nested).is_ok());
    }
}
