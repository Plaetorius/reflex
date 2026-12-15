//! The predicate evaluator: pure functions from a [`Predicate`] and an
//! [`AxTree`] to a verdict, with no I/O and no model.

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
/// part is. The value of a secure node is never included, even if a source
/// failed to scrub it; long on-screen text is shortened.
///
/// The expected text of a value comparison whose element is secure is
/// replaced by `<redacted>` too: such an operand is a guess at a secret
/// (`value(id=password) == {password}`), so it is not written either.
pub fn explain(predicate: &Predicate, tree: &AxTree) -> String {
    // Redaction never changes a verdict: a comparison on a secure element
    // is false whatever its text.
    let safe = redact(predicate, tree);
    if eval(&safe, tree) {
        return format!("{safe}: holds");
    }
    why_false(&safe, tree)
}

/// Placeholder for an operand compared against a secure element.
const REDACTED: &str = "<redacted>";

/// `predicate` with the text of every comparison against a secure element
/// replaced by [`REDACTED`].
fn redact(predicate: &Predicate, tree: &AxTree) -> Predicate {
    let hidden = || REDACTED.to_owned();
    match predicate {
        Predicate::FocusedValue { op, .. }
            if tree.root.focused_node().is_some_and(|n| n.secure) =>
        {
            Predicate::FocusedValue {
                op: *op,
                text: hidden(),
            }
        }
        Predicate::Value { target, op, .. } if tree.root.find(target).is_some_and(|n| n.secure) => {
            Predicate::Value {
                target: target.clone(),
                op: *op,
                text: hidden(),
            }
        }
        Predicate::All(parts) => Predicate::All(parts.iter().map(|p| redact(p, tree)).collect()),
        Predicate::Any(parts) => Predicate::Any(parts.iter().map(|p| redact(p, tree)).collect()),
        Predicate::Not(inner) => Predicate::Not(Box::new(redact(inner, tree))),
        other => other.clone(),
    }
}

fn why_false(predicate: &Predicate, tree: &AxTree) -> String {
    match predicate {
        Predicate::Focused(sel) => {
            let seen = match tree.root.focused_node() {
                Some(node) => format!("focus is on {}", describe(node)),
                None => "nothing has focus".to_owned(),
            };
            format!("expected focus on ({sel}), but {seen}")
        }
        Predicate::Exists(sel) => {
            let all = tree.root.find_all(sel).len();
            match sel.index {
                Some(i) if all > 0 => {
                    format!("expected a match at index {i} for ({sel}), but only {all} match")
                }
                _ => format!("expected an element matching ({sel}), but none matches"),
            }
        }
        Predicate::Frontmost(app) => {
            if !tree.app.as_str().eq_ignore_ascii_case(app.as_str()) {
                format!(
                    "expected {app} to be frontmost, but the tree belongs to {}",
                    tree.app
                )
            } else {
                format!("expected {app} to be frontmost, but it is not")
            }
        }
        Predicate::WindowTitle { op, text } => match &tree.window_title {
            Some(title) => format!(
                "expected window title {} {}, but it is {}",
                op_word(*op),
                quote(text),
                quote(title)
            ),
            None => format!(
                "expected window title {} {}, but there is no window title",
                op_word(*op),
                quote(text)
            ),
        },
        Predicate::FocusedValue { op, text } => {
            let expected = format!(
                "expected the focused value {} {}",
                op_word(*op),
                quote(text)
            );
            match tree.root.focused_node() {
                None => format!("{expected}, but nothing has focus"),
                Some(node) if node.secure => format!(
                    "{expected}, but the focused element {} is secure and its value is never read",
                    describe(node)
                ),
                Some(node) => format!(
                    "{expected}, but {} has value {}",
                    describe(node),
                    quote(node.value.as_deref().unwrap_or(""))
                ),
            }
        }
        Predicate::Value { target, op, text } => {
            let expected = format!(
                "expected the value of ({target}) {} {}",
                op_word(*op),
                quote(text)
            );
            match tree.root.find(target) {
                None => format!("{expected}, but no element matches"),
                Some(node) if node.secure => format!(
                    "{expected}, but {} is secure and its value is never read",
                    describe(node)
                ),
                Some(node) => format!(
                    "{expected}, but it is {}",
                    quote(node.value.as_deref().unwrap_or(""))
                ),
            }
        }
        Predicate::Count { target, op, n } => format!(
            "expected the number of elements matching ({target}) {} {n}, but it is {}",
            cmp_word(*op),
            tree.root.find_all(target).len()
        ),
        Predicate::ChildCount { target, op, n } => {
            let expected = format!(
                "expected the child count of ({target}) {} {n}",
                cmp_word(*op)
            );
            match tree.root.find(target) {
                None => format!(
                    "{expected}, but no element matches (a missing element satisfies nothing)"
                ),
                Some(node) => format!("{expected}, but it is {}", node.children.len()),
            }
        }
        Predicate::All(parts) => {
            let failing: Vec<String> = parts
                .iter()
                .filter(|p| !eval(p, tree))
                .map(|p| why_false(p, tree))
                .collect();
            format!("not all of: {}", failing.join("; "))
        }
        Predicate::Any(parts) if parts.is_empty() => "an empty 'any' is never true".to_owned(),
        Predicate::Any(parts) => {
            let all: Vec<String> = parts.iter().map(|p| why_false(p, tree)).collect();
            format!("none of: {}", all.join("; "))
        }
        Predicate::Not(inner) => format!("expected not ({inner}), but it holds"),
    }
}

/// Role, identifier and title of a node. Never its value.
fn describe(node: &AxNode) -> String {
    let mut out = node.role.clone();
    if let Some(id) = &node.identifier {
        out.push_str(&format!(" id={}", quote(id)));
    }
    if let Some(title) = &node.title {
        out.push_str(&format!(" title={}", quote(title)));
    }
    if node.secure {
        out.push_str(" (secure)");
    }
    out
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
