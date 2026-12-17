//! A step's check judged on the front window when the whole tree, read in
//! part, cannot tell: the same narrowing `reflex-trials check` uses.

use reflex_ax::{judge_knowing, RunningFacts, Truth};
use reflex_types::{AxTree, Predicate};

/// The verdict on the whole tree; when that is unknown, the verdict on the
/// tree's front window alone (see [`front_window_view`]). A front window
/// read in full answers what the cuts elsewhere left open.
pub(crate) fn judge_scoped(p: &Predicate, tree: &AxTree, facts: &RunningFacts) -> Truth {
    match judge_knowing(p, tree, facts) {
        Truth::Unknown => match front_window_view(tree) {
            Some(view) => judge_knowing(p, &view, facts),
            None => Truth::Unknown,
        },
        t => t,
    }
}

/// True when `tree` is partial and the cuts reach the part the check needs:
/// the whole tree is partial and its front window, if it can be told, is
/// partial too.
pub(crate) fn partial_where_it_matters(tree: &AxTree) -> bool {
    tree.partial && front_window_view(tree).is_none_or(|v| v.partial)
}

/// The index, among the application element's children, of the tree's
/// front window: the window titled as the tree's `window_title`, else the
/// only window. `None` when it cannot be told.
pub(crate) fn front_window_index(tree: &AxTree) -> Option<usize> {
    let windows: Vec<usize> = tree
        .root
        .children
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == "Window")
        .map(|(i, _)| i)
        .collect();
    match &tree.window_title {
        Some(t) => {
            let titled: Vec<usize> = windows
                .iter()
                .copied()
                .filter(|&i| tree.root.children[i].title.as_deref() == Some(t.as_str()))
                .collect();
            match titled.as_slice() {
                [one] => Some(*one),
                _ => None,
            }
        }
        None => match windows.as_slice() {
            [one] => Some(*one),
            _ => None,
        },
    }
}

/// True when what the gate reads about the node at `path` was read in
/// full: the whole tree, or, for a node inside the front window, the
/// front window ([`front_window_view`] not partial). Cuts elsewhere (the
/// menu bar, another window) do not reach the path from the window to the
/// node, nor any sheet or dialog over it.
pub(crate) fn read_whole_at(tree: &AxTree, path: Option<&[usize]>) -> bool {
    if !tree.partial {
        return true;
    }
    let Some(&first) = path.and_then(<[usize]>::first) else {
        return false;
    };
    front_window_index(tree) == Some(first) && front_window_view(tree).is_some_and(|v| !v.partial)
}

/// The tree cut down to its front window: the application element, every
/// window as a node without children, and the front window (the one titled
/// as the tree's `window_title`, else the only window) with its subtree.
/// It is partial only when the walk left something out inside the front
/// window or at the application element itself. `None` when the front
/// window cannot be told, or the tree is partial without saying where.
pub(crate) fn front_window_view(tree: &AxTree) -> Option<AxTree> {
    if tree.partial && tree.cuts.is_empty() {
        return None;
    }
    let front = front_window_index(tree)?;
    let mut root = tree.root.clone();
    let mut kept = Vec::new();
    let mut front_at = 0;
    for (i, child) in std::mem::take(&mut root.children).into_iter().enumerate() {
        if i == front {
            front_at = kept.len();
            kept.push(child);
        } else if child.role == "Window" {
            let mut shallow = child;
            shallow.children.clear();
            kept.push(shallow);
        }
    }
    root.children = kept;
    // Cuts inside the front window move with it; a cut at the application
    // element itself (a failed read of the focus or of the frontmost app)
    // stays. Every other cut is outside the question.
    let cuts: Vec<Vec<usize>> = tree
        .cuts
        .iter()
        .filter_map(|c| match c.split_first() {
            None => Some(Vec::new()),
            Some((&i, rest)) if i == front => {
                let mut v = vec![front_at];
                v.extend_from_slice(rest);
                Some(v)
            }
            Some(_) => None,
        })
        .collect();
    Some(AxTree {
        partial: !cuts.is_empty(),
        cuts,
        root,
        ..tree.clone()
    })
}
