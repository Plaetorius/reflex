//! The predicate evaluator: pure functions from a [`Predicate`] and an
//! [`AxTree`] to a verdict, with no I/O and no model.

use crate::record::{identifier_is_safe_to_record, ShownTexts};
use reflex_types::{AxNode, AxTree, Predicate, Selector};

/// Longest piece of on-screen text quoted in an [`explain`] message, in
/// characters. Longer text is cut and ends with `...`.
const MAX_QUOTE: usize = 80;

/// Evaluates `predicate` on `tree`. Pure: no I/O, no clock, no model.
///
/// Rules per variant:
///
/// - `Focused(sel)`: the tree's focused node ([`AxNode::focused_node`])
///   matches the selector. When the selector has an `index`, the focused node
///   must be that indexed match.
/// - `Exists(sel)`: [`AxNode::find`] returns a node (the index is honoured).
/// - `Frontmost(app)`: the tree is marked frontmost and its app equals `app`,
///   ignoring case.
/// - `WindowTitle`: the window title, or empty text when there is none,
///   compares true.
/// - `FocusedValue`: the focused node's value compares true. False when
///   nothing has focus or the focused node is secure.
/// - `Value`: the value of the addressed node compares true. False when the
///   node is missing or secure: a secure value is never read.
/// - `Count`: the number of nodes matching the selector, index ignored.
/// - `ChildCount`: the number of children of the addressed node. **False
///   when the node is missing, whatever the comparison**: a missing element
///   satisfies nothing, so `list.count > 0` and `list.count == 0` are both
///   false when there is no list.
/// - `All` is true when every part is (an empty `All` is true), `Any` when
///   one part is (an empty `Any` is false), `Not` negates.
///
/// A node with no value compares as empty text. Text comparisons follow
/// [`reflex_types::TextOp::test`], so an empty right side never satisfies
/// `contains` or `starts_with`. Render a predicate
/// ([`Predicate::render`]) before evaluating it.
pub fn eval(predicate: &Predicate, tree: &AxTree) -> bool {
    match predicate {
        Predicate::Focused(sel) => focused_matches(sel, tree),
        Predicate::Exists(sel) => tree.root.find(sel).is_some(),
        Predicate::Frontmost(app) => {
            tree.frontmost && tree.app.as_str().eq_ignore_ascii_case(app.as_str())
        }
        Predicate::WindowTitle { op, text } => {
            op.test(tree.window_title.as_deref().unwrap_or(""), text)
        }
        Predicate::FocusedValue { op, text } => match tree.root.focused_node() {
            Some(node) => readable_value(node).is_some_and(|v| op.test(v, text)),
            None => false,
        },
        Predicate::Value { target, op, text } => match tree.root.find(target) {
            Some(node) => readable_value(node).is_some_and(|v| op.test(v, text)),
            None => false,
        },
        Predicate::Count { target, op, n } => op.test(tree.root.find_all(target).len(), *n),
        Predicate::ChildCount { target, op, n } => match tree.root.find(target) {
            Some(node) => op.test(node.children.len(), *n),
            None => false,
        },
        Predicate::All(parts) => parts.iter().all(|p| eval(p, tree)),
        Predicate::Any(parts) => parts.iter().any(|p| eval(p, tree)),
        Predicate::Not(inner) => !eval(inner, tree),
    }
}

/// True when `tree` proves `predicate` true: what a checker may pass on.
///
/// On a complete tree this is [`eval`]. On a partial tree
/// ([`AxTree::partial`]) something cut away could change the answer, so only
/// what the nodes present show counts:
///
/// - proven when true: `exists(..)` (a match present stays a match, and an
///   indexed one only moves later), `focused(..)` without an index,
///   `window.title`, `frontmost`, `focused.value` and `value(..)` of a node
///   present;
/// - a comparison `== ""` on a value counts only when the value was read:
///   a node whose value is `Some("")` was read and is empty, while `None`
///   means not read (secure, or the read failed), which proves nothing;
///   `window.title == ""` proves nothing, since no title cannot be told
///   apart from a failed read;
/// - never proven: `count`, `child_count`, `focused(..)` with an index, and
///   anything under `!`, since they need absence or a complete count;
/// - `&&` when every part is proven, `||` when one part is.
///
/// `value(..)` reads the first match in the tree as read; when an earlier
/// match was cut away the full tree's first match is a different node. A
/// selector that names one element (an identifier) avoids that.
pub fn proven(predicate: &Predicate, tree: &AxTree) -> bool {
    if tree.partial {
        proven_on_partial(predicate, tree)
    } else {
        eval(predicate, tree)
    }
}

