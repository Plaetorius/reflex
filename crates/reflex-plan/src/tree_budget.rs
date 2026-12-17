//! Keeps a tree inside a token budget for the prompt, without losing what
//! the request needs.
//!
//! A tree that renders (compactly) within the budget is sent as is. A
//! larger one is pruned in this order until it fits:
//!
//! 1. long child lists (menus, rows, outline items) are collapsed to their
//!    first few children plus an `Elided "N more"` line, for a list head of
//!    20, then 10, 5 and 3;
//! 2. whole subtrees are dropped from the end of the document, the latest
//!    first, with one closing line saying how many elements were left out.
//!
//! Never dropped: the first [`ROLE_HEAD`] elements of a role the request
//! names ("the first link", "the leftmost button": see [`ROLE_WORDS`]), the
//! focused element, selected elements, every item of a menu open outside
//! the menu bar (a context menu, whose item the next step presses),
//! elements whose
//! title, value, identifier or description contains a word of the request
//! (three letters or more, common words aside, and only a word that
//! matches at most [`MAX_WORD_HITS`] elements), and every ancestor of
//! those, so each kept element keeps its path. Empty wrappers and
//! decorations are already left out by [`crate::prompt::compact_tree_text`].
//!
//! Positions ([`reflex_types::AxNode::frame`]), when the source read them,
//! are written as grid marks by [`crate::prompt::compact_tree_text`] and
//! count against the budget like any other text; pruning does not use
//! them. What the source did not read is not here.

use crate::prompt::compact_tree_text;
use reflex_types::{AxNode, AxTree};

/// The token budget of one rendered tree.
pub const TREE_TOKEN_BUDGET: usize = 3_000;

/// Bytes per token assumed for the budget: 3, the same high estimate as the
/// spend guard's (`worst_case_cost`), so the budget errs on the small side.
pub const BYTES_PER_TOKEN: usize = 3;

/// [`TREE_TOKEN_BUDGET`] in bytes.
pub const TREE_BUDGET_BYTES: usize = TREE_TOKEN_BUDGET * BYTES_PER_TOKEN;

/// The list heads tried when collapsing long lists, largest first.
pub const LIST_HEADS: &[usize] = &[20, 10, 5, 3];

/// A request word matching more elements than this does not protect them:
/// it does not single anything out ("message" in a chat, "reply" on every
/// row's button).
pub const MAX_WORD_HITS: usize = 8;

/// How many elements of a role the request names are kept, the first in
/// document order.
pub const ROLE_HEAD: usize = 6;

/// Request words that name a role, and the roles they name.
pub const ROLE_WORDS: &[(&str, &[&str])] = &[
    ("link", &["Link"]),
    ("links", &["Link"]),
    (
        "button",
        &["Button", "RadioButton", "PopUpButton", "MenuButton"],
    ),
    (
        "buttons",
        &["Button", "RadioButton", "PopUpButton", "MenuButton"],
    ),
    ("checkbox", &["CheckBox"]),
    ("tab", &["Tab", "RadioButton"]),
    ("tabs", &["Tab", "RadioButton"]),
    ("row", &["Row"]),
    ("rows", &["Row"]),
    ("field", &["TextField", "TextArea", "SearchField"]),
    ("heading", &["Heading"]),
    ("image", &["Image"]),
    ("folder", &["Row", "Cell"]),
];

/// The labels of the first [`ROLE_HEAD`] elements of each role a request
/// word names, lowercased: they protect those elements like request words.
fn role_words(root: &AxNode, words: &[String]) -> Vec<String> {
    let mut roles: Vec<&str> = Vec::new();
    for w in words {
        if let Some((_, r)) = ROLE_WORDS.iter().find(|(k, _)| k == w) {
            roles.extend(r.iter().copied());
        }
    }
    let mut out = Vec::new();
    for role in roles {
        let mut seen = 0;
        root.walk(&mut |n| {
            if seen < ROLE_HEAD && n.role == role {
                if let Some(l) = label(n, 3) {
                    seen += 1;
                    let l = l.to_lowercase();
                    if !out.contains(&l) {
                        out.push(l);
                    }
                }
            }
        });
    }
    out
}

