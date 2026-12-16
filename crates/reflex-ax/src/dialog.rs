//! The dialog text around an element, for the safety gate
//! (`reflex_types::GateInput::context`).
//!
//! One pure function over a tree, shared by the executor (which gates a
//! step on it) and the learner (which judges a recorded step the same way).
//! No I/O, no model.

use reflex_types::AxNode;

/// Roles of a container whose text explains what its buttons do.
const DIALOG_ROLES: &[&str] = &["Sheet", "Dialog", "Alert", "SystemDialog", "Popover"];
/// Subroles that make any node a dialog: system dialogs, alerts, and web
/// dialogs (`ApplicationDialog`, `ApplicationAlertDialog`).
const DIALOG_SUBROLES: &[&str] = &[
    "SystemDialog",
    "Alert",
    "ApplicationDialog",
    "ApplicationAlertDialog",
];
/// Window subroles that may name a dialog or the app's own main window:
/// Notes and Calendar give their main window subrole `Dialog`. The tree
/// does not say which window is the main one or which is modal, so such a
/// window is unknown: no text from it reaches the gate (it may be the
/// user's content) and the context is `None`, never `Some("")`.
const AMBIGUOUS_WINDOW_SUBROLES: &[&str] = &["Dialog", "FloatingWindow", "SystemFloatingWindow"];
/// Roles whose title and (non-secure) value are dialog text.
const TEXT_ROLES: &[&str] = &["StaticText", "TextArea", "Heading", "Group", "WebArea"];

/// Longest dialog text [`dialog_context`] gives, in characters. A dialog
/// with more text is unknown (`None`), never cut: a risk word past a cut
/// would be invisible while the context looked fully known.
pub const CONTEXT_CEILING_CHARS: usize = 20_000;

fn bare_role(role: &str) -> &str {
    role.strip_prefix("AX").unwrap_or(role)
}

fn role_in(node: &AxNode, roles: &[&str]) -> bool {
    let role = bare_role(&node.role);
    roles.iter().any(|r| role.eq_ignore_ascii_case(r))
}

fn subrole_in(node: &AxNode, subroles: &[&str]) -> bool {
    node.subrole
        .as_deref()
        .is_some_and(|s| subroles.contains(&bare_role(s)))
}

fn is_window(node: &AxNode) -> bool {
    bare_role(&node.role) == "Window"
}

/// A container whose text is a dialog's: a sheet, an alert, a system
/// dialog, a popover, a web dialog, or a non-window node with subrole
/// `Dialog` (a dialog inside a web area).
fn is_dialog(node: &AxNode) -> bool {
    role_in(node, DIALOG_ROLES)
        || subrole_in(node, DIALOG_SUBROLES)
        || (!is_window(node) && subrole_in(node, &["Dialog"]))
}

/// A window that may be a dialog or the main window (see
/// [`AMBIGUOUS_WINDOW_SUBROLES`]).
fn is_ambiguous_window(node: &AxNode) -> bool {
    is_window(node) && subrole_in(node, AMBIGUOUS_WINDOW_SUBROLES)
}

fn is_standard_window(node: &AxNode) -> bool {
    is_window(node)
        && node
            .subrole
            .as_deref()
            .is_some_and(|s| bare_role(s) == "StandardWindow")
}