fn proven_on_partial(predicate: &Predicate, tree: &AxTree) -> bool {
    let empty_equals = |op: &reflex_types::TextOp, text: &str| {
        matches!(op, reflex_types::TextOp::Equals) && text.is_empty()
    };
    match predicate {
        Predicate::Exists(_) | Predicate::Frontmost(_) => eval(predicate, tree),
        Predicate::Focused(sel) => sel.index.is_none() && eval(predicate, tree),
        Predicate::WindowTitle { op, text } => !empty_equals(op, text) && eval(predicate, tree),
        // A value that was not read is unknown, never the empty text.
        Predicate::FocusedValue { op, text } => {
            eval(predicate, tree)
                && (!empty_equals(op, text)
                    || tree.root.focused_node().is_some_and(|n| n.value.is_some()))
        }
        Predicate::Value { target, op, text } => {
            eval(predicate, tree)
                && (!empty_equals(op, text)
                    || tree.root.find(target).is_some_and(|n| n.value.is_some()))
        }
        Predicate::Count { .. } | Predicate::ChildCount { .. } | Predicate::Not(_) => false,
        Predicate::All(parts) => parts.iter().all(|p| proven_on_partial(p, tree)),
        Predicate::Any(parts) => parts.iter().any(|p| proven_on_partial(p, tree)),
    }
}

/// The value a predicate may compare: `None` for a secure node, whatever it
/// holds, and the empty text for a node with no value.
fn readable_value(node: &AxNode) -> Option<&str> {
    if node.secure {
        None
    } else {
        Some(node.value.as_deref().unwrap_or(""))
    }
}

fn focused_matches(sel: &Selector, tree: &AxTree) -> bool {
    let Some(focused) = tree.root.focused_node() else {
        return false;
    };
    if sel.index.is_some() {
        // The focused node must be the very node the indexed selector
        // addresses, not merely another match.
        tree.root
            .find(sel)
            .is_some_and(|target| std::ptr::eq(target, focused))
    } else {
        sel.matches(focused)
    }
}

/// A short account of a predicate's verdict on `tree`: what was expected and
/// what was seen, for failure reports.
///
/// When the predicate is false the text says why; when it is true the text
/// says so. For `All` only the failing parts are described, for `Any` every
/// part is. Long on-screen text is shortened.
///
/// Nothing secret is written:
/// - the value of a secure node never appears, even if a source failed to
///   scrub it;
/// - the text a value comparison expects (`value(...) == x`,
///   `focused.value == x`) never appears either, whatever the element is in
///   this tree: the operand may be a typed password, and the element may be
///   missing or have lost focus by the time the check fails. The printed form
///   is [`Predicate::redacted`].
///
/// The verdict itself is always computed on the original predicate.
pub fn explain(predicate: &Predicate, tree: &AxTree) -> String {
    explain_redacting(predicate, tree, &[])
}

/// [`explain`], and in addition every text that contains one of `secrets`
/// is replaced by `<redacted>`: in the printed predicate (see
/// [`Predicate::redacted_of`]) and in text read from the screen (a window
/// title, a title, a non-secure value). Use it when the step typed a secret,
/// which may have landed in an ordinary field.
pub fn explain_redacting(predicate: &Predicate, tree: &AxTree, secrets: &[&str]) -> String {
    let texts = ShownTexts::of(tree);
    let mut shown = predicate.redacted_of(secrets);
    hide_unsafe_ids(&mut shown, &texts);
    let x = Explainer {
        tree,
        secrets,
        shown: texts,
    };
    if eval(predicate, tree) {
        return format!("{shown}: holds");
    }
    x.why_false(predicate, &shown)
}

