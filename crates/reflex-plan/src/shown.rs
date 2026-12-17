//! Which element a selector's `index` means.
//!
//! The model counts `index` over what it was shown: the matches of the
//! selector's other fields, in the order the tree was written for it
//! (reading order, see [`crate::prompt::TREE_LEGEND`]), among the elements
//! that got a line (no decoration leaves, no unlabeled wrappers, nothing a
//! budget left out). The executor counts it over every match in document
//! order of the tree it reads. A selector with `index` can therefore name a
//! different element for each of them.
//!
//! So every step selector with `index` is pinned before it leaves the
//! planner, on the tree that was written for that turn: the node the model
//! means is found by counting as it did, then the selector is made to name
//! that node for the executor. `index` is replaced by the node's identifier
//! or exact title when that makes the selector unique in the tree;
//! otherwise it becomes the node's position among every match in document
//! order. When the node cannot be found (index out of range, nothing was
//! shown, the target is among the elements left out), the line is refused.

use crate::prompt::TurnLimits;
use reflex_types::{AxNode, AxTree, Selector, StepAction};

/// The tree written for a turn, and which of its elements got a line.
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    /// The tree as read, before any pruning.
    tree: AxTree,
    /// Paths into `tree` of the elements written, in the order written.
    order: Vec<Vec<usize>>,
}

/// Sent back for a selector whose `index` cannot be matched to an element
/// written in the tree. Fixed text.
pub const INDEX_UNRESOLVED: &str = "the selector's index does not name an element shown in the \
     tree: index counts the elements matching the other fields in the order shown (0 is the \
     first), among those shown only. Target the element by its identifier or title instead";

const TAG: &str = "\u{0}shown:";

impl Shown {
    /// Which elements of `tree` got a line when it was written under
    /// `limits` with the request's `words`, and in which order.
    pub(crate) fn new(tree: &AxTree, words: &[String], limits: TurnLimits) -> Self {
        // Each node is tagged through its subrole, which neither the
        // budget nor the renderer reads, so the copy is written exactly as
        // the turn's tree was.
        let mut paths = Vec::new();
        let mut tagged = tree.clone();
        tag(&mut tagged.root, &mut Vec::new(), &mut paths);
        let mut lines = Vec::new();
        if let Some(max) = limits.tree_budget_bytes {
            let (_, pruned) = crate::tree_budget::budget_tree(&tagged, words, max);
            crate::prompt::compact_tree_lines(&pruned, usize::MAX, &mut lines);
        } else if limits.compact_tree {
            crate::prompt::compact_tree_lines(&tagged, limits.tree_nodes, &mut lines);
        } else {
            // The plain text form: every node in document order, up to the
            // node limit.
            let mut all = Vec::new();
            preorder(&tagged.root, &mut all);
            lines = all.into_iter().take(limits.tree_nodes).collect();
        }
        let order = lines
            .into_iter()
            .filter_map(|t| {
                let i: usize = t?.strip_prefix(TAG)?.parse().ok()?;
                paths.get(i).cloned()
            })
            .collect();
        Shown {
            tree: tree.clone(),
            order,
        }
    }

