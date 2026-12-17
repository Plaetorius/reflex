//! Waking the accessibility tree of web-based apps.
//!
//! Chromium and Electron apps (Slack, Discord, Obsidian, VS Code, the
//! Chrome family) build their accessibility tree only once an assistive
//! client asks for it: until then a window holds little more than an empty
//! web area. For an app that is not known to be native:
//!
//! - on the first full snapshot of a process, before it is read, the
//!   application element is asked to build it: `AXManualAccessibility =
//!   true` (Electron, recent Chromium), once per process;
//! - when a snapshot still comes back sparse ([`sparse`]), once per
//!   process: if the app did not support that attribute,
//!   `AXEnhancedUserInterface = true` (Chromium browsers; it can change how
//!   some apps animate and place windows, hence only as the fallback, and
//!   only after a sparse read). Once a switch is set, the tree is read
//!   again, a few times at most with a short pause, until it is no longer
//!   sparse.
//!
//! Setting the attribute is invisible: no focus change, no window raised,
//! no input posted. It is tried once per process whatever the outcome, and
//! an app that refuses both attributes is left as it is, quietly. A tree
//! read this way is an ordinary snapshot: the same walk, the same limits,
//! secure values never read.

use crate::walk::Cut;
use reflex_types::{AxNode, AxTree};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

/// The Electron (and recent Chromium) switch.
pub(crate) const MANUAL_ACCESSIBILITY: &str = "AXManualAccessibility";
/// The Chromium browser switch, the fallback.
pub(crate) const ENHANCED_INTERFACE: &str = "AXEnhancedUserInterface";

/// A web area with fewer descendants than this is sparse.
pub const SPARSE_WEB_NODES: usize = 3;
/// A window with fewer descendants than this is sparse (its close, minimize
/// and zoom buttons and a title count).
pub const SPARSE_WINDOW_NODES: usize = 8;
/// Reads after the switch is set, at most.
pub const WAKE_REREADS: usize = 4;
/// Pause before each of those reads.
pub const WAKE_PAUSE: Duration = Duration::from_millis(150);

/// What setting a switch on the application element did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetOutcome {
    /// The app took it.
    Set,
    /// The app does not know the attribute.
    Unsupported,
    /// Another error (no answer in time, the app went away).
    Failed,
}