/// Replaces every selector identifier in `p` that may not be recorded (see
/// [`identifier_is_safe_to_record`]) with the redaction marker. Printing
/// only: lookups use the original predicate.
fn hide_unsafe_ids(p: &mut Predicate, texts: &ShownTexts) {
    let hide = |sel: &mut Selector| {
        if let Some(id) = &sel.identifier {
            if !identifier_is_safe_to_record(id, texts) {
                sel.identifier = Some(REDACTED.to_owned());
            }
        }
    };
    match p {
        Predicate::Focused(sel) | Predicate::Exists(sel) => hide(sel),
        Predicate::Value { target, .. }
        | Predicate::Count { target, .. }
        | Predicate::ChildCount { target, .. } => hide(target),
        Predicate::All(ps) | Predicate::Any(ps) => {
            ps.iter_mut().for_each(|p| hide_unsafe_ids(p, texts))
        }
        Predicate::Not(inner) => hide_unsafe_ids(inner, texts),
        Predicate::Frontmost(_)
        | Predicate::WindowTitle { .. }
        | Predicate::FocusedValue { .. } => {}
    }
}

/// Placeholder for hidden text.
const REDACTED: &str = "<redacted>";

struct Explainer<'a> {
    tree: &'a AxTree,
    secrets: &'a [&'a str],
    /// The tree's texts, to keep identifiers built from them out.
    shown: ShownTexts,
}

