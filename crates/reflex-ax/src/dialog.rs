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
/// user's content) and the context is `None`, unless it shows every mark
/// of a document window ([`looks_like_main_window`]).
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

/// The title bar buttons a document window has, each enabled: close,
/// minimize, and zoom or full screen. A modal dialog has no enabled
/// minimize button (a modal session blocks it).
fn has_document_title_bar(window: &AxNode) -> bool {
    let enabled = |subroles: &[&str]| {
        window
            .children
            .iter()
            .any(|c| c.enabled && bare_role(&c.role) == "Button" && subrole_in(c, subroles))
    };
    enabled(&["CloseButton"])
        && enabled(&["MinimizeButton"])
        && enabled(&["ZoomButton", "FullScreenButton"])
}

/// A window with subrole `Dialog` that is provably an app's main document
/// window, not a dialog: it has a toolbar and a document title bar (close,
/// minimize and zoom or full screen, all enabled), and no sheet, alert or
/// other dialog among its children. Any doubt (a floating window, a
/// missing or disabled button, a sheet) answers false.
fn looks_like_main_window(window: &AxNode) -> bool {
    is_window(window)
        && subrole_in(window, &["Dialog"])
        && has_document_title_bar(window)
        && window
            .children
            .iter()
            .any(|c| bare_role(&c.role) == "Toolbar")
        && !window.children.iter().any(is_dialog)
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
///   app's main window (Notes, Calendar), whose text is the user's. The one
///   exception: a `Dialog` window with a toolbar, an enabled close,
///   minimize and zoom (or full screen) button, and no sheet or other
///   dialog among its children is a document window: `Some("")`.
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
    if let Some(window) = decides.filter(|n| !is_dialog(n)) {
        return looks_like_main_window(window).then(String::new);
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

    fn button(subrole: &str) -> AxNode {
        node("Button", Some(subrole), None)
    }

    /// Notes: App > Window(Dialog) > [close, minimize, full screen,
    /// Toolbar, TextArea, `extra`...].
    fn notes(extra: Vec<AxNode>) -> AxNode {
        let mut kids = vec![
            button("CloseButton"),
            button("MinimizeButton"),
            button("FullScreenButton"),
            with(
                node("Toolbar", None, None),
                vec![node("Button", None, Some("New Note"))],
            ),
            node("TextArea", None, None),
        ];
        kids.extend(extra);
        with(
            node("Application", None, Some("Notes")),
            vec![with(node("Window", Some("Dialog"), Some("Notes")), kids)],
        )
    }

    #[test]
    fn a_main_window_with_subrole_dialog_is_empty_context() {
        assert_eq!(
            dialog_context(&notes(vec![]), Some(&[0, 4])).as_deref(),
            Some("")
        );
        assert_eq!(
            dialog_context(&notes(vec![]), Some(&[0, 3, 0])).as_deref(),
            Some("")
        );
    }

    #[test]
    fn a_dialog_window_without_every_mark_of_a_main_window_stays_unknown() {
        // A modal dialog: minimize disabled.
        let mut modal = notes(vec![]);
        modal.children[0].children[1].enabled = false;
        assert_eq!(dialog_context(&modal, Some(&[0, 4])), None);
        // No toolbar, or a button missing.
        for gone in [3, 2, 0] {
            let mut t = notes(vec![]);
            t.children[0].children.remove(gone);
            assert_eq!(dialog_context(&t, Some(&[0, 3])), None, "without {gone}");
        }
        // A floating window with every mark is not trusted.
        let mut floating = notes(vec![]);
        floating.children[0].subrole = Some("FloatingWindow".into());
        assert_eq!(dialog_context(&floating, Some(&[0, 4])), None);
    }

    #[test]
    fn a_sheet_over_a_main_window_gives_its_text_and_blocks_the_rest() {
        let mut text = node("StaticText", None, None);
        text.value = Some("Delete this note?".into());
        let sheet = with(
            node("Sheet", None, None),
            vec![text, node("Button", None, Some("Delete"))],
        );
        let t = notes(vec![sheet]);
        assert_eq!(
            dialog_context(&t, Some(&[0, 5, 1])).as_deref(),
            Some("Delete this note?")
        );
        // Outside the sheet, the window is not a plain document window now.
        assert_eq!(dialog_context(&t, Some(&[0, 4])), None);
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
