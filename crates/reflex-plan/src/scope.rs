//! The front window of a tree read in part: the goal check's narrowing,
//! the same as the executor's (`reflex-act`) and `reflex-trials check`.

use reflex_ax::front_window_view;
use reflex_types::{AxTree, Predicate};

/// True when `goal` is proven on the whole tree or, when the whole tree
/// cannot prove it, on its front window alone (see [`reflex_ax::front_window_view`]):
/// cuts outside the front window do not keep a goal about it unknown.
pub(crate) fn proven_scoped(goal: &Predicate, tree: &AxTree) -> bool {
    reflex_ax::proven(goal, tree)
        || front_window_view(tree).is_some_and(|v| reflex_ax::proven(goal, &v))
}
