//! Watches app activations for a while and prints the history and the
//! previous app, as bundle ids and process ids only. Read-only: it
//! activates nothing; switch apps by hand while it runs.
//!
//! ```text
//! cargo run -p reflex-ax --example activations -- [seconds]   # default 20
//! ```
//!
//! The main thread runs its run loop, which `NSWorkspace` notifications
//! need. Set `NO_RUN_LOOP=1` to sleep instead and see what arrives without
//! it (only the frontmost reads at each print).

#[cfg(target_os = "macos")]
fn main() {
    use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
    use reflex_ax::{ActivationHistory, AppActivations, MacActivations};
    use std::time::{Duration, Instant};

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);
    let no_loop = std::env::var_os("NO_RUN_LOOP").is_some();
    let acts = MacActivations::start(ActivationHistory::default());
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if no_loop {
            std::thread::sleep(Duration::from_secs(2));
        } else {
            // SAFETY: an immutable framework constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, 2.0, false);
        }
        let recent: Vec<String> = acts
            .recent()
            .iter()
            .map(|a| format!("{}({})", a.bundle_id, a.pid))
            .collect();
        println!("recent: {}", recent.join(", "));
        println!(
            "previous: {:?}",
            acts.previous_app().map(|a| (a.bundle_id, a.pid))
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macOS only");
}
