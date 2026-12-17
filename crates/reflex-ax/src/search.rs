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

use crate::walk::{fill_value, has_rows, node_of, walk_menu, Chain, Element, Focus, Limits};
use reflex_types::{AxNode, Predicate, Selector};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

/// The selectors `p` names through `exists(..)` and `value(..)`, added to
/// `out` once each, or `false` when a part of `p` is one the quick path
/// cannot answer by search.
///
/// `exists(..)` takes any selector without an index: any match proves it.
/// `value(..)` needs no index, and an identifier or a menu role
/// ([`is_menu`]): a snapshot takes the first match in document order, the
/// search the first it meets, which is the same element only when the
/// selector names one element. A menu selector is answered by a read of
/// the menu bar in document order ([`crate::walk::walk_menu`]), which meets
/// the same first match.
pub(crate) fn targets(p: &Predicate, out: &mut Vec<Selector>) -> bool {
    let sel = match p {
        Predicate::Exists(sel) => match sel.index.is_none() && !sel.is_empty() {
            true => sel,
            false => return false,
        },
        Predicate::Value { target, .. } => {
            match target.index.is_none() && (target.identifier.is_some() || is_menu(target)) {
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

/// True when `sel` names a menu item or a menu bar item (by role), without
/// an index: such an element is looked for in the menu bar only
/// ([`crate::walk::walk_menu`]), never by [`search`], which skips it.
pub(crate) fn is_menu(sel: &Selector) -> bool {
    sel.index.is_none()
        && sel.role.as_deref().is_some_and(|r| {
            let r = r.strip_prefix("AX").unwrap_or(r);
            r.eq_ignore_ascii_case("MenuItem") || r.eq_ignore_ascii_case("MenuBarItem")
        })
}

/// The first match of each selector in `wanted`, without children: a menu
/// item or menu bar item ([`is_menu`]) from a read of the menu bar in
/// document order ([`walk_menu`], one per selector, each from a fresh
/// `app()` element), every other one from [`search`] under `root`. An
/// error is a failure to read the application element.
pub(crate) fn lookup<E: Element>(
    app: impl Fn() -> E,
    root: &E,
    focus: Focus<'_, E>,
    wanted: &[Selector],
    limits: Limits,
) -> Result<Vec<AxNode>, E::Error> {
    let (menu, rest): (Vec<&Selector>, Vec<&Selector>) = wanted.iter().partition(|s| is_menu(s));
    let mut found = Vec::new();
    for sel in menu {
        let (tree, _, path) = walk_menu(app(), sel, limits)?;
        if let Some(node) = path.as_deref().and_then(|p| tree.at_path(p)) {
            let mut node = node.clone();
            node.children.clear();
            found.push(node);
        }
    }
    if !rest.is_empty() {
        let rest: Vec<Selector> = rest.into_iter().cloned().collect();
        found.extend(search(root, focus, &rest, limits));
    }
    Ok(found)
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
        s.visit(f, usize::MAX, FOCUS, None);
    }
    let top = Chain::new(root, None);
    if let Some(w) = focus.window {
        s.visit(w, 1, WINDOW, Some(Rc::clone(&top)));
    }
    s.visit(root, 0, REST, None);
    while s.left > 0 {
        let Some((el, depth, tier, up)) = s.queues.iter_mut().find_map(|q| q.pop_front()) else {
            break;
        };
        if !s.visit(&el, depth, tier, Some(up)) {
            break;
        }
    }
    s.hits.into_iter().flatten().collect()
}

/// An element to read: itself, its depth, its tier, the path above it.
type Queued<E> = (E, usize, usize, Rc<Chain<E>>);

struct Search<'a, E> {
    wanted: &'a [Selector],
    hits: Vec<Option<AxNode>>,
    /// Wanted selectors with no match yet.
    left: usize,
    focused: Option<&'a E>,
    window: Option<&'a E>,
    /// Elements to read, with their depth and the path to their parent,
    /// by tier.
    queues: [VecDeque<Queued<E>>; TIERS],
    read: usize,
    limits: Limits,
}

impl<E: Element> Search<'_, E> {
    /// Reads `el` (below the path `up`), takes it for every wanted selector
    /// it is the first match of, and queues its children, except one on its
    /// own path ([`Chain`]). False once a limit stops the search or every
    /// wanted element is found.
    fn visit(&mut self, el: &E, depth: usize, tier: usize, up: Option<Rc<Chain<E>>>) -> bool {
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
            // An untitled node may be named by its value (`value_label`):
            // its value is read first when a selector could match it so.
            let by_value = |sel: &Selector| {
                (sel.title.is_some() || sel.title_contains.is_some())
                    && Selector {
                        title: None,
                        title_contains: None,
                        ..sel.clone()
                    }
                    .matches(&node)
            };
            let wanted = (0..self.wanted.len()).filter(|&i| self.hits[i].is_none());
            let needs = wanted
                .clone()
                .any(|i| self.wanted[i].matches(&node) || by_value(&self.wanted[i]));
            if needs {
                // A failed value read leaves `value` unread (`None`).
                fill_value(el, &mut node);
                node.focused = self.focused.is_some_and(|f| f.same(el));
            }
            for i in wanted.collect::<Vec<_>>() {
                if !self.wanted[i].matches(&node) {
                    continue;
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
        let chain = Chain::new(el, up);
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
            if (depth == 0 && self.window.is_some_and(|w| w.same(&c))) || chain.holds(&c) {
                continue;
            }
            self.queues[next].push_back((c, depth + 1, next, Rc::clone(&chain)));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{judge, judge_with, Facts, Truth, NO_RUNNING};
    use crate::fake::{el, reads, register, Fake};
    use crate::locate::{locate, Cuts};
    use crate::walk::{cut_paths, walk, walk_menu};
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
        let found =
            lookup(|| root.clone(), root, focus, &wanted, limits(max_nodes)).expect("root read");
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
            window: None,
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
    fn an_untitled_field_is_found_by_its_value_as_a_snapshot_finds_it() {
        // The app with a Finder-like name field (untitled, value
        // "report.txt") added to the window.
        let mut root = app();
        let field = valued(50, "AXTextField", "report.txt");
        root.children[1].children[1].children.push(field.clone());
        root.windows[0].children[1].children.push(field);
        let root = register(root);
        for p in [
            "exists(role=TextField, title=\"report.txt\")",
            "exists(title~=\"report\")",
        ] {
            assert_eq!(quick(&pred(p), &root, 3000).0, Truth::True, "{p}");
            assert_eq!(full(&pred(p), &root, 3000), Truth::True, "{p}");
        }
        // A secure field is never named by its value (it is never read).
        let mut root = app();
        let secret = Fake {
            subrole: Some("AXSecureTextField"),
            ..valued(50, "AXTextField", "report.txt")
        };
        root.children[1].children[1].children.push(secret.clone());
        root.windows[0].children[1].children.push(secret);
        let root = register(root);
        assert_ne!(
            full(&pred("exists(title=\"report.txt\")"), &root, 3000),
            Truth::True
        );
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

    fn item(id: usize, title: &'static str, value: &'static str) -> Fake {
        Fake {
            title: Some(title),
            value: Some(value),
            ..el(id, "AXMenuItem", vec![])
        }
    }

    fn top(id: usize, title: &'static str, items: Vec<Fake>) -> Fake {
        Fake {
            title: Some(title),
            ..el(id, "AXMenuBarItem", vec![el(id + 1, "AXMenu", items)])
        }
    }

    /// App(0) > [MenuBar(1) > [Apple(10), File(20) > [New(22), Open
    /// Recent(23) > 30 items], View(30) > [Day(32)="0", Week(33)="1",
    /// Year(34) disabled]], Window(2) > Button(3)].
    fn menu_app() -> Fake {
        let mut recent = item(23, "Open Recent", "0");
        recent.children = vec![el(
            24,
            "AXMenu",
            (100..130).map(|i| item(i, "Recent", "0")).collect(),
        )];
        let year = Fake {
            disabled: true,
            ..item(34, "Year", "0")
        };
        let bar = el(
            1,
            "AXMenuBar",
            vec![
                top(10, "Apple", vec![item(12, "About", "0")]),
                top(20, "File", vec![item(22, "New", "0"), recent]),
                top(
                    30,
                    "View",
                    vec![item(32, "Day", "0"), item(33, "Week", "1"), year],
                ),
            ],
        );
        let window = el(2, "AXWindow", vec![el(3, "AXButton", vec![])]);
        let mut root = el(0, "AXApplication", vec![bar, window.clone()]);
        root.windows = vec![window];
        register(root)
    }

    fn tree_of(root: AxNode, cuts: &[crate::walk::Cut]) -> AxTree {
        AxTree {
            app: AppId::from("app"),
            captured_unix_ms: 0,
            partial: !cuts.is_empty(),
            pid: None,
            frontmost: false,
            window_title: None,
            root,
            cuts: cut_paths(cuts),
        }
    }

    #[test]
    fn a_menu_item_is_read_from_the_menu_bar_alone_as_a_snapshot_has_it() {
        let root = menu_app();
        let no_focus = Focus {
            element: None,
            window: None,
        };
        let (full, full_cuts) = walk(root.clone(), no_focus, limits(3000)).expect("walk");
        let full = tree_of(full, &full_cuts);
        for text in [
            "role=MenuItem, id=e33",
            "role=MenuItem, title=Week",
            "role=MenuItem, title=Year",
            "role=MenuItem, title=Recent",
            "role=MenuBarItem, title=View",
            // Missing, and inside the Apple menu (read by title only).
            "role=MenuItem, title=Month",
            "role=MenuItem, title=About",
        ] {
            let sel: Selector = text.parse().expect("selector");
            let before = reads();
            let (node, cuts, path) = walk_menu(root.clone(), &sel, limits(3000)).expect("menu");
            let read = reads() - before;
            if sel.identifier.is_some() {
                // Level by level: the 30 items of the earlier submenu are
                // not read.
                assert_eq!(read, 13, "{text}");
            }
            let tree = tree_of(node, &cuts);
            assert!(tree.partial, "{text}");
            assert_eq!(path, full.root.find_path(&sel), "{text}");
            let Some(path) = path else { continue };
            assert_eq!(tree.root.find_path(&sel).as_ref(), Some(&path), "{text}");
            // The same node: identity, enabled state, check mark.
            let (a, b) = (
                tree.root.at_path(&path).unwrap(),
                full.root.at_path(&path).unwrap(),
            );
            assert_eq!(
                (&a.role, &a.title, &a.identifier, a.enabled, &a.value),
                (&b.role, &b.title, &b.identifier, b.enabled, &b.value),
                "{text}"
            );
            // The path locates the same live element as a snapshot's.
            let el = locate(root.clone(), &tree.root, Cuts::of(&tree), &path, 3000)
                .unwrap_or_else(|r| panic!("{text}: {r:?}"));
            let el2 = locate(root.clone(), &full.root, Cuts::of(&full), &path, 3000).unwrap();
            assert_eq!(el.id, el2.id, "{text}");
        }
    }

    #[test]
    fn menu_predicates_give_the_full_evaluation_answer() {
        let root = menu_app();
        let no_focus = || Focus {
            element: None,
            window: None,
        };
        let (full, cuts) = walk(root.clone(), no_focus(), limits(3000)).expect("walk");
        let full = tree_of(full, &cuts);
        let quick = |p: &Predicate| {
            let mut wanted = Vec::new();
            assert!(targets(p, &mut wanted), "{p}");
            let found = lookup(|| root.clone(), &root, no_focus(), &wanted, limits(3000)).unwrap();
            let mut tree = tree_of(AxNode::new("Application"), &[]);
            tree.partial = true;
            tree.cuts = vec![Vec::new()];
            tree.root.children = found;
            let facts = Facts {
                frontmost_read: false,
                title_read: false,
                focus_read: false,
                running: &NO_RUNNING,
                window: None,
            };
            judge_with(p, &tree, facts)
        };
        for (text, decided) in [
            ("exists(role=MenuItem, title=Week)", true),
            ("value(role=MenuItem, title=Week) == \"1\"", true),
            ("value(role=MenuItem, title=Day) == \"1\"", true),
            ("value(role=MenuItem, id=e34) == \"0\"", true),
            ("!exists(role=MenuItem, title=Year)", true),
            ("exists(role=MenuItem, title=Week) && exists(id=e3)", true),
            // Missing: unknown here, so the checker takes a snapshot.
            ("exists(role=MenuItem, title=Month)", false),
        ] {
            let p = pred(text);
            let (q, f) = (quick(&p), judge(&p, &full));
            if decided {
                assert_eq!(q, f, "{text}");
            } else {
                assert_eq!(q, Truth::Unknown, "{text}");
            }
        }
    }

    #[test]
    fn the_search_reads_an_element_listed_below_itself_once() {
        let mut root = app();
        let copy = root.clone();
        // The application as its own first child, as Calendar's is.
        root.children.insert(0, copy);
        let root = register(root);
        // Not found: everything readable is read, each element once.
        let (t, read) = quick(&pred("exists(id=e999)"), &root, 3000);
        assert_eq!(t, Truth::Unknown);
        assert_eq!(read, 1 + 1 + 1 + 1 + 3 + 2 + 1 + 6, "{read}");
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
