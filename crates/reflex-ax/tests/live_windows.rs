//! Live test of the direct window actions against this package's own copy
//! of the native fixture. Ignored by default; it minimizes, full-screens,
//! hides and closes the fixture's window, and nothing else. Run on purpose:
//!
//! ```text
//! CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax --test live_windows -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! It needs the Accessibility permission for the app hosting the shell.
//! Like `tests/live.rs`, it launches its own copy with `open -n`, pins
//! `MacAx` to that process and quits only that process.

#![cfg(target_os = "macos")]

use fixture_app::app_id;
use reflex_ax::{MacAx, Performed, WindowAction, WindowControl};
use reflex_types::AxSource;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

fn bundle() -> PathBuf {
    let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let out = ws.join("target/reflex-ax/fixture-bundle");
    let status = Command::new(ws.join("crates/fixture-app/scripts/bundle.sh"))
        .arg(&out)
        .env(
            "CARGO_TARGET_DIR",
            ws.join("target/reflex-ax/fixture-build"),
        )
        .status()
        .expect("run bundle.sh");
    assert!(status.success(), "bundle.sh failed");
    out.join("Fixture.app")
}

fn pids_of(exe: &Path) -> Vec<i32> {
    let out = Command::new("pgrep")
        .arg("-f")
        .arg(exe)
        .output()
        .expect("run pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// This package's fixture process; dropping it quits that process only.
struct Own(i32);

impl Drop for Own {
    fn drop(&mut self) {
        // SAFETY: plain kill(2) on the process this test launched.
        unsafe { libc::kill(self.0, libc::SIGTERM) };
    }
}

#[test]
#[ignore = "drives the native fixture window; needs Accessibility permission"]
fn direct_window_actions_on_the_fixture() {
    let ax = MacAx::new();
    assert!(
        ax.trusted(),
        "grant Accessibility to the app hosting this shell"
    );
    let app = bundle();
    let exe = app.join("Contents/MacOS/fixture-app");
    let status = Command::new("open").arg("-n").arg(&app).status().unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(15);
    let pid = loop {
        if let Some(pid) = pids_of(&exe).into_iter().max() {
            break pid;
        }
        assert!(Instant::now() < deadline, "the fixture did not start");
        thread::sleep(Duration::from_millis(50));
    };
    let _own = Own(pid);
    ax.pin_process(app_id(), pid);
    let id = app_id();
    // Setup may wait for the window: the app needs a moment to build it.
    let deadline = Instant::now() + Duration::from_secs(15);
    while ax.target_window(&id, WindowAction::Minimize).is_err() {
        assert!(
            Instant::now() < deadline,
            "the fixture window did not appear"
        );
        thread::sleep(Duration::from_millis(100));
    }

    let t = Duration::from_secs(5);
    for action in [
        WindowAction::Minimize,
        WindowAction::Restore,
        WindowAction::Raise,
        WindowAction::EnterFullScreen,
        WindowAction::ExitFullScreen,
    ] {
        let started = Instant::now();
        let r = ax.window_action(&id, action, t);
        println!("{action:?}: {r:?} in {:?}", started.elapsed());
        assert!(matches!(
            r,
            Ok(Performed::Done(_) | Performed::AlreadyDone(_))
        ));
        // Full screen animates; let it finish before the next step.
        thread::sleep(Duration::from_millis(300));
    }
    for hidden in [true, false] {
        let r = ax.hide_app(&id, hidden, t);
        println!("hidden {hidden}: {r:?}");
        assert!(r.is_ok());
    }
    let r = ax.window_action(&id, WindowAction::Close, t);
    println!("Close: {r:?}");
    assert!(matches!(r, Ok(Performed::Done(s)) if !s.exists));
}
