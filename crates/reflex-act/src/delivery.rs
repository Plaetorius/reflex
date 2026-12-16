//! Per-delivery state handed from the engine to the macOS sink.
//!
//! The `InputSink` trait carries the app and the action, not the process
//! the gate judged. The engine sets that process id here, on the calling
//! thread, for the duration of one `perform` call; the macOS sink reads it
//! and acts on that process only. Other sinks ignore it.

use std::cell::Cell;

thread_local! {
    static EXPECTED_PID: Cell<Option<i32>> = const { Cell::new(None) };
}

/// Runs `f` with `pid` as the process the delivery must reach.
pub(crate) fn with_pid<R>(pid: Option<i32>, f: impl FnOnce() -> R) -> R {
    let before = EXPECTED_PID.with(|c| c.replace(pid));
    let out = f();
    EXPECTED_PID.with(|c| c.set(before));
    out
}

/// The process the gated tree was read from, during a delivery; `None`
/// when the source did not say or outside a delivery.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn expected_pid() -> Option<i32> {
    EXPECTED_PID.with(Cell::get)
}