/// Sets a boolean attribute to true on a process's application element.
/// Only that: nothing is focused, raised or typed.
pub(crate) trait WakeSwitch {
    /// Sets `attr` = true on `pid`'s application element.
    fn set_true(&self, pid: i32, attr: &'static str) -> SetOutcome;
}

/// True when `tree` looks like a web-based app that has not built its
/// tree: a web area with fewer than [`SPARSE_WEB_NODES`] descendants, or a
/// window with fewer than [`SPARSE_WINDOW_NODES`].
pub fn sparse(tree: &AxTree) -> bool {
    fn below(n: &AxNode) -> usize {
        n.size() - 1
    }
    let mut web = false;
    tree.root.walk(&mut |n| {
        web |= n.role == "WebArea" && below(n) < SPARSE_WEB_NODES;
    });
    web || tree
        .root
        .children
        .iter()
        .any(|w| w.role == "Window" && below(w) < SPARSE_WINDOW_NODES)
}

/// The processes already asked to build their tree.
#[derive(Debug, Default)]
pub(crate) struct Waker {
    /// What the first-contact `AXManualAccessibility` did, per process.
    contacted: Mutex<HashMap<i32, SetOutcome>>,
    /// Processes whose sparse read was already acted on.
    asked: Mutex<HashSet<i32>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Waker {
    /// Reads a snapshot with `read`, as the module documentation says:
    /// for an app that is not `native`, `AXManualAccessibility` first on
    /// the first contact with `pid`; then, when the tree is [`sparse`] and
    /// that was not yet acted on for `pid`, the fallback if the first was
    /// unsupported, and up to [`WAKE_REREADS`] more reads with `pause`
    /// before each, until the tree is not sparse. Returns the last read. An
    /// error from a later read returns the earlier tree.
    pub(crate) fn read<E>(
        &self,
        pid: i32,
        native: bool,
        switch: &dyn WakeSwitch,
        pause: &dyn Fn(Duration),
        read: &mut dyn FnMut() -> Result<(AxTree, Vec<Cut>), E>,
    ) -> Result<(AxTree, Vec<Cut>), E> {
        if native {
            return read();
        }
        let manual = *lock(&self.contacted)
            .entry(pid)
            .or_insert_with(|| switch.set_true(pid, MANUAL_ACCESSIBILITY));
        let first = read()?;
        if !sparse(&first.0) || !lock(&self.asked).insert(pid) {
            return Ok(first);
        }
        let set = match manual {
            SetOutcome::Unsupported => switch.set_true(pid, ENHANCED_INTERFACE),
            other => other,
        };
        if set != SetOutcome::Set {
            return Ok(first);
        }
        let mut last = first;
        for _ in 0..WAKE_REREADS {
            pause(WAKE_PAUSE);
            match read() {
                Ok(next) => {
                    let done = !sparse(&next.0);
                    last = next;
                    if done {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        Ok(last)
    }
}

/// True for an app known to expose its whole tree without being asked:
/// Apple's own (Safari exposes page content under its web area).
pub fn known_native(bundle_id: &str) -> bool {
    bundle_id.to_ascii_lowercase().starts_with("com.apple.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Switch {
        manual: SetOutcome,
        enhanced: SetOutcome,
        calls: RefCell<Vec<(i32, &'static str)>>,
    }

    impl Switch {
        fn new(manual: SetOutcome, enhanced: SetOutcome) -> Self {
            Switch {
                manual,
                enhanced,
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl WakeSwitch for Switch {
        fn set_true(&self, pid: i32, attr: &'static str) -> SetOutcome {
            self.calls.borrow_mut().push((pid, attr));
            if attr == MANUAL_ACCESSIBILITY {
                self.manual
            } else {
                self.enhanced
            }
        }
    }

    fn node(role: &str, kids: Vec<AxNode>) -> AxNode {
        let mut n = AxNode::new(role);
        n.children = kids;
        n
    }

    /// App > Window > [3 window buttons, Group > WebArea > `content`].
    fn tree(content: Vec<AxNode>) -> AxTree {
        let mut window = vec![node("Button", vec![]); 3];
        window.push(node("Group", vec![node("WebArea", content)]));
        AxTree {
            app: "chat".into(),
            captured_unix_ms: 0,
            partial: false,
            cuts: vec![],
            pid: Some(7),
            frontmost: true,
            window_title: None,
            root: node("Application", vec![node("Window", window)]),
        }
    }

    fn full() -> AxTree {
        let mut secret = AxNode::new("TextField");
        secret.secure = true;
        tree(vec![
            node("Heading", vec![node("StaticText", vec![])]),
            node("Link", vec![node("StaticText", vec![])]),
            secret,
        ])
    }

    /// Reads `trees` in turn (the last one repeats) and counts the reads.
    fn reader(trees: Vec<AxTree>) -> (Cell<usize>, Vec<AxTree>) {
        (Cell::new(0), trees)
    }

    fn run(waker: &Waker, switch: &Switch, native: bool, trees: Vec<AxTree>) -> (AxTree, usize) {
        let (count, trees) = reader(trees);
        let pauses = Cell::new(0);
        let pause = |_d: Duration| pauses.set(pauses.get() + 1);
        let mut read = || -> Result<(AxTree, Vec<Cut>), ()> {
            let i = count.get().min(trees.len() - 1);
            count.set(count.get() + 1);
            Ok((trees[i].clone(), Vec::new()))
        };
        let (t, _) = waker.read(7, native, switch, &pause, &mut read).unwrap();
        assert_eq!(pauses.get(), count.get() - 1, "a pause before each re-read");
        (t, count.get())
    }

    #[test]
    fn a_sparse_tree_sets_the_switch_once_and_is_read_again() {
        assert!(sparse(&tree(vec![])));
        assert!(!sparse(&full()));
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Set, SetOutcome::Set);
        let (t, reads) = run(&waker, &switch, false, vec![tree(vec![]), full()]);
        assert_eq!(t, full());
        assert_eq!(reads, 2);
        assert_eq!(*switch.calls.borrow(), [(7, MANUAL_ACCESSIBILITY)]);
        // The same process again, still sparse: not asked twice.
        let (_, reads) = run(&waker, &switch, false, vec![tree(vec![])]);
        assert_eq!(reads, 1);
        assert_eq!(switch.calls.borrow().len(), 1);
    }

    #[test]
    fn the_rereads_are_bounded() {
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Set, SetOutcome::Set);
        let (t, reads) = run(&waker, &switch, false, vec![tree(vec![])]);
        assert!(sparse(&t));
        assert_eq!(reads, 1 + WAKE_REREADS);
    }

    #[test]
    fn a_full_tree_gets_only_the_first_contact_and_a_native_app_nothing() {
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Set, SetOutcome::Set);
        assert_eq!(run(&waker, &switch, false, vec![full()]).1, 1);
        assert_eq!(run(&waker, &switch, false, vec![full()]).1, 1);
        assert_eq!(*switch.calls.borrow(), [(7, MANUAL_ACCESSIBILITY)]);
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Set, SetOutcome::Set);
        assert_eq!(run(&waker, &switch, true, vec![tree(vec![])]).1, 1);
        assert!(switch.calls.borrow().is_empty());
        assert!(known_native("com.apple.Safari"));
        assert!(!known_native("com.tinyspeck.slackmacgap"));
    }

    #[test]
    fn an_unsupported_switch_falls_back_once_then_is_a_quiet_no_op() {
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Unsupported, SetOutcome::Unsupported);
        let (t, reads) = run(&waker, &switch, false, vec![tree(vec![]), full()]);
        assert_eq!(t, tree(vec![]), "the first read stands");
        assert_eq!(reads, 1);
        assert_eq!(
            *switch.calls.borrow(),
            [(7, MANUAL_ACCESSIBILITY), (7, ENHANCED_INTERFACE)]
        );
        // The fallback is used only when the first is unsupported.
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Failed, SetOutcome::Set);
        assert_eq!(run(&waker, &switch, false, vec![tree(vec![]), full()]).1, 1);
        assert_eq!(*switch.calls.borrow(), [(7, MANUAL_ACCESSIBILITY)]);
        // Chromium: the fallback works and the tree fills.
        let waker = Waker::default();
        let switch = Switch::new(SetOutcome::Unsupported, SetOutcome::Set);
        let (t, _) = run(&waker, &switch, false, vec![tree(vec![]), full()]);
        assert_eq!(t, full());
    }
}
