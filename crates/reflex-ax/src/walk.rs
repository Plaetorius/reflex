//! The tree walk, independent of the platform.
//!
//! A platform supplies an [`Element`] (on macOS, an `AXUIElement`); this
//! module turns a root element into an [`AxNode`] tree, applies the limits,
//! never asks a secure element for its value, and records every place where
//! the tree is incomplete as a [`Cut`]. A snapshot with any cut is partial.

use reflex_types::AxNode;
use std::fmt;
use std::time::Instant;

/// What one read of an element returned. Attributes the element does not
/// have, or has no value for, are `None`; attributes whose read failed for
/// another reason are named in `failed`.
#[derive(Debug)]
pub(crate) struct Read<E> {
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub identifier: Option<String>,
    pub enabled: Option<bool>,
    pub selected: Option<bool>,
    /// Children in document order, or the error that kept them unread.
    pub children: Result<Vec<E>, String>,
    /// Attributes whose read failed with a real error (a timeout, an
    /// invalid element), as `name: error`.
    pub failed: Vec<String>,
}

/// One element of a platform's accessibility tree.
pub(crate) trait Element: Sized {
    /// Why a whole element could not be read.
    type Error: fmt::Display;

    /// Reads every attribute except the value.
    fn read(&self) -> Result<Read<Self>, Self::Error>;

    /// The element's value as text, `Ok(None)` when it has none. Never
    /// called for a secure element.
    fn value(&self, role: &str) -> Result<Option<String>, Self::Error>;

    /// The windows of an application element, which may hold windows its
    /// children leave out.
    fn windows(&self) -> Result<Vec<Self>, Self::Error>;

    /// True when both handles name the same element.
    fn same(&self, other: &Self) -> bool;
}

/// Why part of a tree is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutReason {
    /// The node limit was reached: some children of the node were not read.
    NodeLimit,
    /// The node is at the depth limit and has children that were not read.
    DepthLimit,
    /// The time budget ran out: some children of the node were not read.
    TimeLimit,
    /// A read failed: an attribute of the node (or its value), its list of
    /// children, or one of its children, which is left out.
    ReadFailed(String),
}

impl fmt::Display for CutReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CutReason::NodeLimit => f.write_str("node limit reached"),
            CutReason::DepthLimit => f.write_str("depth limit reached"),
            CutReason::TimeLimit => f.write_str("time budget ran out"),
            CutReason::ReadFailed(e) => write!(f, "read failed: {e}"),
        }
    }
}

/// One place where a tree is incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    /// Path of the affected node in the returned tree, usable with
    /// [`AxNode::at_path`]: the node whose children are missing in part, or
    /// whose own attributes could not all be read. Empty for the root.
    pub path: Vec<usize>,
    /// What happened there.
    pub reason: CutReason,
}

/// Bounds of one walk.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub deadline: Instant,
}

/// True when the child at `index` of a node with role `parent_role` is read
/// for its title only. The first menu of a menu bar is the Apple menu: it
/// belongs to the system and lists other apps and recent documents. This is
/// a deliberate exclusion, not a cut.
fn is_title_only(parent_role: &str, index: usize) -> bool {
    parent_role == "MenuBar" && index == 0
}

/// Drops the platform prefix: `AXTextField` becomes `TextField`.
pub(crate) fn normalize(role: &str) -> String {
    role.strip_prefix("AX").unwrap_or(role).to_owned()
}

/// The node for one read, without children, value or focus.
pub(crate) fn node_of<E>(read: &Read<E>) -> AxNode {
    let raw_role = read.role.clone().unwrap_or_else(|| "AXUnknown".into());
    let secure =
        raw_role == "AXSecureTextField" || read.subrole.as_deref() == Some("AXSecureTextField");
    let role = if raw_role == "AXSecureTextField" {
        "TextField".to_owned()
    } else {
        normalize(&raw_role)
    };
    let mut node = AxNode::new(&role);
    node.subrole = match (secure, &read.subrole) {
        (true, None) => Some("SecureTextField".to_owned()),
        (_, s) => s.as_deref().map(normalize),
    };
    node.description = read.description.clone();
    // Title falls back to the description (the accessibility label): many
    // controls, image buttons for instance, have no AXTitle.
    node.title = read.title.clone().or_else(|| read.description.clone());
    node.identifier = read.identifier.clone();
    node.enabled = read.enabled.unwrap_or(true);
    node.selected = read.selected.unwrap_or(false);
    node.secure = secure;
    node
}

