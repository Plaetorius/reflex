//! Live smoke test of the bundled native fixture app, ignored by default.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[test]
#[ignore = "launches the native fixture app"]
fn bundles_launches_and_quits_fixture_app() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bundle_dir = std::env::temp_dir().join(format!("fixture-app-smoke-{}", std::process::id()));
    let bundle = bundle_dir.join("Fixture.app");
    let script = manifest.join("scripts/bundle.sh");
    let built = Command::new(&script)
        .arg(&bundle_dir)
        .status()
        .expect("run bundle script");
    assert!(built.success(), "bundle script failed");
    // Rule 11: our own copy (`-n`), in the background (`-g`).
    assert!(Command::new("open")
        .args(["-n", "-g"])
        .arg(&bundle)
        .status()
        .unwrap()
        .success());

    let pattern = format!(
        "{}/Fixture.app/Contents/MacOS/fixture-app",
        bundle_dir.display()
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut pid = None;
    while Instant::now() < deadline {
        let output = Command::new("pgrep")
            .args(["-f", &pattern])
            .output()
            .unwrap();
        if output.status.success() {
            pid = String::from_utf8_lossy(&output.stdout)
                .lines()
                .find(|line| !line.is_empty())
                .and_then(|line| line.parse::<u32>().ok());
            if pid.is_some() {
                break;
            }
        }
        thread::sleep(Duration::from_millis(150));
    }
    let fixture_pid = pid.expect("Fixture.app process did not start");
    // Rule 11: quit only our own pid, never by bundle id or name. AppKit
    // terminates cleanly on SIGTERM.
    let _ = Command::new("kill")
        .args(["-TERM", &fixture_pid.to_string()])
        .status();
    let stopped_by = Instant::now() + Duration::from_secs(5);
    while Instant::now() < stopped_by {
        let still_running = Command::new("kill")
            .args(["-0", &fixture_pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        if !still_running {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !Command::new("kill")
            .args(["-0", &fixture_pid.to_string()])
            .status()
            .is_ok_and(|s| s.success()),
        "Fixture.app process did not stop"
    );
}
