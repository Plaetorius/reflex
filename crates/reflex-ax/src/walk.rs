//! The tree walk, independent of the platform.
//!
//! A platform supplies an [`Element`] (on macOS, an `AXUIElement`); this
//! module turns a root element into an [`AxNode`] tree, applies the limits,
//! never asks a secure element for its value, and records every place where
//! the tree is incomplete as a [`Cut`]. A snapshot with any cut is partial.

use reflex_types::{AxNode, NodeFrame, Selector};
use std::fmt;
use std::rc::Rc;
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
    /// `AXPosition` and `AXSize`, when both were read. A failed read of
    /// either is not in `failed`: a frame decides nothing about safety or
    /// completeness, so its absence is never a cut.
    pub frame: Option<NodeFrame>,
    /// Children in document order, or the error that kept them unread.
    pub children: Result<Vec<E>, String>,
    /// Attributes whose read failed with a real error (a timeout, an
    /// invalid element), as `name: error`.
    pub failed: Vec<String>,
}

impl<E> Read<E> {
    /// True when the read of `attr` (for example `AXTitle`) failed: its
    /// field then says nothing, not "absent".
    pub(crate) fn unread(&self, attr: &str) -> bool {
        self.failed
            .iter()
            .any(|f| f.split(':').next() == Some(attr))
    }
}

/// One element of a platform's accessibility tree.
pub(crate) trait Element: Sized + Clone {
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

    /// The element's parent, `None` at the top or when it cannot be read.
    fn parent(&self) -> Option<Self>;

    /// True when both handles name the same element.
    fn same(&self, other: &Self) -> bool;
}

/// The elements on the path from the root of a walk to one element, that
/// element included.
///
/// Some apps list an element below itself: Calendar's application element
/// is its own first child. Read as given, every level repeats the levels
/// above it until the depth limit. A child already on the path is
/// therefore left out of every walk (snapshot, search, menu lookup) and of
/// [`crate::locate`], deliberately and not as a cut. An element listed
/// twice elsewhere (not as its own ancestor) is kept: that tree is finite.
pub(crate) struct Chain<E> {
    el: E,
    up: Option<Rc<Chain<E>>>,
}

impl<E: Element> Chain<E> {
    /// The path to `el`, below the path `up`.
    pub(crate) fn new(el: &E, up: Option<Rc<Chain<E>>>) -> Rc<Chain<E>> {
        Rc::new(Chain { el: el.clone(), up })
    }

    /// True when `el` is on this path.
    pub(crate) fn holds(&self, el: &E) -> bool {
        let mut at = Some(self);
        while let Some(c) = at {
            if c.el.same(el) {
                return true;
            }
            at = c.up.as_deref();
        }
        false
    }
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
    /// A long table, list, outline or grid: only its first rows (and any
    /// row on the way to the focused element) were read.
    RowLimit,
    /// A web area with no children. Web views (Electron, browsers) often
    /// build their accessibility tree lazily, so an empty one is taken as
    /// not built yet rather than as empty.
    EmptyWebArea,
    /// Left out by a targeted read that reads one part of the tree only
    /// (see [`crate::MacAx::menu_tree`]).
    NotSearched,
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
            CutReason::RowLimit => f.write_str("row limit reached"),
            CutReason::EmptyWebArea => f.write_str("web area with no children"),
            CutReason::NotSearched => f.write_str("outside a targeted read"),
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

/// The distinct paths of `cuts`, sorted: what [`AxTree::cuts`] holds.
///
/// [`AxTree::cuts`]: reflex_types::AxTree::cuts
pub(crate) fn cut_paths(cuts: &[Cut]) -> Vec<Vec<usize>> {
    let mut paths: Vec<Vec<usize>> = cuts.iter().map(|c| c.path.clone()).collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Bounds of one walk.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub max_depth: usize,
    pub max_nodes: usize,
    /// Most children read from one table, list, outline or grid.
    pub max_rows: usize,
    pub deadline: Instant,
}

/// Where the user is: the focused element and the focused window, both
/// optional.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Focus<'a, E> {
    pub element: Option<&'a E>,
    pub window: Option<&'a E>,
}

/// True when the child at `index` of a node with role `parent_role` is read
/// for its title only. The first menu of a menu bar is the Apple menu: it
/// belongs to the system and lists other apps and recent documents. This is
/// a deliberate exclusion, not a cut.
fn is_title_only(parent_role: &str, index: usize) -> bool {
    parent_role == "MenuBar" && index == 0
}