/// What an element reads as: its title, description or value, else the
/// first of those inside it, `depth` levels down at most.
fn label(n: &AxNode, depth: usize) -> Option<String> {
    let value = if n.secure { None } else { n.value.as_ref() };
    if let Some(t) = [n.title.as_ref(), n.description.as_ref(), value]
        .into_iter()
        .flatten()
        .find(|t| t.trim().chars().count() >= 2)
    {
        return Some(t.trim().to_owned());
    }
    if depth == 0 {
        return None;
    }
    n.children.iter().find_map(|c| label(c, depth - 1))
}

/// The role of the line that stands for collapsed children.
pub const ELIDED_ROLE: &str = "Elided";

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "into", "onto", "that", "this", "then", "than", "open",
    "make", "new", "please", "can", "you", "all", "app", "set", "put", "get", "add", "use", "show",
    "find", "click", "press", "type", "called", "named", "about", "what", "where", "when", "it's",
];

/// The words of a request that protect matching elements: lowercased runs
/// of letters and digits, three characters or more, common words left out.
pub fn request_words(request: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in request
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
    {
        if w.chars().count() >= 3 && !STOPWORDS.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// What [`budget_tree_text`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budgeted {
    /// The rendered tree.
    pub text: String,
    /// The list head used (`None`: no list was collapsed).
    pub list_head: Option<usize>,
    /// Elements left out, collapsed lists and dropped subtrees together.
    pub left_out: usize,
}

fn hits_word(n: &AxNode, w: &str) -> bool {
    let value = if n.secure { None } else { n.value.as_ref() };
    [
        n.title.as_ref(),
        value,
        n.identifier.as_ref(),
        n.description.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|t| t.to_lowercase().contains(w))
}

fn hits(n: &AxNode, words: &[String]) -> bool {
    words.iter().any(|w| hits_word(n, w))
}

fn count_hits(n: &AxNode, w: &str) -> usize {
    usize::from(hits_word(n, w)) + n.children.iter().map(|c| count_hits(c, w)).sum::<usize>()
}

/// The words that single out at most [`MAX_WORD_HITS`] elements of `root`.
fn distinctive(root: &AxNode, words: &[String]) -> Vec<String> {
    words
        .iter()
        .filter(|w| (1..=MAX_WORD_HITS).contains(&count_hits(root, w)))
        .cloned()
        .collect()
}

/// Marks, in preorder, which nodes must stay: protected ones and their
/// ancestors. Returns whether this subtree holds a protected node.
fn mark(n: &AxNode, words: &[String], keep: &mut Vec<bool>) -> bool {
    mark_in(n, words, keep, Menus::default())
}

/// Where a node is with respect to menus: under the menu bar (its menus
/// are the app's, kept or cut like anything else), or inside a menu open
/// elsewhere (a context menu: every item is kept, since the next step
/// picks one of them).
#[derive(Debug, Clone, Copy, Default)]
struct Menus {
    in_bar: bool,
    in_open_menu: bool,
}

impl Menus {
    fn enter(self, n: &AxNode) -> Self {
        let role = n.role.strip_prefix("AX").unwrap_or(&n.role);
        let in_bar = self.in_bar || role.eq_ignore_ascii_case("MenuBar");
        Menus {
            in_bar,
            in_open_menu: self.in_open_menu || (!in_bar && role.eq_ignore_ascii_case("Menu")),
        }
    }
}

fn mark_in(n: &AxNode, words: &[String], keep: &mut Vec<bool>, menus: Menus) -> bool {
    let menus = menus.enter(n);
    let at = keep.len();
    keep.push(false);
    let mut any = n.focused || n.selected || menus.in_open_menu || hits(n, words);
    for c in &n.children {
        any |= mark_in(c, words, keep, menus);
    }
    keep[at] = any;
    any
}

fn size(n: &AxNode) -> usize {
    1 + n.children.iter().map(size).sum::<usize>()
}

fn elided(count: usize) -> AxNode {
    let mut n = AxNode::new(ELIDED_ROLE);
    n.title = Some(format!("{count} more"));
    n
}

/// Collapses every list longer than `head` (plus one) to its first `head`
/// children and its protected ones, with one `Elided` line for the rest.
/// Returns the number of elements left out.
fn collapse(n: &mut AxNode, head: usize, words: &[String]) -> usize {
    collapse_in(n, head, words, Menus::default())
}

fn collapse_in(n: &mut AxNode, head: usize, words: &[String], menus: Menus) -> usize {
    let menus = menus.enter(n);
    let mut left_out = 0;
    // An open context menu is never shortened.
    if n.children.len() > head + 1 && !menus.in_open_menu {
        let mut kept = Vec::new();
        let mut dropped = 0;
        for (i, c) in std::mem::take(&mut n.children).into_iter().enumerate() {
            let mut probe = Vec::new();
            if i < head || mark(&c, words, &mut probe) {
                kept.push(c);
            } else {
                dropped += size(&c);
            }
        }
        if dropped > 0 {
            kept.push(elided(dropped));
        }
        n.children = kept;
        left_out += dropped;
    }
    for c in &mut n.children {
        left_out += collapse_in(c, head, words, menus);
    }
    left_out
}

/// Keeps protected nodes and unprotected nodes whose preorder index is
/// below `cutoff`. Returns the number of elements dropped.
fn cut_after(n: &mut AxNode, keep: &[bool], cutoff: usize, at: &mut usize) -> usize {
    let mut dropped = 0;
    let mut kept = Vec::new();
    for mut c in std::mem::take(&mut n.children) {
        let index = *at;
        let span = size(&c);
        if keep[index] || index < cutoff {
            *at += 1;
            dropped += cut_after(&mut c, keep, cutoff, at);
            kept.push(c);
        } else {
            *at += span;
            dropped += span;
        }
    }
    n.children = kept;
    dropped
}

fn render(tree: &AxTree) -> String {
    compact_tree_text(tree, usize::MAX)
}

/// Renders `tree` compactly within `max_bytes`, pruning as the module
/// documentation says. Secure values are scrubbed first. When even the
/// protected elements alone do not fit, they are all still written: the
/// caller's block limit is the last bound.
pub fn budget_tree_text(tree: &AxTree, words: &[String], max_bytes: usize) -> Budgeted {
    budget_tree(tree, words, max_bytes).0
}

/// [`budget_tree_text`] and the pruned tree it rendered (secure values
/// scrubbed), so a caller can tell which element each line is.
pub(crate) fn budget_tree(tree: &AxTree, words: &[String], max_bytes: usize) -> (Budgeted, AxTree) {
    let mut tree = tree.clone();
    tree.root.scrub_secure();
    let text = render(&tree);
    if text.len() <= max_bytes {
        return (
            Budgeted {
                text,
                list_head: None,
                left_out: 0,
            },
            tree,
        );
    }
    let mut protecting = distinctive(&tree.root, words);
    for w in role_words(&tree.root, words) {
        if !protecting.contains(&w) {
            protecting.push(w);
        }
    }
    let words = &protecting[..];
    let mut best = None;
    for &head in LIST_HEADS {
        let mut t = tree.clone();
        let left_out = collapse(&mut t.root, head, words);
        let text = render(&t);
        if text.len() <= max_bytes {
            return (
                Budgeted {
                    text,
                    list_head: Some(head),
                    left_out,
                },
                t,
            );
        }
        best = Some((t, head, left_out));
    }
    let (collapsed, head, collapsed_out) = best.expect("LIST_HEADS is not empty");
    let mut keep = Vec::new();
    mark(&collapsed.root, words, &mut keep);
    keep[0] = true;
    let attempt = |cutoff: usize| {
        let mut t = collapsed.clone();
        let mut at = 1;
        let dropped = cut_after(&mut t.root, &keep, cutoff, &mut at);
        let mut text = render(&t);
        if dropped > 0 {
            text.push_str(&format!("... {dropped} more elements left out\n"));
        }
        (text, dropped, t)
    };
    // The largest cutoff that fits: binary search over preorder indexes.
    let (mut lo, mut hi) = (1, keep.len());
    let mut found = attempt(1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let attempt_mid = attempt(mid);
        if attempt_mid.0.len() <= max_bytes {
            found = attempt_mid;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    (
        Budgeted {
            text: found.0,
            list_head: Some(head),
            left_out: collapsed_out + found.1,
        },
        found.2,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_skip_short_and_common_ones() {
        assert_eq!(
            request_words("Open the note called Groceries in Notes, please"),
            vec!["note", "groceries", "notes"]
        );
    }
}
