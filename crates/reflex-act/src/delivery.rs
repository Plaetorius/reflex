//! Per-delivery state handed from the engine to the macOS sink.
//!
//! The `InputSink` trait carries the app and the action, not what the gate
//! judged. The engine sets that here, on the calling thread, for the
//! duration of one `perform` call: the process id the gated tree was read
//! from, and the tree itself. The macOS sink acts on that process only, and
//! finds an element through the gated tree, so it reaches the node the gate
//! judged rather than whatever a second walk would find. Other sinks ignore
//! both.
//!
//! The way back: the `InputSink` trait returns an `ActError`, which cannot
//! say why an element was not reached or that several instances run. The
//! macOS sink reports the precise [`ExecError`] here, and the engine uses
//! it in place of the flattened one.

use crate::ExecError;
use reflex_types::AxTree;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

thread_local! {
    static EXPECTED_PID: Cell<Option<i32>> = const { Cell::new(None) };
    static GATED_TREE: RefCell<Option<Rc<AxTree>>> = const { RefCell::new(None) };
    static FAILURE: RefCell<Option<ExecError>> = const { RefCell::new(None) };
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Runs `f` with `pid` as the process the delivery must reach and `tree` as
/// the tree the gate judged. Returns `f`'s result and the precise error the
/// sink reported, if any.
pub(crate) fn with_target<R>(
    pid: Option<i32>,
    tree: Option<&AxTree>,
    f: impl FnOnce() -> R,
) -> (R, Option<ExecError>) {
    let tree = tree.map(|t| Rc::new(t.clone()));
    let pid_before = EXPECTED_PID.with(|c| c.replace(pid));
    let tree_before = GATED_TREE.with(|c| c.replace(tree));
    let failure_before = FAILURE.with(|c| c.take());
    DEPTH.with(|c| c.set(c.get() + 1));
    let out = f();
    DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    EXPECTED_PID.with(|c| c.set(pid_before));
    GATED_TREE.with(|c| *c.borrow_mut() = tree_before);
    let failure = FAILURE.with(|c| c.replace(failure_before));
    (out, failure)
}

/// Reports why the current delivery failed, more precisely than the
/// `ActError` the sink returns. Outside a delivery it is dropped, so it
/// can never be taken for a later delivery's reason.
pub fn report(e: ExecError) {
    if DEPTH.with(Cell::get) > 0 {
        FAILURE.with(|c| *c.borrow_mut() = Some(e));
    }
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