/// Roles whose children are rows: only the first `max_rows` are read.
pub(crate) fn has_rows(role: &str) -> bool {
    matches!(role, "Table" | "Outline" | "List" | "Grid")
}

/// Drops the platform prefix: `AXTextField` becomes `TextField`.
pub(crate) fn normalize(role: &str) -> String {
    role.strip_prefix("AX").unwrap_or(role).to_owned()
}

/// The node for one read, without children, value or focus.
pub(crate) fn node_of<E>(read: &Read<E>) -> AxNode {
    let raw_role = read.role.clone().unwrap_or_else(|| "AXUnknown".into());
    let marked =
        raw_role == "AXSecureTextField" || read.subrole.as_deref() == Some("AXSecureTextField");
    // A secure field is a role, or a text field's subrole. When the read
    // that would tell failed, the element may be one: it is treated as
    // secure, so its value is never requested.
    let secure =
        marked || read.unread("AXRole") || (raw_role == "AXTextField" && read.unread("AXSubrole"));
    let role = if raw_role == "AXSecureTextField" {
        "TextField".to_owned()
    } else {
        normalize(&raw_role)
    };
    let mut node = AxNode::new(&role);
    node.subrole = match (marked, &read.subrole) {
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
    node.identity_unread = ["AXRole", "AXTitle", "AXIdentifier", "AXDescription"]
        .iter()
        .any(|a| read.unread(a));
    node.frame = read.frame;
    node
}

/// Reads the value of a node that is not secure into it. A secure node's
/// value is never requested. Returns the error text of a failed read.
///
/// The node's value then says whether it was read: `Some(text)` after a
/// successful read (`Some("")` when the element has no value or an empty
/// one), `None` when it was not read (secure, or the read failed). A failed
/// read therefore never looks like an empty value.
pub(crate) fn fill_value<E: Element>(el: &E, node: &mut AxNode) -> Option<String> {
    if node.secure {
        return None;
    }
    match el.value(&node.role) {
        Ok(v) => {
            node.value = Some(v.unwrap_or_default());
            None
        }
        Err(e) => Some(format!("AXValue: {e}")),
    }
}

/// Longest chain of parents followed from the focused element.
const MAX_CHAIN: usize = 64;

/// Walks the tree under `root`.
///
/// The order of reading is chosen so that what a check most often needs is
/// read before a limit can stop the walk; the tree returned is still in
/// document order:
///
/// 1. the focused element, every ancestor on the way to it, and its own
///    subtree;
/// 2. the application's direct children (windows and menu bar), the whole
///    menu bar, the focused window's direct children and its toolbars;
/// 3. everything else, depth first in document order.
///
/// A table, list, outline or grid gives at most `max_rows` children (plus
/// any on the way to the focused element); the rest is a
/// [`CutReason::RowLimit`] cut.
///
/// Returns the tree and every cut, or the error of reading the root itself.
pub(crate) fn walk<E: Element>(
    root: E,
    focus: Focus<'_, E>,
    limits: Limits,
) -> Result<(AxNode, Vec<Cut>), E::Error> {
    let mut w = Walker {
        focused: focus.element,
        left: limits.max_nodes,
        limits,
        stop: None,
    };
    // The ancestors of the focused element, found through parents before
    // anything else is read.
    let chain = focus.element.and_then(|f| ancestors(&root, f));
    let mut top = w.read_slot(root, 0, false, None)?;

    // 1. The focus chain.
    if let (Some(f), Some(chain)) = (focus.element, &chain) {
        w.follow(&mut top, chain, f);
    }
    // 2. The app's direct children, the menu bar, the focused window's
    //    direct children and its toolbars.
    w.shallow(&mut top);
    for i in 0..top.kids.len() {
        if w.kid_role(&top, i) == Some("MenuBar") {
            if let Some(Kid::Read(bar)) = top.kids.get_mut(i) {
                w.fill(bar);
            }
        }
    }
    let window = chain.as_ref().and_then(|c| c.first()).or(focus.window);
    if let Some(win) = window {
        if let Some(i) = top.position(win) {
            w.open(&mut top, i);
            if let Some(Kid::Read(win)) = top.kids.get_mut(i) {
                w.shallow(win);
                for j in 0..win.kids.len() {
                    if w.kid_role(win, j) == Some("Toolbar") {
                        if let Some(Kid::Read(bar)) = win.kids.get_mut(j) {
                            w.fill(bar);
                        }
                    }
                }
            }
        }
    }
    // 3. Everything else.
    w.fill(&mut top);

    let mut cuts = Vec::new();
    let node = finish(top, &mut Vec::new(), &mut cuts, &w.stop);
    Ok((node, cuts))
}

/// What [`walk_menu`] read: the tree, its cuts, and the path of the match.
pub(crate) type MenuWalk = (AxNode, Vec<Cut>, Option<Vec<usize>>);

/// Reads the app's direct children and then its menu bar only, until an
/// element matching `wanted` is met: level by level when `wanted` has an
/// identifier (which names one element, so a deep submenu earlier in the
/// bar is not read first), else depth first in document order, which meets
/// the snapshot's first match.
///
/// Every child of a node opened on the way is read (a menu's items all, as
/// in a snapshot), so the tree has the same shape along the way and a path
/// in it is located as one from a snapshot. The Apple menu is read by title
/// only, as in [`walk`]. What is left unread is a cut: a limit's reason
/// when one stopped the read, else [`CutReason::NotSearched`].
///
/// Returns the tree, its cuts, and the path of the first match in it
/// ([`AxNode::find_path`]), `None` when the menu bar holds none or the read
/// stopped before one.
pub(crate) fn walk_menu<E: Element>(
    root: E,
    wanted: &Selector,
    limits: Limits,
) -> Result<MenuWalk, E::Error> {
    let mut w = Walker {
        focused: None,
        left: limits.max_nodes,
        limits,
        stop: None,
    };
    let mut top = w.read_slot(root, 0, false, None)?;
    w.shallow(&mut top);
    let mut found = false;
    for i in 0..top.kids.len() {
        if w.kid_role(&top, i) == Some("MenuBar") {
            if let Some(Kid::Read(bar)) = top.kids.get_mut(i) {
                found = if wanted.identifier.is_some() {
                    let mut k = 1;
                    loop {
                        match w.level(bar, k, wanted) {
                            (_, true) => break true,
                            (false, _) => break false,
                            _ if w.stop.is_some() => break false,
                            _ => k += 1,
                        }
                    }
                } else {
                    w.seek(bar, wanted)
                };
            }
            break;
        }
    }
    let stop = w.stop.clone().or(Some(CutReason::NotSearched));
    let mut cuts = Vec::new();
    let node = finish(top, &mut Vec::new(), &mut cuts, &stop);
    let path = if found { node.find_path(wanted) } else { None };
    Ok((node, cuts, path))
}

/// The ancestors of `focused` below `root`, outermost first, or `None` when
/// the chain of parents does not reach `root` (an element the app does not
/// place under itself, or a chain longer than [`MAX_CHAIN`]).
fn ancestors<E: Element>(root: &E, focused: &E) -> Option<Vec<E>> {
    let mut found = Vec::new();
    let mut up = focused.parent();
    while let Some(p) = up {
        if p.same(root) {
            found.reverse();
            return Some(found);
        }
        if found.len() >= MAX_CHAIN {
            return None;
        }
        up = p.parent();
        found.push(p);
    }
    None
}

/// A child slot of a node being read.
enum Kid<E> {
    /// Not read yet.
    Pending(E),
    /// Left out by the row limit unless something else asks for it.
    Capped(E),
    /// Read.
    Read(Box<Slot<E>>),
    /// Its read failed; the parent carries the cut.
    Failed(String),
}

/// A node read, with its children in document order.
struct Slot<E> {
    el: E,
    node: AxNode,
    depth: usize,
    kids: Vec<Kid<E>>,
    cuts: Vec<CutReason>,
    /// The path from the root to this node.
    chain: Rc<Chain<E>>,
}

impl<E: Element> Slot<E> {
    /// Index of the child that is `el`.
    fn position(&self, el: &E) -> Option<usize> {
        self.kids.iter().position(|k| match k {
            Kid::Pending(e) | Kid::Capped(e) => e.same(el),
            Kid::Read(s) => s.el.same(el),
            Kid::Failed(_) => false,
        })
    }
}

struct Walker<'a, E> {
    focused: Option<&'a E>,
    left: usize,
    limits: Limits,
    /// Why the walk stopped adding nodes, once it has.
    stop: Option<CutReason>,
}