/// Reads the value of a node that is not secure into it. A secure node's
/// value is never requested. Returns the error text of a failed read.
pub(crate) fn fill_value<E: Element>(el: &E, node: &mut AxNode) -> Option<String> {
    if node.secure {
        return None;
    }
    match el.value(&node.role) {
        Ok(v) => {
            node.value = v;
            None
        }
        Err(e) => Some(format!("AXValue: {e}")),
    }
}

/// Walks the tree under `root`. `focused` marks the focused element.
///
/// Returns the tree and every cut, or the error of reading the root itself.
pub(crate) fn walk<E: Element>(
    root: &E,
    focused: Option<&E>,
    limits: Limits,
) -> Result<(AxNode, Vec<Cut>), E::Error> {
    let mut w = Walker {
        focused,
        left: limits.max_nodes,
        limits,
        cuts: Vec::new(),
    };
    let mut path = Vec::new();
    let node = w.node(root, 0, false, &mut path)?;
    Ok((node, w.cuts))
}

struct Walker<'a, E> {
    focused: Option<&'a E>,
    left: usize,
    limits: Limits,
    cuts: Vec<Cut>,
}

impl<E: Element> Walker<'_, E> {
    fn cut(&mut self, path: &[usize], reason: CutReason) {
        self.cuts.push(Cut {
            path: path.to_vec(),
            reason,
        });
    }

    fn node(
        &mut self,
        el: &E,
        depth: usize,
        title_only: bool,
        path: &mut Vec<usize>,
    ) -> Result<AxNode, E::Error> {
        self.left = self.left.saturating_sub(1);
        let read = el.read()?;
        let mut node = node_of(&read);
        node.focused = self.focused.is_some_and(|f| f.same(el));
        for failed in &read.failed {
            self.cut(path, CutReason::ReadFailed(failed.clone()));
        }
        if title_only {
            return Ok(node);
        }
        if let Some(e) = fill_value(el, &mut node) {
            self.cut(path, CutReason::ReadFailed(e));
        }

        let mut children = match read.children {
            Ok(c) => c,
            Err(e) => {
                self.cut(path, CutReason::ReadFailed(format!("AXChildren: {e}")));
                Vec::new()
            }
        };
        if depth == 0 {
            // Every window, dialogs and alerts included, even one an app
            // leaves out of its children.
            match el.windows() {
                Ok(windows) => {
                    for w in windows {
                        if !children.iter().any(|c| c.same(&w)) {
                            children.push(w);
                        }
                    }
                }
                Err(e) => self.cut(path, CutReason::ReadFailed(format!("AXWindows: {e}"))),
            }
        }
        if children.is_empty() {
            return Ok(node);
        }
        if depth >= self.limits.max_depth {
            self.cut(path, CutReason::DepthLimit);
            return Ok(node);
        }
        for (i, child) in children.iter().enumerate() {
            if self.left == 0 {
                self.cut(path, CutReason::NodeLimit);
                break;
            }
            if Instant::now() >= self.limits.deadline {
                self.cut(path, CutReason::TimeLimit);
                break;
            }
            path.push(node.children.len());
            let read = self.node(child, depth + 1, is_title_only(&node.role, i), path);
            path.pop();
            match read {
                Ok(n) => node.children.push(n),
                // The child is left out and the parent is marked.
                Err(e) => self.cut(path, CutReason::ReadFailed(format!("child {i}: {e}"))),
            }
        }
        Ok(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    /// A fake element: a tree in memory with injectable failures.
    #[derive(Clone, Default)]
    struct Fake {
        id: usize,
        role: &'static str,
        subrole: Option<&'static str>,
        title: Option<&'static str>,
        value: Option<&'static str>,
        children: Vec<Fake>,
        windows: Vec<Fake>,
        fail_read: bool,
        fail_children: bool,
        fail_attr: bool,
        fail_value: bool,
        fail_windows: bool,
        value_reads: Rc<Cell<usize>>,
    }

    impl Element for Fake {
        type Error = &'static str;

        fn read(&self) -> Result<Read<Self>, Self::Error> {
            if self.fail_read {
                return Err("timed out");
            }
            Ok(Read {
                role: Some(self.role.to_owned()),
                subrole: self.subrole.map(str::to_owned),
                title: self.title.map(str::to_owned),
                description: None,
                identifier: Some(format!("e{}", self.id)),
                enabled: None,
                selected: None,
                children: if self.fail_children {
                    Err("timed out".into())
                } else {
                    Ok(self.children.clone())
                },
                failed: if self.fail_attr {
                    vec!["AXTitle: timed out".into()]
                } else {
                    Vec::new()
                },
            })
        }

        fn value(&self, _role: &str) -> Result<Option<String>, Self::Error> {
            self.value_reads.set(self.value_reads.get() + 1);
            assert_ne!(
                self.subrole,
                Some("AXSecureTextField"),
                "the value of a secure element was requested"
            );
            assert_ne!(self.role, "AXSecureTextField");
            if self.fail_value {
                return Err("timed out");
            }
            Ok(self.value.map(str::to_owned))
        }

        fn windows(&self) -> Result<Vec<Self>, Self::Error> {
            if self.fail_windows {
                Err("timed out")
            } else {
                Ok(self.windows.clone())
            }
        }

        fn same(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    fn el(id: usize, role: &'static str, children: Vec<Fake>) -> Fake {
        Fake {
            id,
            role,
            children,
            ..Default::default()
        }
    }

    /// App(0) > Window(1) > [Button(2), Group(3) > [Button(4), Button(5)]],
    /// and a MenuBar(6) > [Apple(7) > Menu(8), File(9)].
    fn app() -> Fake {
        let group = el(
            3,
            "AXGroup",
            vec![el(4, "AXButton", vec![]), el(5, "AXButton", vec![])],
        );
        let window = el(1, "AXWindow", vec![el(2, "AXButton", vec![]), group]);
        let apple = el(7, "AXMenuBarItem", vec![el(8, "AXMenu", vec![])]);
        let menu_bar = el(6, "AXMenuBar", vec![apple, el(9, "AXMenuBarItem", vec![])]);
        let mut root = el(0, "AXApplication", vec![window.clone(), menu_bar]);
        root.windows = vec![window];
        root
    }

    fn limits(max_depth: usize, max_nodes: usize) -> Limits {
        Limits {
            max_depth,
            max_nodes,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    fn ids(n: &AxNode) -> Vec<String> {
        let mut out = Vec::new();
        n.walk(&mut |n| out.extend(n.identifier.clone()));
        out
    }

    #[test]
    fn a_complete_walk_has_no_cut_and_prunes_only_the_apple_menu() {
        let (tree, cuts) = walk(&app(), None, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty(), "{cuts:?}");
        // The window listed in both children and windows appears once; the
        // Apple menu (7) keeps its title but not its menu (8).
        assert_eq!(
            ids(&tree),
            ["e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7", "e9"]
        );
        assert_eq!(tree.children[0].role, "Window");
    }

    #[test]
    fn a_window_missing_from_the_children_is_added() {
        let mut root = app();
        let dialog = Fake {
            subrole: Some("AXDialog"),
            ..el(10, "AXWindow", vec![el(11, "AXStaticText", vec![])])
        };
        root.windows.push(dialog);
        let (tree, cuts) = walk(&root, None, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty());
        let dialog = tree.children.last().unwrap();
        assert_eq!(dialog.subrole.as_deref(), Some("Dialog"));
        assert_eq!(dialog.children[0].role, "StaticText");
    }

    #[test]
    fn the_node_limit_cuts_where_it_is_reached() {
        let (tree, cuts) = walk(&app(), None, limits(40, 4)).unwrap();
        assert_eq!(tree.size(), 4);
        // Root, window, button 2, group 3 read; the group's children and
        // the menu bar are not. The window lost none of its own children.
        assert_eq!(
            cuts,
            [
                Cut {
                    path: vec![0, 1],
                    reason: CutReason::NodeLimit
                },
                Cut {
                    path: vec![],
                    reason: CutReason::NodeLimit
                },
            ]
        );
        assert_eq!(
            tree.at_path(&[0, 1]).unwrap().identifier.as_deref(),
            Some("e3")
        );
    }

    #[test]
    fn the_depth_limit_cuts_nodes_that_have_children() {
        let (tree, cuts) = walk(&app(), None, limits(1, 1000)).unwrap();
        assert_eq!(ids(&tree), ["e0", "e1", "e6"]);
        assert_eq!(
            cuts,
            [
                Cut {
                    path: vec![0],
                    reason: CutReason::DepthLimit
                },
                Cut {
                    path: vec![1],
                    reason: CutReason::DepthLimit
                },
            ]
        );
        // A leaf at the limit is not a cut.
        let (_, cuts) = walk(
            &el(0, "AXApplication", vec![el(1, "AXButton", vec![])]),
            None,
            limits(1, 10),
        )
        .unwrap();
        assert!(cuts.is_empty());
    }

    #[test]
    fn a_spent_time_budget_cuts_at_the_root() {
        let spent = Limits {
            deadline: Instant::now(),
            ..limits(40, 1000)
        };
        let (tree, cuts) = walk(&app(), None, spent).unwrap();
        assert!(tree.children.is_empty());
        assert_eq!(
            cuts,
            [Cut {
                path: vec![],
                reason: CutReason::TimeLimit
            }]
        );
    }

    #[test]
    fn failed_reads_are_cuts() {
        // A child that cannot be read is left out and its parent marked.
        let mut root = app();
        root.children[0].children[1].children[0].fail_read = true;
        let (tree, cuts) = walk(&root, None, limits(40, 1000)).unwrap();
        assert_eq!(tree.at_path(&[0, 1]).unwrap().children.len(), 1);
        assert_eq!(cuts.len(), 1);
        assert_eq!(cuts[0].path, [0, 1]);
        assert!(matches!(&cuts[0].reason, CutReason::ReadFailed(e) if e.contains("child 0")));

        // A list of children, an attribute, a value, the window list.
        for (set, path, word) in [
            (
                (|f: &mut Fake| f.fail_children = true) as fn(&mut Fake),
                vec![0, 1],
                "AXChildren",
            ),
            (|f: &mut Fake| f.fail_attr = true, vec![0, 1], "AXTitle"),
            (|f: &mut Fake| f.fail_value = true, vec![0, 1], "AXValue"),
        ] {
            let mut root = app();
            set(&mut root.children[0].children[1]);
            let (_, cuts) = walk(&root, None, limits(40, 1000)).unwrap();
            assert_eq!(cuts.len(), 1, "{word}: {cuts:?}");
            assert_eq!(cuts[0].path, path);
            assert!(matches!(&cuts[0].reason, CutReason::ReadFailed(e) if e.contains(word)));
        }
        let mut root = app();
        root.fail_windows = true;
        let (_, cuts) = walk(&root, None, limits(40, 1000)).unwrap();
        assert!(
            matches!(&cuts[..], [Cut { path, reason: CutReason::ReadFailed(e) }] if path.is_empty() && e.contains("AXWindows"))
        );

        // The root itself failing is an error, not a partial tree.
        let mut root = app();
        root.fail_read = true;
        assert!(walk(&root, None, limits(40, 1000)).is_err());
    }

    #[test]
    fn a_secure_value_is_never_requested() {
        let reads = Rc::new(Cell::new(0));
        let secure = Fake {
            subrole: Some("AXSecureTextField"),
            value: Some("hunter2"),
            value_reads: reads.clone(),
            ..el(2, "AXTextField", vec![])
        };
        let secure_role = Fake {
            value: Some("hunter2"),
            value_reads: reads.clone(),
            ..el(3, "AXSecureTextField", vec![])
        };
        let plain = Fake {
            value: Some("jack"),
            value_reads: reads.clone(),
            ..el(4, "AXTextField", vec![])
        };
        let root = el(
            0,
            "AXApplication",
            vec![el(1, "AXWindow", vec![secure, secure_role, plain])],
        );
        let (tree, cuts) = walk(&root, None, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty());
        // Of the three fields only the plain one was asked for its value;
        // the fake panics if a secure one is.
        assert_eq!(reads.get(), 1);
        let w = &tree.children[0];
        assert!(w.children[0].secure && w.children[0].value.is_none());
        assert!(w.children[1].secure && w.children[1].value.is_none());
        assert_eq!(w.children[1].role, "TextField");
        assert_eq!(w.children[2].value.as_deref(), Some("jack"));
    }

    #[test]
    fn the_focused_element_is_marked() {
        let root = app();
        let focused = root.children[0].children[0].clone();
        let (tree, _) = walk(&root, Some(&focused), limits(40, 1000)).unwrap();
        assert_eq!(
            tree.focused_node().unwrap().identifier.as_deref(),
            Some("e2")
        );
    }
}
