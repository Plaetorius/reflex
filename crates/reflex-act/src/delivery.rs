//! Per-delivery state handed from the engine to the macOS sink.
//!
//! The `InputSink` trait carries the app and the action, not what the gate
//! judged. The engine sets that here, on the calling thread, for the
//! duration of one `perform` call: the process id the gated tree was read
//! from, and the tree itself. The macOS sink acts on that process only, and
//! finds an element through the gated tree, so it reaches the node the gate
//! judged rather than whatever a second walk would find. Other sinks ignore
//! both.

use reflex_types::AxTree;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

thread_local! {
    static EXPECTED_PID: Cell<Option<i32>> = const { Cell::new(None) };
    static GATED_TREE: RefCell<Option<Rc<AxTree>>> = const { RefCell::new(None) };
}

/// Runs `f` with `pid` as the process the delivery must reach and `tree` as
/// the tree the gate judged.
pub(crate) fn with_target<R>(pid: Option<i32>, tree: Option<&AxTree>, f: impl FnOnce() -> R) -> R {
    let tree = tree.map(|t| Rc::new(t.clone()));
    let pid_before = EXPECTED_PID.with(|c| c.replace(pid));
    let tree_before = GATED_TREE.with(|c| c.replace(tree));
    let out = f();
    EXPECTED_PID.with(|c| c.set(pid_before));
    GATED_TREE.with(|c| *c.borrow_mut() = tree_before);
    out
}

/// The process the gated tree was read from, during a delivery; `None`
/// when the source did not say or outside a delivery.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn expected_pid() -> Option<i32> {
    EXPECTED_PID.with(Cell::get)
}

/// The tree the gate judged, during a delivery; `None` outside one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn gated_tree() -> Option<Rc<AxTree>> {
    GATED_TREE.with(|c| c.borrow().clone())
}
