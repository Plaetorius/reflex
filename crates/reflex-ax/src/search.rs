//! A targeted search: finds the few elements a predicate names without
//! reading the whole tree.
//!
//! A snapshot reads everything up to its limits; a check such as
//! `value(role=RadioButton, id=week-button) == "1"` needs one element. The
//! search reads in the order where such elements usually are and stops as
//! soon as every wanted element is found:
//!
//! 1. the focused element;
//! 2. the contents of toolbars (as soon as one is met);
//! 3. the focused window, breadth first;
//! 4. the app's other children and windows, breadth first;
//! 5. the rows of tables, lists, outlines and grids (at most `max_rows` of
//!    each, as in a snapshot).
//!
//! The menu bar is not searched: it is the largest part of many apps (one
//! node per menu item) and holds no controls with identifiers that checks
//! name. A wanted element not found is not known to be absent; the caller
//! then reads a snapshot.
//!
//! Each element costs one batched read of its attributes; a value is read
//! only for a match, and never for a secure element.

use crate::walk::{fill_value, has_rows, node_of, Element, Focus, Limits};
use reflex_types::{AxNode, Predicate, Selector};
use std::collections::VecDeque;
use std::time::Instant;

/// The selectors `p` names through `exists(..)` and `value(..)`, added to
/// `out` once each, or `false` when a part of `p` is one the quick path
/// cannot answer by search.
///
/// `exists(..)` takes any selector without an index: any match proves it.
/// `value(..)` needs an identifier and no index: a snapshot takes the first
/// match in document order, the search the first it meets, which is the
/// same element only when the selector names one element.
pub(crate) fn targets(p: &Predicate, out: &mut Vec<Selector>) -> bool {
    let sel = match p {
        Predicate::Exists(sel) => match sel.index.is_none() && !sel.is_empty() {
            true => sel,
            false => return false,
        },
        Predicate::Value { target, .. } => {
            match target.index.is_none() && target.identifier.is_some() {
                true => target,
                false => return false,
            }
        }
        Predicate::All(ps) | Predicate::Any(ps) => return ps.iter().all(|p| targets(p, out)),
        Predicate::Not(inner) => return targets(inner, out),
        _ => return true,
    };
    if !out.contains(sel) {
        out.push(sel.clone());
    }
    true
}

/// The order of reading, lowest first.
const FOCUS: usize = 0;
const TOOLBAR: usize = 1;
const WINDOW: usize = 2;
const REST: usize = 3;
const ROWS: usize = 4;
const TIERS: usize = 5;

/// Searches the tree under `root` (an application element) for a match of
/// each selector in `wanted`, within `limits`, and returns the matches
/// met: at most one per selector, each read in full (its value too, unless
/// secure) and without children. A match whose own read failed in part is
/// not taken. A failure to read the root ends the search with nothing
/// found.
pub(crate) fn search<E: Element>(
    root: &E,
    focus: Focus<'_, E>,
    wanted: &[Selector],
    limits: Limits,
) -> Vec<AxNode> {
    let mut s = Search {
        wanted,
        hits: vec![None; wanted.len()],
        left: wanted.len(),
        focused: focus.element,
        window: focus.window,
        queues: std::array::from_fn(|_| VecDeque::new()),
        read: 0,
        limits,
    };
    if let Some(f) = focus.element {
        // Its subtree is reached through the window.
        s.visit(f, usize::MAX, FOCUS);
    }
    if let Some(w) = focus.window {
        s.visit(w, 1, WINDOW);
    }
    s.visit(root, 0, REST);
    while s.left > 0 {
        let Some((el, depth, tier)) = s.queues.iter_mut().find_map(|q| q.pop_front()) else {
            break;
        };
        if !s.visit(&el, depth, tier) {
            break;
        }
    }
    s.hits.into_iter().flatten().collect()
}

struct Search<'a, E> {
    wanted: &'a [Selector],
    hits: Vec<Option<AxNode>>,
    /// Wanted selectors with no match yet.
    left: usize,
    focused: Option<&'a E>,
    window: Option<&'a E>,
    /// Elements to read, with their depth, by tier.
    queues: [VecDeque<(E, usize, usize)>; TIERS],
    read: usize,
    limits: Limits,
}

