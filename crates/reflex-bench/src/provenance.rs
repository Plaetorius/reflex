//! Where a result came from: the commit, the machine and how busy it was.
//!
//! Read from files and, for the load average, the `vm.loadavg` sysctl. Only `compare run` starts processes, from one file (see
//! `tests/no_real_input.rs`); this module starts none, so the commit is read from the repository's
//! `.git` files, not from `git`, and whether the working tree had changes
//! is not known: [`Commit::dirty`] is always `None`. The machine record
//! holds nothing that names the user or the computer: no host name, no
//! path, no serial.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The commit the benchmark was built from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// The full commit hash, when the `.git` files could be read.
    pub hash: Option<String>,
    /// The branch `HEAD` points at; `None` on a detached head.
    pub branch: Option<String>,
    /// Whether the working tree had uncommitted changes. Always `None`:
    /// finding out needs `git status`, and this crate starts no process.
    pub dirty: Option<bool>,
    /// How the hash was found, or why it was not.
    pub note: String,
}

/// The machine the benchmark ran on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    /// `std::env::consts::OS`, for example `macos`.
    pub os: String,
    /// The OS version from the system's version file, when readable.
    pub os_version: Option<String>,
    /// `std::env::consts::ARCH`, for example `aarch64`.
    pub arch: String,
    /// Threads the OS lets this process run at once.
    pub parallelism: Option<usize>,
    /// A label given with `--machine`, for example `Apple M4`. The CPU model
    /// is not read: that needs `sysctl`, a process or `unsafe`.
    pub label: Option<String>,
    /// `release` or `debug`: latency numbers from a debug build are not
    /// comparable with a release build's.
    pub build: String,
}

impl Machine {
    /// This machine, with an optional label.
    pub fn current(label: Option<String>) -> Machine {
        Machine {
            os: std::env::consts::OS.to_owned(),
            os_version: os_version(),
            arch: std::env::consts::ARCH.to_owned(),
            parallelism: std::thread::available_parallelism().ok().map(|n| n.get()),
            label,
            build: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
            .to_owned(),
        }
    }
}

/// The system load average: runnable threads averaged over 1, 5 and 15
/// minutes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Load {
    /// Last minute.
    pub one: f64,
    /// Last 5 minutes.
    pub five: f64,
    /// Last 15 minutes.
    pub fifteen: f64,
}

/// A machine is busy when its 1-minute load average is at least this many
/// runnable threads per hardware thread. Chosen, not measured: at half the
/// hardware threads busy, a benchmark thread is often descheduled and
/// sub-millisecond latencies grow several times (one run on this repo's
/// fixture at load 9 of 10 threads read t1 time-to-done p95 16 ms against
/// 0.5 ms at lower load).
pub const BUSY_LOAD_PER_THREAD: f64 = 0.5;

/// The load average now. `/proc/loadavg` on Linux, the `vm.loadavg`
/// sysctl elsewhere. `None` when neither can be read.
pub fn load_average() -> Option<Load> {
    if let Ok(t) = std::fs::read_to_string("/proc/loadavg") {
        let mut it = t.split_whitespace().map(str::parse::<f64>);
        if let (Some(Ok(one)), Some(Ok(five)), Some(Ok(fifteen))) =
            (it.next(), it.next(), it.next())
        {
            return Some(Load { one, five, fifteen });
        }
    }
    use sysctl::Sysctl as _;
    match sysctl::Ctl::new("vm.loadavg").ok()?.value().ok()? {
        sysctl::CtlValue::Struct(bytes) => parse_loadavg(&bytes),
        _ => None,
    }
}

