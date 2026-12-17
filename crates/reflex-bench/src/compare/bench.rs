//! The bench folder (`~/Desktop/Reflex Bench`, D64): the only place
//! `compare run` writes, removes or reads files. Every path is relative,
//! resolved at run time, and must stay under the folder after symlinks are
//! resolved. The folder itself is never removed, and a bench folder that is
//! itself a symlink is refused.

use super::tasks::FileCheck;
use std::path::{Component, Path, PathBuf};

/// The folder's name on the Desktop.
pub const BENCH_DIR_NAME: &str = "Reflex Bench";

/// `~/Desktop/Reflex Bench`, or `None` without `HOME`.
pub fn default_root() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("HOME")?)
            .join("Desktop")
            .join(BENCH_DIR_NAME),
    )
}

/// A relative path's static rules: not empty, not absolute, no `~`, no
/// `..`, no `.` component, no NUL.
pub fn check_relative(rel: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("bench path {rel:?}: {why}"));
    if rel.trim().is_empty() {
        return bad("empty");
    }
    if rel.starts_with('~') || rel.contains('\0') {
        return bad("must be relative to the bench folder");
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return bad("must be relative to the bench folder");
    }
    for c in p.components() {
        match c {
            Component::Normal(_) => {}
            _ => return bad("only plain names, no `..` or `.`"),
        }
    }
    Ok(())
}

/// The bench folder, canonical. It is made when missing. A symlink is
/// refused, so a link cannot point the bench at the home folder.
fn root_canonical(root: &Path) -> Result<PathBuf, String> {
    if let Ok(m) = std::fs::symlink_metadata(root) {
        if m.file_type().is_symlink() {
            return Err("the bench folder is a symlink: refused".into());
        }
        if !m.is_dir() {
            return Err("the bench folder is not a folder".into());
        }
    } else {
        std::fs::create_dir_all(root).map_err(|e| format!("bench folder: {e}"))?;
    }
    root.canonicalize()
        .map_err(|e| format!("bench folder: {e}"))
}

/// The absolute path of `rel` under `root`, checked to stay under it after
/// resolving symlinks (of the path itself when it exists, else of its
/// nearest existing ancestor). Never the folder itself.
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    check_relative(rel)?;
    let base = root_canonical(root)?;
    let full = base.join(rel);
    let probe = full
        .ancestors()
        .find(|a| std::fs::symlink_metadata(a).is_ok())
        .unwrap_or(&base);
    let canon = probe
        .canonicalize()
        .map_err(|e| format!("bench path {rel:?}: {e}"))?;
    if !canon.starts_with(&base) || (probe == full && canon == base) {
        return Err(format!(
            "bench path {rel:?} leaves the bench folder once symlinks are resolved: refused"
        ));
    }
    Ok(full)
}

/// Writes a new file (refuses to overwrite one).
pub fn write_file(root: &Path, rel: &str, text: &str) -> Result<(), String> {
    let p = resolve(root, rel)?;
    if std::fs::symlink_metadata(&p).is_ok() {
        return Err(format!("bench file {rel:?} exists already"));
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("bench file {rel:?}: {e}"))?;
        resolve(root, rel)?;
    }
    std::fs::write(&p, text).map_err(|e| format!("bench file {rel:?}: {e}"))
}

/// Makes a folder (and its parents) under the bench folder.
pub fn make_dir(root: &Path, rel: &str) -> Result<(), String> {
    let p = resolve(root, rel)?;
    std::fs::create_dir_all(&p).map_err(|e| format!("bench folder {rel:?}: {e}"))?;
    resolve(root, rel).map(|_| ())
}

/// The absolute path to hand to `open` (empty: the bench folder).
pub fn open_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() {
        root_canonical(root)
    } else {
        resolve(root, rel)
    }
}

/// Removes a file or folder under the bench folder. A path that is already
/// gone is fine (the agent may not have made it). A symlink is removed as a
/// link only if it points inside the folder.
pub fn remove(root: &Path, rel: &str) -> Result<(), String> {
    let p = resolve(root, rel)?;
    let Ok(m) = std::fs::symlink_metadata(&p) else {
        return Ok(());
    };
    let r = if m.is_dir() {
        std::fs::remove_dir_all(&p)
    } else {
        std::fs::remove_file(&p)
    };
    r.map_err(|e| format!("bench path {rel:?}: {e}"))
}

/// Whether every file check holds.
pub fn files_hold(root: &Path, checks: &[FileCheck]) -> Result<bool, String> {
    for c in checks {
        let p = resolve(root, &c.path)?;
        let exists = p.exists();
        if exists != c.exists {
            return Ok(false);
        }
        if !exists || (c.contains.is_none() && c.ends_with.is_none()) {
            continue;
        }
        if p.is_dir() {
            return Ok(false);
        }
        let bytes = std::fs::read(&p).map_err(|e| format!("bench file {:?}: {e}", c.path))?;
        let text = String::from_utf8_lossy(&bytes);
        if c.contains
            .as_ref()
            .is_some_and(|x| !text.contains(x.as_str()))
        {
            return Ok(false);
        }
        if c.ends_with
            .as_ref()
            .is_some_and(|x| !text.trim_end().ends_with(x.as_str()))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(path: &str) -> FileCheck {
        FileCheck {
            path: path.into(),
            exists: true,
            contains: None,
            ends_with: None,
        }
    }

    #[test]
    fn files_are_made_read_and_removed_under_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(BENCH_DIR_NAME);
        write_file(&root, "a/Bench 1.txt", "one\ntwo\n").unwrap();
        assert!(write_file(&root, "a/Bench 1.txt", "again").is_err());
        make_dir(&root, "b/c").unwrap();
        let mut c = check("a/Bench 1.txt");
        assert!(files_hold(&root, &[c.clone()]).unwrap());
        c.contains = Some("two".into());
        c.ends_with = Some("two".into());
        assert!(files_hold(&root, &[c.clone()]).unwrap());
        c.contains = Some("three".into());
        assert!(!files_hold(&root, &[c]).unwrap());
        let mut gone = check("x.txt");
        gone.exists = false;
        assert!(files_hold(&root, &[gone]).unwrap());
        remove(&root, "a").unwrap();
        assert!(!root.join("a").exists());
        remove(&root, "a").unwrap();
        assert!(root.exists(), "the folder itself stays");
    }

    #[test]
    fn escaping_paths_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(BENCH_DIR_NAME);
        for p in ["", "/x", "../x", "a/../../x", "./x", "~/x"] {
            assert!(resolve(&root, p).is_err(), "{p:?}");
        }
        // A symlink inside the folder that points outside it.
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(resolve(&root, "link").is_err());
        assert!(resolve(&root, "link/keep.txt").is_err());
        assert!(remove(&root, "link/keep.txt").is_err());
        assert!(remove(&root, "link").is_err());
        assert!(write_file(&root, "link/new.txt", "x").is_err());
        assert!(outside.join("keep.txt").exists());
    }

    #[test]
    fn a_bench_folder_that_is_a_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let root = tmp.path().join(BENCH_DIR_NAME);
        std::os::unix::fs::symlink(&real, &root).unwrap();
        assert!(write_file(&root, "a.txt", "x")
            .unwrap_err()
            .contains("symlink"));
    }
}