impl<E: Element> Walker<'_, E> {
    /// True while another element may be read.
    fn budget(&mut self) -> bool {
        if self.stop.is_none() {
            if self.left == 0 {
                self.stop = Some(CutReason::NodeLimit);
            } else if Instant::now() >= self.limits.deadline {
                self.stop = Some(CutReason::TimeLimit);
            }
        }
        self.stop.is_none()
    }

    /// Reads `el`, below the path `up`.
    fn read_slot(
        &mut self,
        el: E,
        depth: usize,
        title_only: bool,
        up: Option<Rc<Chain<E>>>,
    ) -> Result<Slot<E>, E::Error> {
        self.left = self.left.saturating_sub(1);
        let chain = Chain::new(&el, up);
        let read = el.read()?;
        let mut node = node_of(&read);
        node.focused = self.focused.is_some_and(|f| f.same(&el));
        let mut cuts: Vec<CutReason> = read
            .failed
            .iter()
            .map(|f| CutReason::ReadFailed(f.clone()))
            .collect();
        if title_only {
            return Ok(Slot {
                el,
                node,
                depth,
                kids: Vec::new(),
                cuts,
                chain,
            });
        }
        if let Some(e) = fill_value(&el, &mut node) {
            cuts.push(CutReason::ReadFailed(e));
        }
        let mut children = match read.children {
            Ok(c) => c,
            Err(e) => {
                cuts.push(CutReason::ReadFailed(format!("AXChildren: {e}")));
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
                Err(e) => cuts.push(CutReason::ReadFailed(format!("AXWindows: {e}"))),
            }
        }
        // An element listed below itself is read once (see `Chain`).
        children.retain(|c| !chain.holds(c));
        let mut kids = Vec::new();
        if children.is_empty() {
            if node.role == "WebArea" {
                cuts.push(CutReason::EmptyWebArea);
            }
        } else if depth >= self.limits.max_depth {
            cuts.push(CutReason::DepthLimit);
        } else {
            let rows = has_rows(&node.role);
            kids = children
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    if rows && i >= self.limits.max_rows {
                        Kid::Capped(c)
                    } else {
                        Kid::Pending(c)
                    }
                })
                .collect();
        }
        Ok(Slot {
            el,
            node,
            depth,
            kids,
            cuts,
            chain,
        })
    }

    /// Reads child `i` of `slot` if it is not read yet and the budget
    /// allows. True when it is read now.
    fn open(&mut self, slot: &mut Slot<E>, i: usize) -> bool {
        match slot.kids.get(i) {
            Some(Kid::Read(_)) => return true,
            Some(Kid::Pending(_) | Kid::Capped(_)) => {}
            _ => return false,
        }
        if !self.budget() {
            return false;
        }
        let el = match std::mem::replace(&mut slot.kids[i], Kid::Failed(String::new())) {
            Kid::Pending(e) | Kid::Capped(e) => e,
            _ => unreachable!("checked above"),
        };
        let title_only = is_title_only(&slot.node.role, i);
        let up = Some(Rc::clone(&slot.chain));
        slot.kids[i] = match self.read_slot(el, slot.depth + 1, title_only, up) {
            Ok(s) => Kid::Read(Box::new(s)),
            Err(e) => Kid::Failed(format!("child {i}: {e}")),
        };
        matches!(slot.kids[i], Kid::Read(_))
    }

    /// Reads the direct children of `slot` that are pending.
    fn shallow(&mut self, slot: &mut Slot<E>) {
        for i in 0..slot.kids.len() {
            if matches!(slot.kids[i], Kid::Pending(_)) && !self.open(slot, i) && self.stop.is_some()
            {
                return;
            }
        }
    }

    /// Role of child `i` once read.
    fn kid_role<'s>(&self, slot: &'s Slot<E>, i: usize) -> Option<&'s str> {
        match slot.kids.get(i) {
            Some(Kid::Read(s)) => Some(s.node.role.as_str()),
            _ => None,
        }
    }

    /// Reads everything still pending under `slot`, depth first in document
    /// order. Capped rows stay out.
    fn fill(&mut self, slot: &mut Slot<E>) {
        for i in 0..slot.kids.len() {
            if matches!(slot.kids[i], Kid::Pending(_)) {
                self.open(slot, i);
            }
            if let Kid::Read(child) = &mut slot.kids[i] {
                self.fill(child);
            }
            if self.stop.is_some() {
                return;
            }
        }
    }

    /// Reads every node `k` levels below `slot` (all children of their
    /// parents) and tells whether there is any, and whether one matches.
    fn level(&mut self, slot: &mut Slot<E>, k: usize, wanted: &Selector) -> (bool, bool) {
        if k == 1 {
            self.shallow(slot);
            let matched = slot
                .kids
                .iter()
                .any(|kid| matches!(kid, Kid::Read(c) if wanted.matches(&c.node)));
            return (!slot.kids.is_empty(), matched);
        }
        let mut any = false;
        for i in 0..slot.kids.len() {
            if let Kid::Read(child) = &mut slot.kids[i] {
                let (a, m) = self.level(child, k - 1, wanted);
                any |= a;
                if m {
                    return (true, true);
                }
            }
            if self.stop.is_some() {
                break;
            }
        }
        (any, false)
    }

    /// Reads the children of `slot`, then looks for a match of `wanted`
    /// below it depth first in document order. True when one is read.
    fn seek(&mut self, slot: &mut Slot<E>, wanted: &Selector) -> bool {
        self.shallow(slot);
        for i in 0..slot.kids.len() {
            if let Kid::Read(child) = &mut slot.kids[i] {
                if wanted.matches(&child.node) || self.seek(child, wanted) {
                    return true;
                }
            }
            if self.stop.is_some() {
                return false;
            }
        }
        false
    }

    /// Reads the chain of ancestors from `top` down to `focused`, then the
    /// focused element's subtree.
    fn follow(&mut self, top: &mut Slot<E>, chain: &[E], focused: &E) {
        let mut cur = top;
        for el in chain.iter().chain(std::iter::once(focused)) {
            let Some(i) = cur.position(el) else { return };
            if !self.open(cur, i) {
                return;
            }
            let Kid::Read(next) = &mut cur.kids[i] else {
                return;
            };
            cur = next;
        }
        self.fill(cur);
    }
}