/// The gate's context for the node at `path` (child indices from `root`),
/// by the contract of `reflex_types::GateInput::context`: `None` unknown,
/// `Some("")` read and in no dialog, `Some(text)` the dialog's text. The
/// gate fails closed on `None`, so `None` is given whenever the answer is
/// not certain:
///
/// - Nearest enclosing sheet, alert, system dialog, popover or web dialog
///   (the node itself included): its title, then the title and value of
///   every static text, text area, heading, group and web area inside it,
///   in document order, newline-joined. Secure nodes and everything under
///   them are left out; button titles are not text. No readable text, or
///   more than [`CONTEXT_CEILING_CHARS`]: `None`.
/// - No such container, and the node sits in a standard window (role
///   `Window`, subrole `StandardWindow`): `Some("")`.
/// - A window with subrole `Dialog`, `FloatingWindow` or
///   `SystemFloatingWindow` nearer than any dialog: `None`. It may be the
///   app's main window (Notes, Calendar), whose text is the user's.
/// - Anything else (no path, a path that leaves the tree, a window of
///   another kind or none, a tree without subroles): `None`. Modality is
///   not in the tree, so a window is only trusted when it says it is a
///   standard one.
///
/// The caller passes `None` for a tree read only in part
/// (`AxTree::partial`): the risk word may sit in the part not read. This
/// function does not see the tree's flags, only its nodes.
pub fn dialog_context(root: &AxNode, path: Option<&[usize]>) -> Option<String> {
    let path = path?;
    let mut chain = vec![root];
    let mut node = root;
    for &i in path {
        node = node.children.get(i)?;
        chain.push(node);
    }
    // The nearest container that decides: a dialog gives its text; a
    // window that may be either a dialog or the main window gives unknown.
    let decides = chain
        .iter()
        .rev()
        .find(|n| is_dialog(n) || is_ambiguous_window(n));
    if decides.is_some_and(|n| !is_dialog(n)) {
        return None;
    }
    let Some(dialog) = decides else {
        return chain
            .iter()
            .any(|n| is_standard_window(n))
            .then(String::new);
    };
    let mut parts: Vec<String> = Vec::new();
    let mut push = |t: Option<&str>| {
        if let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) {
            parts.push(t.to_owned());
        }
    };
    push(dialog.title.as_deref());
    fn texts(n: &AxNode, push: &mut dyn FnMut(Option<&str>)) {
        if n.secure {
            return;
        }
        if TEXT_ROLES.contains(&bare_role(&n.role)) {
            push(n.title.as_deref());
            push(n.value.as_deref());
        }
        for c in &n.children {
            texts(c, push);
        }
    }
    for c in &dialog.children {
        texts(c, &mut push);
    }
    let text = parts.join("\n");
    (!text.is_empty() && text.chars().count() <= CONTEXT_CEILING_CHARS).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, subrole: Option<&str>, title: Option<&str>) -> AxNode {
        AxNode {
            subrole: subrole.map(str::to_owned),
            title: title.map(str::to_owned),
            ..AxNode::new(role)
        }
    }

    fn with(mut n: AxNode, children: Vec<AxNode>) -> AxNode {
        n.children = children;
        n
    }

    /// App > Window(standard) > [Button "Save", Sheet "Delete?" > [Text,
    /// Secure, Button "Delete"]].
    fn tree() -> AxNode {
        let mut secret = node("TextField", None, Some("pw"));
        secret.secure = true;
        let mut text = node("StaticText", None, None);
        text.value = Some("This cannot be undone.".into());
        let sheet = with(
            node("Sheet", None, Some("Delete everything?")),
            vec![text, secret, node("Button", None, Some("Delete"))],
        );
        let window = with(
            node("Window", Some("StandardWindow"), Some("Doc")),
            vec![node("Button", None, Some("Save")), sheet],
        );
        with(node("Application", None, Some("App")), vec![window])
    }

    #[test]
    fn a_button_in_a_sheet_gets_the_sheet_text_without_buttons_or_secrets() {
        assert_eq!(
            dialog_context(&tree(), Some(&[0, 1, 2])).as_deref(),
            Some("Delete everything?\nThis cannot be undone.")
        );
    }

    #[test]
    fn a_standard_window_outside_any_dialog_is_empty_context() {
        assert_eq!(dialog_context(&tree(), Some(&[0, 0])).as_deref(), Some(""));
    }

    #[test]
    fn unknown_without_a_path_off_the_tree_or_in_an_ambiguous_window() {
        assert_eq!(dialog_context(&tree(), None), None);
        assert_eq!(dialog_context(&tree(), Some(&[0, 9])), None);
        let notes = with(
            node("Application", None, None),
            vec![with(
                node("Window", Some("Dialog"), Some("Notes")),
                vec![node("Button", None, Some("Delete"))],
            )],
        );
        assert_eq!(dialog_context(&notes, Some(&[0, 0])), None);
        // A window that does not say it is standard is not trusted either.
        let plain = with(
            node("Application", None, None),
            vec![with(
                node("Window", None, None),
                vec![node("Button", None, None)],
            )],
        );
        assert_eq!(dialog_context(&plain, Some(&[0, 0])), None);
    }

    #[test]
    fn a_dialog_with_too_much_text_is_unknown_never_cut() {
        let mut long = node("StaticText", None, None);
        long.value = Some("x".repeat(CONTEXT_CEILING_CHARS + 1));
        let t = with(
            node("Application", None, None),
            vec![with(
                node("Alert", None, None),
                vec![long, node("Button", None, Some("OK"))],
            )],
        );
        assert_eq!(dialog_context(&t, Some(&[0, 1])), None);
    }
}
