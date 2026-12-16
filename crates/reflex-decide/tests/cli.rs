//! The `reflex-decide` command: `fetch` shows its plan and refuses without
//! `--yes-download`; with it, a downloaded file that fails the checksum is
//! deleted. No test reaches the network: the download test replaces the
//! downloader with a local script.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_reflex-decide");

fn temp_home(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reflex-decide-cli-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Runs the binary with `home` as `$HOME`, no `REFLEX_MODEL_DIR`, and the
/// models directory given as `~/models`.
fn run(home: &Path, args: &[&str], downloader: Option<&Path>) -> Output {
    let mut c = Command::new(BIN);
    c.args(args)
        .args(["--dir", "~/models"])
        .env("HOME", home)
        .env_remove("REFLEX_MODEL_DIR")
        .env_remove("REFLEX_DECIDE_DOWNLOADER");
    if let Some(d) = downloader {
        c.env("REFLEX_DECIDE_DOWNLOADER", d);
    }
    c.output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn fetch_without_the_flag_prints_the_plan_and_refuses() {
    let home = temp_home("plan");
    let o = run(&home, &["fetch"], None);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(3), "{t}");
    let m = &reflex_decide::MANIFEST[0];
    assert!(t.contains(&m.url()), "{t}");
    assert!(t.contains(m.sha256));
    assert!(t.contains(&m.size_bytes.to_string()));
    assert!(t.contains(m.license));
    assert!(t.contains("target"));
    assert!(
        t.contains(&format!("~/models/{}/{}", m.subdir, m.file)),
        "{t}"
    );
    assert!(t.contains("Not downloading"));
    assert!(t.contains("--yes-download"));
    // No absolute path, nothing written.
    assert!(!t.contains(&home.to_string_lossy().to_string()), "{t}");
    assert!(files_under(&home).is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn fetch_all_lists_every_pinned_model() {
    let home = temp_home("all");
    let o = run(&home, &["fetch", "--all"], None);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(3));
    for m in reflex_decide::MANIFEST {
        assert!(t.contains(&m.url()), "{}", m.id);
    }
    assert!(files_under(&home).is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn a_download_failing_the_check_is_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("bad-download");
    let script = home.join("fake-downloader.sh");
    // Writes the wrong bytes where it is told to, never touching the network.
    fs::write(&script, "#!/bin/sh\nprintf 'not the weights' > \"$2\"\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let o = run(&home, &["fetch", "--yes-download"], Some(&script));
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(t.contains("bytes"), "{t}");
    assert!(t.contains("deleted"), "{t}");
    let left: Vec<PathBuf> = files_under(&home)
        .into_iter()
        .filter(|p| p != &script)
        .collect();
    assert!(left.is_empty(), "{left:?}");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn verify_reports_missing_and_wrong_files() {
    let home = temp_home("verify");
    let o = run(&home, &["verify"], None);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("not downloaded"));

    let m = &reflex_decide::MANIFEST[0];
    let path = home.join("models").join(m.subdir).join(m.file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"tiny").unwrap();
    let o = run(&home, &["verify", m.id], None);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1));
    assert!(t.contains("has 4 bytes"), "{t}");
    assert!(!t.contains(&home.to_string_lossy().to_string()), "{t}");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn usage_errors() {
    let home = temp_home("usage");
    assert_eq!(run(&home, &["nope"], None).status.code(), Some(2));
    assert_eq!(
        run(&home, &["verify", "--yes-download"], None)
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&home, &["fetch", "--bogus"], None).status.code(),
        Some(2)
    );
    let o = run(&home, &["fetch", "no-such-model"], None);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("unknown model"));
    let o = run(&home, &["models"], None);
    assert_eq!(o.status.code(), Some(0));
    assert!(text(&o).contains(reflex_decide::DEFAULT_MODEL_ID));
    fs::remove_dir_all(home).unwrap();
}