/// Assembles the tree in document order and lists the cuts with their paths.
fn finish<E>(
    slot: Slot<E>,
    path: &mut Vec<usize>,
    cuts: &mut Vec<Cut>,
    stop: &Option<CutReason>,
) -> AxNode {
    let mut node = slot.node;
    let at = |reason| Cut {
        path: path.clone(),
        reason,
    };
    for reason in slot.cuts {
        cuts.push(at(reason));
    }
    let (mut pending, mut capped) = (false, false);
    let mut failed = Vec::new();
    let mut read = Vec::new();
    for kid in slot.kids {
        match kid {
            Kid::Pending(_) => pending = true,
            Kid::Capped(_) => capped = true,
            Kid::Failed(e) => failed.push(e),
            Kid::Read(s) => read.push(s),
        }
    }
    for e in failed {
        cuts.push(at(CutReason::ReadFailed(e)));
    }
    if pending {
        // Only a stopped walk leaves children pending.
        cuts.push(at(stop.clone().unwrap_or(CutReason::NodeLimit)));
    }
    if capped {
        cuts.push(at(CutReason::RowLimit));
    }
    for s in read {
        path.push(node.children.len());
        let child = finish(*s, path, cuts, stop);
        path.pop();
        node.children.push(child);
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{el, find, register, Fake};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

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
        register(root)
    }

    fn limits(max_depth: usize, max_nodes: usize) -> Limits {
        Limits {
            max_depth,
            max_nodes,
            max_rows: 100,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    const NO_FOCUS: Focus<'static, Fake> = Focus {
        element: None,
        window: None,
    };

    fn focus(element: &Fake) -> Focus<'_, Fake> {
        Focus {
            element: Some(element),
            window: None,
        }
    }

    fn ids(n: &AxNode) -> Vec<String> {
        let mut out = Vec::new();
        n.walk(&mut |n| out.extend(n.identifier.clone()));
        out
    }

    fn cut(path: &[usize], reason: CutReason) -> Cut {
        Cut {
            path: path.to_vec(),
            reason,
        }
    }

    #[test]
    fn a_complete_walk_has_no_cut_and_prunes_only_the_apple_menu() {
        let (tree, cuts) = walk(app(), NO_FOCUS, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty(), "{cuts:?}");
        // Document order, whatever the order of reading. The window listed
        // in both children and windows appears once; the Apple menu (7)
        // keeps its title but not its menu (8).
        assert_eq!(
            ids(&tree),
            ["e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7", "e9"]
        );
        assert_eq!(tree.children[0].role, "Window");
    }

    /// `app()` with the application listed again as its own first child,
    /// as Calendar's is, and the window listed again inside its group.
    fn cyclic() -> Fake {
        let mut root = app();
        let mut window = root.windows[0].clone();
        // Window(1) > Group(3) > [.., Window(1) again].
        let again = window.clone();
        window.children[1].children.push(again);
        root.children[0] = window.clone();
        root.windows = vec![window];
        let copy = root.clone();
        root.children.insert(0, copy);
        register(root)
    }

    #[test]
    fn an_element_listed_below_itself_is_read_once() {
        let (well, well_cuts) = walk(app(), NO_FOCUS, limits(40, 1000)).unwrap();
        let (tree, cuts) = walk(cyclic(), NO_FOCUS, limits(40, 1000)).unwrap();
        // The self-listed application and the window inside its own group
        // are left out, not cut: the same tree as the well-formed app's.
        assert!(cuts.is_empty() && well_cuts.is_empty(), "{cuts:?}");
        assert_eq!(tree, well);
        // Without the rule the walk would have run to the depth limit.
        assert!(tree.size() < 12, "{}", tree.size());
    }

    #[test]
    fn an_element_listed_twice_but_not_below_itself_is_kept() {
        let mut root = app();
        let button = root.windows[0].children[0].clone();
        // Button(2) also listed inside Group(3): a finite tree, unchanged.
        root.windows[0].children[1].children.push(button);
        root.children[0] = root.windows[0].clone();
        let root = register(root);
        let (tree, _) = walk(root, NO_FOCUS, limits(40, 1000)).unwrap();
        assert_eq!(ids(&tree).iter().filter(|i| *i == "e2").count(), 2);
    }

    #[test]
    fn a_path_through_a_cyclic_app_locates_the_element() {
        use crate::locate::{locate, Cuts};
        let root = cyclic();
        let (node, cuts) = walk(root.clone(), NO_FOCUS, limits(40, 1000)).unwrap();
        let tree = reflex_types::AxTree {
            app: "app".into(),
            captured_unix_ms: 0,
            partial: !cuts.is_empty(),
            pid: None,
            frontmost: false,
            window_title: None,
            root: node,
            cuts: cut_paths(&cuts),
        };
        let sel = Selector::id("e5");
        let path = tree.root.find_path(&sel).unwrap();
        let el = locate(root, &tree.root, Cuts::of(&tree), &path, 1000).unwrap();
        assert_eq!(el.id, 5);
    }

    #[test]
    fn a_window_missing_from_the_children_is_added() {
        let mut root = app();
        let dialog = Fake {
            subrole: Some("AXDialog"),
            ..el(10, "AXWindow", vec![el(11, "AXStaticText", vec![])])
        };
        root.windows.push(dialog);
        let root = register(root);
        let (tree, cuts) = walk(root, NO_FOCUS, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty());
        let dialog = tree.children.last().unwrap();
        assert_eq!(dialog.subrole.as_deref(), Some("Dialog"));
        assert_eq!(dialog.children[0].role, "StaticText");
    }

    #[test]
    fn the_node_limit_reads_windows_and_menu_bar_before_the_rest() {
        let (tree, cuts) = walk(app(), NO_FOCUS, limits(40, 4)).unwrap();
        // Root, then its direct children (window, menu bar), then the menu
        // bar's first item; the window's content waits for the last pass.
        assert_eq!(ids(&tree), ["e0", "e1", "e6", "e7"]);
        assert_eq!(
            cuts,
            [
                cut(&[0], CutReason::NodeLimit),
                cut(&[1], CutReason::NodeLimit)
            ]
        );
    }

    #[test]
    fn the_focused_element_is_read_first_with_its_ancestors() {
        let root = app();
        let button = find(&root, 5);
        let (tree, cuts) = walk(root, focus(&button), limits(40, 6)).unwrap();
        // Root, window, group, the focused button, then the menu bar and
        // its first item. Button 2 and button 4 are left for later.
        assert_eq!(ids(&tree), ["e0", "e1", "e3", "e5", "e6", "e7"]);
        assert_eq!(
            tree.focused_node().unwrap().identifier.as_deref(),
            Some("e5")
        );
        assert_eq!(
            cuts,
            [
                cut(&[0], CutReason::NodeLimit),
                cut(&[0, 0], CutReason::NodeLimit),
                cut(&[1], CutReason::NodeLimit)
            ]
        );
    }

    #[test]
    fn long_lists_keep_their_first_rows_and_the_focused_one() {
        let rows: Vec<Fake> = (10..16).map(|i| el(i, "AXRow", vec![])).collect();
        let list = el(3, "AXList", rows);
        let window = el(1, "AXWindow", vec![list]);
        let root = register(el(0, "AXApplication", vec![window]));
        let focused = find(&root, 14);
        let mut l = limits(40, 1000);
        l.max_rows = 2;
        let (tree, cuts) = walk(root, focus(&focused), l).unwrap();
        let list = tree.at_path(&[0, 0]).unwrap();
        let kept: Vec<_> = list
            .children
            .iter()
            .map(|r| r.identifier.clone().unwrap())
            .collect();
        assert_eq!(kept, ["e10", "e11", "e14"]);
        assert!(list.children[2].focused);
        assert_eq!(cuts, [cut(&[0, 0], CutReason::RowLimit)]);
    }

    #[test]
    fn toolbars_of_the_focused_window_come_before_its_content() {
        let content = el(
            3,
            "AXGroup",
            vec![el(4, "AXButton", vec![]), el(5, "AXButton", vec![])],
        );
        let toolbar = el(10, "AXToolbar", vec![el(11, "AXButton", vec![])]);
        let window = el(1, "AXWindow", vec![content, toolbar]);
        let menu_bar = el(6, "AXMenuBar", vec![el(7, "AXMenuBarItem", vec![])]);
        let root = register(el(0, "AXApplication", vec![window, menu_bar]));
        let win = find(&root, 1);
        let f = Focus {
            element: None,
            window: Some(&win),
        };
        let (tree, _) = walk(root, f, limits(40, 7)).unwrap();
        assert_eq!(ids(&tree), ["e0", "e1", "e3", "e10", "e11", "e6", "e7"]);
    }

    #[test]
    fn an_empty_web_area_is_a_cut() {
        let web = el(2, "AXWebArea", vec![]);
        let root = register(el(0, "AXApplication", vec![el(1, "AXWindow", vec![web])]));
        let (_, cuts) = walk(root, NO_FOCUS, limits(40, 100)).unwrap();
        assert_eq!(cuts, [cut(&[0, 0], CutReason::EmptyWebArea)]);
    }

    #[test]
    fn the_depth_limit_cuts_nodes_that_have_children() {
        let (tree, cuts) = walk(app(), NO_FOCUS, limits(1, 1000)).unwrap();
        assert_eq!(ids(&tree), ["e0", "e1", "e6"]);
        assert_eq!(
            cuts,
            [
                cut(&[0], CutReason::DepthLimit),
                cut(&[1], CutReason::DepthLimit)
            ]
        );
        // A leaf at the limit is not a cut.
        let root = register(el(0, "AXApplication", vec![el(1, "AXButton", vec![])]));
        let (_, cuts) = walk(root, NO_FOCUS, limits(1, 10)).unwrap();
        assert!(cuts.is_empty());
    }

    #[test]
    fn a_spent_time_budget_cuts_at_the_root() {
        let spent = Limits {
            deadline: Instant::now(),
            ..limits(40, 1000)
        };
        let (tree, cuts) = walk(app(), NO_FOCUS, spent).unwrap();
        assert!(tree.children.is_empty());
        assert_eq!(cuts, [cut(&[], CutReason::TimeLimit)]);
    }

    #[test]
    fn failed_reads_are_cuts() {
        // A child that cannot be read is left out and its parent marked.
        let mut root = app();
        root.children[0].children[1].children[0].fail_read = true;
        let (tree, cuts) = walk(register(root), NO_FOCUS, limits(40, 1000)).unwrap();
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
            let (_, cuts) = walk(register(root), NO_FOCUS, limits(40, 1000)).unwrap();
            assert_eq!(cuts.len(), 1, "{word}: {cuts:?}");
            assert_eq!(cuts[0].path, path);
            assert!(matches!(&cuts[0].reason, CutReason::ReadFailed(e) if e.contains(word)));
        }
        let mut root = app();
        root.fail_windows = true;
        let (_, cuts) = walk(root, NO_FOCUS, limits(40, 1000)).unwrap();
        assert!(
            matches!(&cuts[..], [Cut { path, reason: CutReason::ReadFailed(e) }] if path.is_empty() && e.contains("AXWindows"))
        );

        // The root itself failing is an error, not a partial tree.
        let mut root = app();
        root.fail_read = true;
        assert!(walk(root, NO_FOCUS, limits(40, 1000)).is_err());
    }

    #[test]
    fn cut_paths_resolve_in_the_tree_they_cut() {
        // A failed child, a depth limit and a node limit in one walk.
        let mut root = app();
        root.children[0].children[1].children[0].fail_read = true;
        for (depth, nodes) in [(40, 1000), (2, 1000), (40, 5), (2, 5)] {
            let (tree, cuts) =
                walk(register(root.clone()), NO_FOCUS, limits(depth, nodes)).unwrap();
            let paths = cut_paths(&cuts);
            assert!(!paths.is_empty());
            assert!(paths.windows(2).all(|w| w[0] < w[1]), "{paths:?}");
            for p in &paths {
                assert!(tree.at_path(p).is_some(), "{p:?} in walk {depth}/{nodes}");
            }
        }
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
        let root = register(el(
            0,
            "AXApplication",
            vec![el(1, "AXWindow", vec![secure, secure_role, plain])],
        ));
        // Focus on the secure field: read first, still never asked.
        let focused = find(&root, 2);
        let (tree, cuts) = walk(root, focus(&focused), limits(40, 1000)).unwrap();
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
    fn a_field_whose_subrole_read_failed_may_be_secure() {
        let reads = Rc::new(Cell::new(0));
        // A password field whose subrole read fails: never asked its value
        // (the fake panics if it is).
        let hidden = Fake {
            subrole: Some("AXSecureTextField"),
            fail_subrole: true,
            value: Some("hunter2"),
            value_reads: reads.clone(),
            ..el(2, "AXTextField", vec![])
        };
        // Not a text field: a failed subrole read says nothing about secrecy.
        let area = Fake {
            fail_subrole: true,
            value: Some("notes"),
            value_reads: reads.clone(),
            ..el(3, "AXTextArea", vec![])
        };
        let root = register(el(
            0,
            "AXApplication",
            vec![el(1, "AXWindow", vec![hidden, area])],
        ));
        let (tree, cuts) = walk(root, NO_FOCUS, limits(40, 1000)).unwrap();
        assert_eq!(reads.get(), 1);
        let w = &tree.children[0];
        assert!(w.children[0].secure && w.children[0].value.is_none());
        assert!(!w.children[1].secure);
        assert_eq!(w.children[1].value.as_deref(), Some("notes"));
        // Both failures are cuts at the nodes themselves.
        assert_eq!(cut_paths(&cuts), [vec![0, 0], vec![0, 1]]);
    }

    #[test]
    fn an_empty_value_is_read_and_a_failed_one_is_not() {
        let empty = el(2, "AXTextArea", vec![]);
        let failed = Fake {
            fail_value: true,
            ..el(3, "AXTextArea", vec![])
        };
        let root = register(el(
            0,
            "AXApplication",
            vec![el(1, "AXWindow", vec![empty, failed])],
        ));
        let (tree, cuts) = walk(root, NO_FOCUS, limits(40, 100)).unwrap();
        let w = &tree.children[0];
        // Read, nothing there: the empty text.
        assert_eq!(w.children[0].value.as_deref(), Some(""));
        // Not read: no value at all, and a cut.
        assert_eq!(w.children[1].value, None);
        assert_eq!(cuts.len(), 1);
        assert!(matches!(&cuts[0].reason, CutReason::ReadFailed(e) if e.contains("AXValue")));
    }

    #[test]
    fn the_focused_element_is_marked() {
        let root = app();
        let focused = find(&root, 2);
        let (tree, _) = walk(root, focus(&focused), limits(40, 1000)).unwrap();
        assert_eq!(
            tree.focused_node().unwrap().identifier.as_deref(),
            Some("e2")
        );
    }

    #[test]
    fn a_frame_read_with_the_element_is_on_its_node_and_a_missing_one_is_no_cut() {
        let mut root = app();
        let frame = NodeFrame::from_points(10.0, 20.0, 300.0, 200.0);
        root.children[0].frame = frame;
        let (tree, cuts) = walk(root, NO_FOCUS, limits(40, 1000)).unwrap();
        assert!(cuts.is_empty());
        assert_eq!(tree.children[0].frame, frame);
        assert_eq!(tree.frame, None, "the app reported none");
    }
}