impl<E: Element> Search<'_, E> {
    /// Reads `el`, takes it for every wanted selector it is the first match
    /// of, and queues its children. False once a limit stops the search or
    /// every wanted element is found.
    fn visit(&mut self, el: &E, depth: usize, tier: usize) -> bool {
        if self.left == 0 {
            return false;
        }
        if self.read >= self.limits.max_nodes || Instant::now() >= self.limits.deadline {
            return false;
        }
        self.read += 1;
        let Ok(read) = el.read() else {
            return true;
        };
        let mut node = node_of(&read);
        // A match is taken only from a complete read: a failed attribute
        // could hide a mismatch or a secure field.
        if read.failed.is_empty() {
            let mut valued = false;
            for i in 0..self.wanted.len() {
                if self.hits[i].is_some() || !self.wanted[i].matches(&node) {
                    continue;
                }
                if !valued {
                    // A failed value read leaves `value` unread (`None`).
                    fill_value(el, &mut node);
                    node.focused = self.focused.is_some_and(|f| f.same(el));
                    valued = true;
                }
                self.hits[i] = Some(node.clone());
                self.left -= 1;
            }
            if self.left == 0 {
                return false;
            }
        }
        if tier == FOCUS || node.role == "MenuBar" || depth >= self.limits.max_depth {
            return true;
        }
        let Ok(mut children) = read.children else {
            return true;
        };
        if depth == 0 {
            // Every window, even one the app leaves out of its children.
            if let Ok(windows) = el.windows() {
                for w in windows {
                    if !children.iter().any(|c| c.same(&w)) {
                        children.push(w);
                    }
                }
            }
        }
        let rows = has_rows(&node.role);
        let next = if rows {
            ROWS
        } else if node.role == "Toolbar" && tier < REST {
            TOOLBAR
        } else {
            tier
        };
        for (i, c) in children.into_iter().enumerate() {
            if rows && i >= self.limits.max_rows {
                break;
            }
            // The focused window was read first, with its own tier.
            if depth == 0 && self.window.is_some_and(|w| w.same(&c)) {
                continue;
            }
            self.queues[next].push_back((c, depth + 1, next));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{judge, judge_with, Facts, Truth, NO_RUNNING};
    use crate::fake::{el, reads, register, Fake};
    use crate::walk::{cut_paths, walk};
    use reflex_types::{AppId, AxTree};
    use std::time::Duration;

    fn limits(max_nodes: usize) -> Limits {
        Limits {
            max_depth: 40,
            max_nodes,
            max_rows: 3,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    fn valued(id: usize, role: &'static str, value: &'static str) -> Fake {
        Fake {
            value: Some(value),
            ..el(id, role, vec![])
        }
    }

    /// App(0) > [MenuBar(1) > 40 items, Window(2) > [Table(3) > 10 rows
    /// with a cell each, Group(4) > Button(5), Toolbar(6) > [Radio(7)="1",
    /// Radio(8)="0"]]], focus on Button(5).
    fn app() -> Fake {
        let items = (100..140).map(|i| el(i, "AXMenuBarItem", vec![])).collect();
        let rows = (200..210)
            .map(|i| el(i, "AXRow", vec![valued(i + 100, "AXCell", "x")]))
            .collect();
        let toolbar = el(
            6,
            "AXToolbar",
            vec![
                valued(7, "AXRadioButton", "1"),
                valued(8, "AXRadioButton", "0"),
            ],
        );
        let window = el(
            2,
            "AXWindow",
            vec![
                el(3, "AXTable", rows),
                el(4, "AXGroup", vec![el(5, "AXButton", vec![])]),
                toolbar,
            ],
        );
        let mut root = el(
            0,
            "AXApplication",
            vec![el(1, "AXMenuBar", items), window.clone()],
        );
        root.windows = vec![window];
        register(root)
    }

    fn find(root: &Fake, id: usize) -> Fake {
        fn go(n: &Fake, id: usize) -> Option<Fake> {
            if n.id == id {
                return Some(n.clone());
            }
            n.children.iter().find_map(|c| go(c, id))
        }
        go(root, id).expect("element in the tree")
    }

    /// The quick verdict: a partial tree holding the matches found.
    fn quick(p: &Predicate, root: &Fake, max_nodes: usize) -> (Truth, usize) {
        let mut wanted = Vec::new();
        assert!(targets(p, &mut wanted));
        let (f, w) = (find(root, 5), find(root, 2));
        let focus = Focus {
            element: Some(&f),
            window: Some(&w),
        };
        let before = reads();
        let found = search(root, focus, &wanted, limits(max_nodes));
        let mut top = AxNode::new("Application");
        top.children = found;
        let tree = AxTree {
            app: AppId::from("app"),
            captured_unix_ms: 0,
            partial: true,
            pid: None,
            frontmost: false,
            window_title: None,
            root: top,
            cuts: vec![Vec::new()],
        };
        let facts = Facts {
            frontmost_read: false,
            title_read: false,
            focus_read: false,
            running: &NO_RUNNING,
        };
        (judge_with(p, &tree, facts), reads() - before)
    }

    /// The verdict on a full walk of the same tree.
    fn full(p: &Predicate, root: &Fake, max_nodes: usize) -> Truth {
        let (f, w) = (find(root, 5), find(root, 2));
        let focus = Focus {
            element: Some(&f),
            window: Some(&w),
        };
        let (node, cuts) = walk(root.clone(), focus, limits(max_nodes)).expect("root read");
        let tree = AxTree {
            app: AppId::from("app"),
            captured_unix_ms: 0,
            partial: !cuts.is_empty(),
            pid: None,
            frontmost: false,
            window_title: None,
            root: node,
            cuts: cut_paths(&cuts),
        };
        judge(p, &tree)
    }

    fn pred(text: &str) -> Predicate {
        text.parse().expect("predicate")
    }

    #[test]
    fn the_search_stops_once_every_wanted_element_is_found() {
        let root = app();
        let (t, read) = quick(&pred("value(id=e7) == \"1\""), &root, 3000);
        assert_eq!(t, Truth::True);
        // Focus, window, app, then the window's three children and the
        // toolbar's first: no menu item, no row.
        assert_eq!(read, 7, "{read}");
        let (t, read) = quick(&pred("exists(id=e7) && value(id=e8) == \"1\""), &root, 3000);
        assert_eq!(t, Truth::False);
        assert_eq!(read, 8);
    }

    #[test]
    fn the_menu_bar_is_not_searched_and_rows_come_last() {
        let root = app();
        // A menu item is never found: unknown, so the caller snapshots.
        let (t, read) = quick(&pred("exists(id=e100)"), &root, 3000);
        assert_eq!(t, Truth::Unknown);
        // Focus, window, app, menu bar (its items left), the window's
        // three children, two radios, one button, then three rows of ten
        // with their cells.
        assert_eq!(read, 1 + 1 + 1 + 1 + 3 + 2 + 1 + 6, "{read}");
        // A row's cell is found after the toolbar and the group.
        let (t, _) = quick(&pred("value(id=e300) == \"x\""), &root, 3000);
        assert_eq!(t, Truth::True);
    }

    #[test]
    fn a_found_value_gives_the_full_evaluation_answer() {
        let root = app();
        let cases = [
            "value(role=RadioButton, id=e7) == \"1\"",
            "value(role=RadioButton, id=e8) == \"1\"",
            "!(value(id=e8) == \"1\")",
            "exists(role=RadioButton, id=e7)",
            "exists(role=Button)",
            "exists(id=e7) && value(id=e8) == \"0\"",
            "exists(id=e999) || value(id=e7) == \"1\"",
            "exists(id=e999)",
            "!exists(id=e999)",
            "value(id=e301) == \"x\"",
            "exists(id=e100)",
        ];
        for max_nodes in [3000, 20, 8] {
            for text in cases {
                let p = pred(text);
                let (q, _) = quick(&p, &root, max_nodes);
                let f = full(&p, &root, 3000);
                // Decided means the same answer as the whole tree; unknown
                // sends the caller to a snapshot.
                assert!(
                    q == Truth::Unknown || q == f,
                    "{text} at {max_nodes}: quick {q:?}, full {f:?}"
                );
            }
        }
        // With room to search, the named elements are found.
        for text in &cases[..7] {
            let p = pred(text);
            assert_eq!(quick(&p, &root, 3000).0, full(&p, &root, 3000), "{text}");
        }
    }

    #[test]
    fn a_secure_match_or_a_failed_read_decides_nothing() {
        let mut root = app();
        let secure = Fake {
            subrole: Some("AXSecureTextField"),
            value: Some("hidden"),
            ..el(9, "AXTextField", vec![])
        };
        root.windows[0].children.push(secure);
        root.windows[0].children[2].children[0].fail_attr = true;
        root.children[1] = root.windows[0].clone();
        let root = register(root);
        assert_eq!(
            quick(&pred("value(id=e9) == \"\""), &root, 3000).0,
            Truth::Unknown
        );
        assert_eq!(quick(&pred("exists(id=e9)"), &root, 3000).0, Truth::True);
        assert_eq!(
            quick(&pred("value(id=e7) == \"1\""), &root, 3000).0,
            Truth::Unknown
        );
    }

    #[test]
    fn only_named_elements_are_targets() {
        let mut out = Vec::new();
        assert!(targets(
            &pred("value(id=a) == \"1\" && exists(role=Button)"),
            &mut out
        ));
        assert_eq!(out.len(), 2);
        assert!(!targets(
            &pred("value(role=Button) == \"1\""),
            &mut Vec::new()
        ));
        assert!(!targets(
            &pred("exists(role=Button, index=1)"),
            &mut Vec::new()
        ));
    }
}