/// Parses the BSD `struct loadavg { fixpt_t ldavg[3]; long fscale; }`:
/// three `u32` fixed-point values, padding to 8 bytes, then an `i64` scale,
/// native byte order.
fn parse_loadavg(b: &[u8]) -> Option<Load> {
    let u32_at = |i: usize| Some(u32::from_ne_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let scale = i64::from_ne_bytes(b.get(16..24)?.try_into().ok()?);
    if scale <= 0 {
        return None;
    }
    let v = |i: usize| u32_at(i).map(|x| f64::from(x) / scale as f64);
    Some(Load {
        one: v(0)?,
        five: v(4)?,
        fifteen: v(8)?,
    })
}

/// The load at the start and the end of a run, and whether its latencies
/// may be quoted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadRecord {
    /// At the start.
    pub start: Option<Load>,
    /// At the end.
    pub end: Option<Load>,
    /// Hardware threads the busy rule divides by.
    pub threads: Option<usize>,
    /// [`BUSY_LOAD_PER_THREAD`] when the record was made.
    pub busy_load_per_thread: f64,
    /// True only when both readings exist and neither is busy.
    pub latency_quotable: bool,
    /// Why, in one sentence.
    pub reason: String,
}

impl LoadRecord {
    /// Judges a run from its two readings.
    pub fn judge(start: Option<Load>, end: Option<Load>, threads: Option<usize>) -> LoadRecord {
        let limit = threads.map(|t| t as f64 * BUSY_LOAD_PER_THREAD);
        let (quotable, reason) = match (start, end, limit) {
            (Some(s), Some(e), Some(l)) => {
                let worst = s.one.max(e.one);
                if worst >= l {
                    (
                        false,
                        format!(
                            "busy: 1-minute load {worst:.2} reached the limit {l:.1} \
                             ({BUSY_LOAD_PER_THREAD} per hardware thread)"
                        ),
                    )
                } else {
                    (
                        true,
                        format!(
                            "idle enough: 1-minute load at most {worst:.2}, under the limit {l:.1} \
                             ({BUSY_LOAD_PER_THREAD} per hardware thread)"
                        ),
                    )
                }
            }
            _ => (false, "the load average could not be read".to_owned()),
        };
        LoadRecord {
            start,
            end,
            threads,
            busy_load_per_thread: BUSY_LOAD_PER_THREAD,
            latency_quotable: quotable,
            reason,
        }
    }
}

/// The macOS product version, from `SystemVersion.plist`.
fn os_version() -> Option<String> {
    let text = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    plist_string(&text, "ProductVersion")
}

/// The `<string>` value after `<key>{key}</key>` in an XML property list.
fn plist_string(text: &str, key: &str) -> Option<String> {
    let after = text.split(&format!("<key>{key}</key>")).nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")? + start;
    let v = after[start..end].trim();
    (!v.is_empty()).then(|| v.to_owned())
}

impl Commit {
    /// The commit of the repository that holds `start` or one of its
    /// parents.
    pub fn find(start: &Path) -> Commit {
        let Some(git) = start.ancestors().find_map(git_dir) else {
            return Commit {
                note: "no .git found above the working directory".into(),
                ..Commit::default()
            };
        };
        match read_head(&git) {
            Ok((hash, branch)) => Commit {
                hash: Some(hash),
                branch,
                dirty: None,
                note: "read from the .git files; uncommitted changes not checked".into(),
            },
            Err(e) => Commit {
                note: e,
                ..Commit::default()
            },
        }
    }
}

/// The git directory of a working tree root: `.git` itself, or the
/// directory a `.git` file points at (a linked worktree).
fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    let p = Path::new(target);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    })
}

/// The directory that holds the shared refs: `commondir` of a linked
/// worktree, else the git directory itself.
fn common_dir(git: &Path) -> PathBuf {
    match std::fs::read_to_string(git.join("commondir")) {
        Ok(t) => {
            let p = Path::new(t.trim());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                git.join(p)
            }
        }
        Err(_) => git.to_path_buf(),
    }
}

