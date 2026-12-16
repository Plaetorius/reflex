//! Live test: a background launch of the native fixture never activates it,
//! and its window is in the accessibility tree with the search field focused.
//! Ignored by default; needs accessibility permission. Follows rule 11: its
//! own bundle copy, `open -n -g`, pinned process id, quits only that pid.
#![cfg(target_os = "macos")]

use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{self, NonNull};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let name = CFString::from_str(name);
    let mut out: *const CFType = ptr::null();
    // SAFETY: `out` is a live local the call writes into. On success the
    // value follows the Copy rule (+1), so `from_raw` takes ownership once.
    let err = unsafe { el.copy_attribute_value(&name, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: see above.
    NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

fn text(el: &AXUIElement, name: &str) -> Option<String> {
    attr(el, name).and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()))
}

fn elements(el: &AXUIElement, name: &str) -> Vec<CFRetained<AXUIElement>> {
    let Some(v) = attr(el, name) else {
        return Vec::new();
    };
    let Some(arr) = v.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: an array from the accessibility API holds CF objects, so
    // viewing its items as `CFType` is valid; each one is still checked by
    // `downcast`.
    let arr: &CFArray<CFType> = unsafe { &*(arr as *const CFArray).cast() };
    arr.iter()
        .filter_map(|c| c.downcast::<AXUIElement>().ok())
        .collect()
}

fn has_identifier(el: &AXUIElement, id: &str, depth: usize) -> bool {
    if text(el, "AXIdentifier").as_deref() == Some(id) {
        return true;
    }
    depth > 0
        && elements(el, "AXChildren")
            .iter()
            .any(|c| has_identifier(c, id, depth - 1))
}

/// What the tree of the app at `pid` shows now.
#[derive(Debug, Default)]
struct Seen {
    window_title: Option<String>,
    focused_window_id: Option<String>,
    focused_id: Option<String>,
    mute_present: bool,
}

fn look(pid: i32) -> Seen {
    // SAFETY: creates a new element for a pid; it is released by CFRetained.
    let app = unsafe { AXUIElement::new_application(pid) };
    let window = elements(&app, "AXWindows")
        .into_iter()
        .find(|w| text(w, "AXRole").as_deref() == Some("AXWindow"));
    let focused_window =
        attr(&app, "AXFocusedWindow").and_then(|v| v.downcast::<AXUIElement>().ok());
    let focused = attr(&app, "AXFocusedUIElement").and_then(|v| v.downcast::<AXUIElement>().ok());
    Seen {
        window_title: window.as_ref().and_then(|w| text(w, "AXTitle")),
        focused_window_id: focused_window.and_then(|w| text(&w, "AXIdentifier")),
        focused_id: focused.and_then(|f| text(&f, "AXIdentifier")),
        mute_present: window.is_some_and(|w| has_identifier(&w, "mute", 8)),
    }
}

/// The pid of the system's front app, from LaunchServices.
fn front_pid() -> Option<i32> {
    let out = Command::new("lsappinfo").arg("front").output().ok()?;
    let asn = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let out = Command::new("lsappinfo")
        .args(["info", "-only", "pid", &asn])
        .output()
        .ok()?;
    // Prints `"pid"=1234`.
    String::from_utf8_lossy(&out.stdout)
        .rsplit('=')
        .next()?
        .trim()
        .parse()
        .ok()
}

fn alive(pid: i32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Quits only our own process: SIGTERM, then SIGKILL if it lingers.
struct Owned(i32);

impl Drop for Owned {
    fn drop(&mut self) {
        let pid = self.0.to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(self.0) && Instant::now() < deadline {
            sleep(Duration::from_millis(50));
        }
        if alive(self.0) {
            let _ = Command::new("kill").args(["-KILL", &pid]).status();
        }
    }
}

fn bundle(dir: &Path) -> PathBuf {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/bundle.sh");
    let ok = Command::new(script)
        .arg(dir)
        .status()
        .expect("run bundle.sh");
    assert!(ok.success(), "bundle.sh failed");
    dir.join("Fixture.app")
}

fn launch_background(app: &Path) -> Owned {
    let ok = Command::new("open")
        .args(["-n", "-g"])
        .arg(app)
        .status()
        .expect("open");
    assert!(ok.success(), "open -n -g failed");
    let pattern = format!("{}/Contents/MacOS/fixture-app", app.display());
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let out = Command::new("pgrep")
            .args(["-f", &pattern])
            .output()
            .unwrap();
        if let Some(pid) = String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.trim().parse::<i32>().ok())
        {
            return Owned(pid);
        }
        sleep(Duration::from_millis(25));
    }
    panic!("the fixture did not start");
}

/// Polls for `window`: every sample must show the fixture not frontmost,
/// and `ready` must hold by the end.
fn poll(pid: i32, window: Duration, ready: impl Fn(&Seen) -> bool) -> Seen {
    let start = Instant::now();
    let mut last = Seen::default();
    let mut ready_at = None;
    while start.elapsed() < window {
        assert_ne!(
            front_pid(),
            Some(pid),
            "the fixture became frontmost after {:?}",
            start.elapsed()
        );
        last = look(pid);
        if ready(&last) && ready_at.is_none() {
            ready_at = Some(start.elapsed());
        }
        sleep(Duration::from_millis(50));
    }
    assert!(ready(&last), "not ready after {window:?}: {last:?}");
    eprintln!("ready after {ready_at:?}");
    last
}

#[test]
#[ignore = "launches the native fixture; needs accessibility permission"]
fn background_launch_stays_behind_with_a_focused_window() {
    // SAFETY: takes no argument and only reads this process's trust state.
    if !unsafe { AXIsProcessTrusted() } {
        panic!("this process is not trusted for accessibility");
    }
    let dir = std::env::temp_dir().join(format!("fixture-bg-{}", std::process::id()));
    let app = bundle(&dir);
    let fixture = launch_background(&app);
    let pid = fixture.0;

    let seen = poll(pid, Duration::from_secs(2), |s| {
        s.window_title.is_some()
            && s.focused_window_id.as_deref() == Some("main")
            && s.focused_id.as_deref() == Some("search")
            && s.mute_present
    });
    assert_eq!(seen.window_title.as_deref(), Some("Fixture"));

    // A deep link to our own copy is handled without activating it.
    let ok = Command::new("open")
        .args(["-g", "-a"])
        .arg(&app)
        .arg("reflexfixture://user?id=U3")
        .status()
        .expect("open url");
    assert!(ok.success());
    poll(pid, Duration::from_secs(2), |s| {
        s.window_title.as_deref() == Some("Fixture - Maria Garcia")
            && s.focused_id.as_deref() == Some("message")
    });

    drop(fixture);
    assert!(!alive(pid), "the fixture did not quit");
    let _ = std::fs::remove_dir_all(&dir);
}