impl Explainer<'_> {
    /// On-screen text, quoted, with any secret hidden.
    fn screen(&self, text: &str) -> String {
        if self
            .secrets
            .iter()
            .any(|s| !s.is_empty() && text.contains(s))
        {
            REDACTED.to_owned()
        } else {
            quote(text)
        }
    }

    /// Role, identifier and title of a node. Never its value, and the
    /// identifier only when [`identifier_is_safe_to_record`] allows it.
    fn describe(&self, node: &AxNode) -> String {
        let mut out = node.role.clone();
        if let Some(id) = &node.identifier {
            if identifier_is_safe_to_record(id, &self.shown) {
                out.push_str(&format!(" id={}", self.screen(id)));
            }
        }
        if let Some(title) = &node.title {
            out.push_str(&format!(" title={}", self.screen(title)));
        }
        if node.secure {
            out.push_str(" (secure)");
        }
        out
    }

    /// Why `orig` is false. `shown` is the same predicate redacted for
    /// printing: lookups use `orig`, text uses `shown`.
    fn why_false(&self, orig: &Predicate, shown: &Predicate) -> String {
        let tree = self.tree;
        match (orig, shown) {
            (Predicate::Focused(_), Predicate::Focused(sel)) => {
                let seen = match tree.root.focused_node() {
                    Some(node) => format!("focus is on {}", self.describe(node)),
                    None => "nothing has focus".to_owned(),
                };
                format!("expected focus on ({sel}), but {seen}")
            }
            (Predicate::Exists(target), Predicate::Exists(sel)) => {
                let all = tree.root.find_all(target).len();
                match target.index {
                    Some(i) if all > 0 => {
                        format!("expected a match at index {i} for ({sel}), but only {all} match")
                    }
                    _ => format!("expected an element matching ({sel}), but none matches"),
                }
            }
            (Predicate::Frontmost(app), _) => {
                if !tree.app.as_str().eq_ignore_ascii_case(app.as_str()) {
                    format!(
                        "expected {app} to be frontmost, but the tree belongs to {}",
                        tree.app
                    )
                } else {
                    format!("expected {app} to be frontmost, but it is not")
                }
            }
            (Predicate::WindowTitle { .. }, Predicate::WindowTitle { op, text }) => {
                let expected = format!(
                    "expected window title {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match &tree.window_title {
                    Some(title) => format!("{expected}, but it is {}", self.screen(title)),
                    None => format!("{expected}, but there is no window title"),
                }
            }
            (Predicate::FocusedValue { .. }, Predicate::FocusedValue { op, text }) => {
                let expected = format!(
                    "expected the focused value {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match tree.root.focused_node() {
                    None => format!("{expected}, but nothing has focus"),
                    Some(node) if node.secure => format!(
                        "{expected}, but the focused element {} is secure and its value is never read",
                        self.describe(node)
                    ),
                    Some(node) => format!(
                        "{expected}, but {} has value {}",
                        self.describe(node),
                        self.screen(node.value.as_deref().unwrap_or(""))
                    ),
                }
            }
            (
                Predicate::Value { target, .. },
                Predicate::Value {
                    target: sel,
                    op,
                    text,
                },
            ) => {
                let expected = format!(
                    "expected the value of ({sel}) {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match tree.root.find(target) {
                    None => format!("{expected}, but no element matches"),
                    Some(node) if node.secure => format!(
                        "{expected}, but {} is secure and its value is never read",
                        self.describe(node)
                    ),
                    Some(node) => format!(
                        "{expected}, but it is {}",
                        self.screen(node.value.as_deref().unwrap_or(""))
                    ),
                }
            }
            (Predicate::Count { target, .. }, Predicate::Count { target: sel, op, n }) => format!(
                "expected the number of elements matching ({sel}) {} {n}, but it is {}",
                cmp_word(*op),
                tree.root.find_all(target).len()
            ),
            (
                Predicate::ChildCount { target, .. },
                Predicate::ChildCount { target: sel, op, n },
            ) => {
                let expected = format!("expected the child count of ({sel}) {} {n}", cmp_word(*op));
                match tree.root.find(target) {
                    None => format!(
                        "{expected}, but no element matches (a missing element satisfies nothing)"
                    ),
                    Some(node) => format!("{expected}, but it is {}", node.children.len()),
                }
            }
            (Predicate::All(parts), Predicate::All(shown_parts)) => {
                let failing: Vec<String> = parts
                    .iter()
                    .zip(shown_parts)
                    .filter(|(p, _)| !eval(p, tree))
                    .map(|(p, s)| self.why_false(p, s))
                    .collect();
                format!("not all of: {}", failing.join("; "))
            }
            (Predicate::Any(parts), _) if parts.is_empty() => {
                "an empty 'any' is never true".to_owned()
            }
            (Predicate::Any(parts), Predicate::Any(shown_parts)) => {
                let all: Vec<String> = parts
                    .iter()
                    .zip(shown_parts)
                    .map(|(p, s)| self.why_false(p, s))
                    .collect();
                format!("none of: {}", all.join("; "))
            }
            (Predicate::Not(_), Predicate::Not(inner)) => {
                format!("expected not ({inner}), but it holds")
            }
            // `redacted_of` keeps the shape, so the arms above cover every
            // pair; this only guards against a future change there.
            (_, shown) => format!("{shown} is false"),
        }
    }
}

/// An operand from the printed predicate: the marker as it is, other text
/// quoted.
fn shown_text(text: &str) -> String {
    if text == REDACTED {
        REDACTED.to_owned()
    } else {
        quote(text)
    }
}

fn quote(text: &str) -> String {
    if text.chars().count() > MAX_QUOTE {
        let cut: String = text.chars().take(MAX_QUOTE).collect();
        format!("{:?}", format!("{cut}..."))
    } else {
        format!("{text:?}")
    }
}

fn op_word(op: reflex_types::TextOp) -> &'static str {
    match op {
        reflex_types::TextOp::Contains => "contains",
        reflex_types::TextOp::Equals => "==",
        reflex_types::TextOp::StartsWith => "starts_with",
    }
}

fn cmp_word(op: reflex_types::CmpOp) -> &'static str {
    use reflex_types::CmpOp;
    match op {
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
    }
}