fn is_hash(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `(hash, branch)` of `HEAD`.
fn read_head(git: &Path) -> Result<(String, Option<String>), String> {
    let head =
        std::fs::read_to_string(git.join("HEAD")).map_err(|e| format!("cannot read HEAD: {e}"))?;
    let head = head.trim();
    if is_hash(head) {
        return Ok((head.to_owned(), None));
    }
    let refname = head
        .strip_prefix("ref:")
        .map(str::trim)
        .ok_or("HEAD is neither a hash nor a ref")?;
    let branch = refname.strip_prefix("refs/heads/").map(str::to_owned);
    for dir in [git.to_path_buf(), common_dir(git)] {
        if let Ok(t) = std::fs::read_to_string(dir.join(refname)) {
            let t = t.trim();
            if is_hash(t) {
                return Ok((t.to_owned(), branch));
            }
        }
        if let Ok(packed) = std::fs::read_to_string(dir.join("packed-refs")) {
            for line in packed.lines() {
                if let Some((hash, name)) = line.split_once(' ') {
                    if name.trim() == refname && is_hash(hash) {
                        return Ok((hash.to_owned(), branch));
                    }
                }
            }
        }
    }
    Err(format!("ref {refname} not found (an unborn branch?)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_loose_ref_and_a_packed_ref() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(git.join("refs/heads/main"), format!("{a}\n")).unwrap();
        let c = Commit::find(&dir.path().join("sub/dir"));
        assert_eq!(c.hash.as_deref(), Some(a.as_str()));
        assert_eq!(c.branch.as_deref(), Some("main"));
        assert_eq!(c.dirty, None);

        std::fs::remove_file(git.join("refs/heads/main")).unwrap();
        std::fs::write(
            git.join("packed-refs"),
            format!("# pack-refs with: peeled\n{b} refs/heads/main\n"),
        )
        .unwrap();
        assert_eq!(Commit::find(dir.path()).hash, Some(b));

        std::fs::write(git.join("HEAD"), format!("{a}\n")).unwrap();
        let c = Commit::find(dir.path());
        assert_eq!(c.hash, Some(a));
        assert_eq!(c.branch, None);
    }

    #[test]
    fn no_repository_is_said_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let c = Commit::find(dir.path());
        // The temp directory may sit inside some repository on a developer
        // machine; only check the no-repository case when it does not.
        if c.hash.is_none() {
            assert!(!c.note.is_empty());
        }
    }

    #[test]
    fn loadavg_struct_and_busy_rule() {
        let mut b = Vec::new();
        for x in [2048u32, 1024, 512] {
            b.extend_from_slice(&x.to_ne_bytes());
        }
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&2048i64.to_ne_bytes());
        let l = parse_loadavg(&b).unwrap();
        assert_eq!((l.one, l.five, l.fifteen), (1.0, 0.5, 0.25));
        assert_eq!(parse_loadavg(&b[..20]), None);

        let at = |one| {
            Some(Load {
                one,
                five: 0.0,
                fifteen: 0.0,
            })
        };
        assert!(LoadRecord::judge(at(1.0), at(2.0), Some(10)).latency_quotable);
        let busy = LoadRecord::judge(at(1.0), at(5.0), Some(10));
        assert!(!busy.latency_quotable);
        assert!(busy.reason.starts_with("busy"));
        assert!(!LoadRecord::judge(at(1.0), None, Some(10)).latency_quotable);
        assert!(!LoadRecord::judge(at(1.0), at(1.0), None).latency_quotable);
    }

    #[test]
    fn this_machine_has_a_load_average() {
        let l = load_average().expect("macOS and Linux both give one");
        assert!(l.one >= 0.0 && l.five >= 0.0 && l.fifteen >= 0.0);
    }

    #[test]
    fn plist_version() {
        let t = "<dict><key>ProductName</key><string>macOS</string>\
                 <key>ProductVersion</key>\n\t<string>15.1</string></dict>";
        assert_eq!(plist_string(t, "ProductVersion").as_deref(), Some("15.1"));
        assert_eq!(plist_string(t, "Missing"), None);
    }
}