    /// Pins `sel` when it has an `index` (see the module documentation).
    /// `Ok(())` leaves it naming the node the model meant, for the
    /// executor's count; `Err` when that node cannot be told.
    pub(crate) fn pin(&self, sel: &mut Selector) -> Result<(), &'static str> {
        let Some(index) = sel.index else {
            return Ok(());
        };
        let base = Selector {
            index: None,
            ..sel.clone()
        };
        let root = &self.tree.root;
        let target = self
            .order
            .iter()
            .filter(|p| root.at_path(p).is_some_and(|n| base.matches(n)))
            .nth(index)
            .ok_or(INDEX_UNRESOLVED)?;
        let node = root.at_path(target).ok_or(INDEX_UNRESOLVED)?;
        let unique = |s: &Selector| {
            let mut n = 0;
            count(root, s, &mut n);
            n == 1 && s.matches(node)
        };
        let id = node.identifier.as_deref().filter(|t| !t.trim().is_empty());
        let title = selector_title(node);
        let mut candidates = Vec::new();
        if let Some(id) = id {
            candidates.push(Selector {
                identifier: Some(id.to_owned()),
                ..base.clone()
            });
        }
        if let Some(t) = title {
            candidates.push(Selector {
                title: Some(t.to_owned()),
                ..base.clone()
            });
        }
        if let (Some(id), Some(t)) = (id, title) {
            candidates.push(Selector {
                identifier: Some(id.to_owned()),
                title: Some(t.to_owned()),
                ..base.clone()
            });
        }
        if let Some(c) = candidates.into_iter().find(|c| unique(c)) {
            *sel = c;
            return Ok(());
        }
        // Its place among every match, in document order: what the
        // executor counts.
        let mut seen = 0;
        let mut found = None;
        position(root, &base, &mut Vec::new(), target, &mut seen, &mut found);
        sel.index = Some(found.ok_or(INDEX_UNRESOLVED)?);
        Ok(())
    }

    /// Pins every selector of `action` that has an `index`.
    pub(crate) fn pin_action(&self, action: &mut StepAction) -> Result<(), &'static str> {
        match action {
            StepAction::AxPress(s) | StepAction::AxFocus(s) | StepAction::Click(s) => self.pin(s),
            StepAction::AxSet { target, .. }
            | StepAction::PointerClick { target, .. }
            | StepAction::Stroke { target, .. } => self.pin(target),
            StepAction::Drag { from, to, .. } => {
                self.pin(from)?;
                self.pin(to)
            }
            StepAction::Call { args, .. } => {
                let Some(index) = args.get("index") else {
                    return Ok(());
                };
                let index = index.trim().parse().map_err(|_| INDEX_UNRESOLVED)?;
                let mut sel = Selector {
                    role: args.get("role").cloned(),
                    title: args.get("title").cloned(),
                    title_contains: args.get("title_contains").cloned(),
                    identifier: args.get("identifier").cloned(),
                    index: Some(index),
                };
                self.pin(&mut sel)?;
                for (key, value) in [
                    ("role", sel.role),
                    ("title", sel.title),
                    ("title_contains", sel.title_contains),
                    ("identifier", sel.identifier),
                    ("index", sel.index.map(|i| i.to_string())),
                ] {
                    match value {
                        Some(v) => args.insert(key.to_owned(), v),
                        None => args.remove(key),
                    };
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// Sent back for a press whose selector is a role alone and matches more
/// than one element. Fixed text.
pub const ROLE_ONLY_AMBIGUOUS: &str = "a press needs more than a role when several elements \
     have it: add the title or identifier, copied exactly from the tree";

/// A press (`ax_press`, `click`, a pointer gesture) whose selector is a
/// role alone, with no index, must name one element of `tree`: the
/// executor would take the first in document order, which may not be the
/// one the model looked at.
pub(crate) fn check_role_only(tree: &AxTree, action: &StepAction) -> Result<(), &'static str> {
    let sels: Vec<&Selector> = match action {
        StepAction::AxPress(s) | StepAction::Click(s) => vec![s],
        StepAction::PointerClick { target, .. } | StepAction::Stroke { target, .. } => {
            vec![target]
        }
        StepAction::Drag { from, to, .. } => vec![from, to],
        _ => return Ok(()),
    };
    for s in sels {
        let role_only = s.role.is_some()
            && s.title.is_none()
            && s.title_contains.is_none()
            && s.identifier.is_none()
            && s.index.is_none();
        if role_only {
            let mut n = 0;
            count(&tree.root, s, &mut n);
            if n > 1 {
                return Err(ROLE_ONLY_AMBIGUOUS);
            }
        }
    }
    Ok(())
}

/// Sent back for a first step whose selector names an identifier no
/// element of the tree just shown has. Fixed text.
pub const UNKNOWN_IDENTIFIER: &str = "no element in the tree has that identifier: copy it \
     exactly as written after # (#ListView is \"identifier\": \"ListView\")";

/// For a step taken on the tree just shown (no step ran since): every
/// identifier its selectors name must be one an element of `tree` has.
/// Later steps of a turn may name elements an earlier step brings up, so
/// they are not checked.
pub(crate) fn check_identifiers(tree: &AxTree, action: &StepAction) -> Result<(), &'static str> {
    let ids: Vec<&str> = match action {
        StepAction::AxPress(s) | StepAction::AxFocus(s) | StepAction::Click(s) => {
            s.identifier.as_deref().into_iter().collect()
        }
        StepAction::AxSet { target, .. }
        | StepAction::PointerClick { target, .. }
        | StepAction::Stroke { target, .. } => target.identifier.as_deref().into_iter().collect(),
        StepAction::Drag { from, to, .. } => [from, to]
            .into_iter()
            .filter_map(|s| s.identifier.as_deref())
            .collect(),
        StepAction::Call { args, .. } => args
            .get("identifier")
            .map(String::as_str)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    for id in ids {
        if !has_identifier(&tree.root, id) {
            return Err(UNKNOWN_IDENTIFIER);
        }
    }
    Ok(())
}

fn has_identifier(n: &AxNode, id: &str) -> bool {
    n.identifier.as_deref() == Some(id) || n.children.iter().any(|c| has_identifier(c, id))
}

/// The text a selector's `title` names `node` by: its title, or for an
/// untitled node, [`reflex_types::AxNode::value_label`] (a Finder file
/// name), the value [`reflex_types::Selector::matches`] compares a title
/// with. The same function, never a copy of its rule, so what is written
/// and what matches cannot drift apart.
pub(crate) fn selector_title(node: &AxNode) -> Option<&str> {
    if let Some(t) = node.title.as_deref().filter(|t| !t.trim().is_empty()) {
        return Some(t);
    }
    node.value_label()
}

/// True when `action` has a selector with an `index`.
pub(crate) fn has_index(action: &StepAction) -> bool {
    match action {
        StepAction::AxPress(s) | StepAction::AxFocus(s) | StepAction::Click(s) => s.index.is_some(),
        StepAction::AxSet { target, .. }
        | StepAction::PointerClick { target, .. }
        | StepAction::Stroke { target, .. } => target.index.is_some(),
        StepAction::Drag { from, to, .. } => from.index.is_some() || to.index.is_some(),
        StepAction::Call { args, .. } => args.contains_key("index"),
        _ => false,
    }
}

fn tag(n: &mut AxNode, path: &mut Vec<usize>, paths: &mut Vec<Vec<usize>>) {
    n.subrole = Some(format!("{TAG}{}", paths.len()));
    paths.push(path.clone());
    for (i, c) in n.children.iter_mut().enumerate() {
        path.push(i);
        tag(c, path, paths);
        path.pop();
    }
}

fn preorder(n: &AxNode, out: &mut Vec<Option<String>>) {
    out.push(n.subrole.clone());
    for c in &n.children {
        preorder(c, out);
    }
}

fn count(n: &AxNode, s: &Selector, k: &mut usize) {
    if s.matches(n) {
        *k += 1;
    }
    for c in &n.children {
        count(c, s, k);
    }
}

/// The place of `target` among the nodes matching `s`, in document order
/// (the order [`AxNode::find_path`] counts in).
fn position(
    n: &AxNode,
    s: &Selector,
    path: &mut Vec<usize>,
    target: &[usize],
    seen: &mut usize,
    found: &mut Option<usize>,
) {
    if found.is_some() {
        return;
    }
    if s.matches(n) {
        if path.as_slice() == target {
            *found = Some(*seen);
            return;
        }
        *seen += 1;
    }
    for (i, c) in n.children.iter().enumerate() {
        path.push(i);
        position(c, s, path, target, seen, found);
        path.pop();
    }
}
