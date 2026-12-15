//! One resolver for "where does this action land", shared by the engine
//! (which gates the node) and the macOS sink (which acts on it).
//!
//! Everything works on child-index paths over an [`AxNode`] tree, with the
//! walk order and selector semantics of [`AxNode::find`] /
//! [`AxNode::find_path`].

use reflex_types::{AxNode, AxTree, KeyChord, Selector, StepAction};

/// Visits every node in document order with its child-index path.
pub(crate) fn walk_paths<'a>(root: &'a AxNode, visit: &mut dyn FnMut(&[usize], &'a AxNode)) {
    fn go<'a>(
        node: &'a AxNode,
        path: &mut Vec<usize>,
        visit: &mut dyn FnMut(&[usize], &'a AxNode),
    ) {
        visit(path, node);
        for (i, child) in node.children.iter().enumerate() {
            path.push(i);
            go(child, path, visit);
            path.pop();
        }
    }
    go(root, &mut Vec::new(), visit);
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Strips a leading `AX` from a role.
pub(crate) fn bare_role(role: &str) -> &str {
    role.strip_prefix("AX").unwrap_or(role)
}

fn role_in(node: &AxNode, roles: &[&str]) -> bool {
    let role = bare_role(&node.role);
    roles.iter().any(|r| role.eq_ignore_ascii_case(r))
}

/// Roles of text inputs.
const TEXT_INPUT_ROLES: &[&str] = &[
    "TextField",
    "TextArea",
    "SearchField",
    "ComboBox",
    "SecureTextField",
];

/// True for a text input, or any secure node.
pub(crate) fn is_text_input(node: &AxNode) -> bool {
    node.secure || role_in(node, TEXT_INPUT_ROLES)
}

/// True for a multi-line text area, where a newline in a value is data.
/// Only the platform role `TextArea` (`AXTextArea`) counts; a text field,
/// search field or combo box is single-line, and so is a secure field.
pub(crate) fn is_multiline_role(role: &str) -> bool {
    bare_role(role).eq_ignore_ascii_case("TextArea")
}

/// Roles a `return` or `space` press activates when they have focus.
const ACTIVATABLE_ROLES: &[&str] = &[
    "Button",
    "CheckBox",
    "RadioButton",
    "PopUpButton",
    "MenuButton",
    "MenuItem",
    "Link",
    "DisclosureTriangle",
];

/// Rows and items a `choose` picks, before falling back to any titled node.
const CHOICE_ROLES: &[&str] = &["Row", "Cell", "MenuItem", "Outline", "ListItem"];

/// The path of the item a `choose` with this label picks: the first row-like
/// node titled `label` in document order, else the first node with that
/// title.
pub(crate) fn choice_path(root: &AxNode, label: &str) -> Option<Vec<usize>> {
    let mut row = None;
    let mut any = None;
    walk_paths(root, &mut |path, n| {
        if n.title.as_deref().is_some_and(|t| same_text(t, label)) {
            if row.is_none() && role_in(n, CHOICE_ROLES) {
                row = Some(path.to_vec());
            }
            if any.is_none() {
                any = Some(path.to_vec());
            }
        }
    });
    row.or(any)
}

/// The path of the focused node: the last focused node in document order,
/// the same node [`AxNode::focused_node`] returns.
pub(crate) fn focused_path(root: &AxNode) -> Option<Vec<usize>> {
    let mut found = None;
    walk_paths(root, &mut |path, n| {
        if n.focused {
            found = Some(path.to_vec());
        }
    });
    found
}

/// What kind of target an action has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetKind {
    /// An element named by a selector or a label: `ax_press`, `ax_focus`,
    /// `ax_set`, `click`, `choose`.
    Element,
    /// The focused element: `press`, `type`.
    Focused,
    /// No element: `call`, `open`, `launch`, `quit`, `scroll`.
    None,
}

pub(crate) fn target_kind(action: &StepAction) -> TargetKind {
    match action {
        StepAction::AxPress(_)
        | StepAction::AxFocus(_)
        | StepAction::AxSet { .. }
        | StepAction::Click(_)
        | StepAction::Choose(_) => TargetKind::Element,
        StepAction::Press(_) | StepAction::Type(_) => TargetKind::Focused,
        StepAction::Call { .. }
        | StepAction::Open(_)
        | StepAction::Launch(_)
        | StepAction::Quit(_)
        | StepAction::Scroll { .. } => TargetKind::None,
    }
}

/// The selector of an element-targeting action, when it has one.
pub(crate) fn selector_of(action: &StepAction) -> Option<&Selector> {
    match action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. } => Some(s),
        _ => None,
    }
}

/// Where the action lands in `root`: the path of the node.
pub(crate) fn landing_path(root: &AxNode, action: &StepAction) -> Option<Vec<usize>> {
    match action {
        StepAction::Choose(label) => choice_path(root, label),
        StepAction::Press(_) | StepAction::Type(_) => focused_path(root),
        other => {
            let sel = selector_of(other)?;
            // An empty selector would match the root: never a target.
            if sel.is_empty() {
                return None;
            }
            root.find_path(sel)
        }
    }
}

/// A selector that, in `root`, addresses exactly the node at `path` and
/// pins its identity: the node's own role, title and identifier, and the
/// index of the node among the nodes that match those.
///
/// A sink resolving it with [`AxNode::find`] semantics can only act on a
/// node with that role, title and identifier: when the element was renamed
/// or replaced after the gate judged it, the selector no longer matches.
pub(crate) fn pinned_selector(root: &AxNode, path: &[usize]) -> Option<Selector> {
    let node = root.at_path(path)?;
    let mut sel = Selector {
        role: Some(node.role.clone()).filter(|r| !r.is_empty()),
        title: node.title.clone().filter(|t| !t.trim().is_empty()),
        title_contains: None,
        identifier: node.identifier.clone().filter(|i| !i.is_empty()),
        index: None,
    };
    if sel.is_empty() {
        return None;
    }
    let mut position = None;
    let mut seen = 0usize;
    walk_paths(root, &mut |p, n| {
        if position.is_none() && sel.matches(n) {
            if p == path {
                position = Some(seen);
            }
            seen += 1;
        }
    });
    let position = position?;
    sel.index = (position > 0).then_some(position);
    // The pinned selector must address the same node with `find_path`.
    (root.find_path(&sel).as_deref() == Some(path)).then_some(sel)
}

/// The action as the sink receives it: an element-targeting selector is
/// replaced by the pinned selector of the node the gate judged.
pub(crate) fn pinned_action(tree: &AxTree, action: &StepAction, path: &[usize]) -> StepAction {
    let Some(pinned) = pinned_selector(&tree.root, path) else {
        return action.clone();
    };
    match action {
        StepAction::AxPress(_) => StepAction::AxPress(pinned),
        StepAction::AxFocus(_) => StepAction::AxFocus(pinned),
        StepAction::Click(_) => StepAction::Click(pinned),
        StepAction::AxSet { value, .. } => StepAction::AxSet {
            target: pinned,
            value: value.clone(),
        },
        other => other.clone(),
    }
}

/// The label of the element a key press activates, when it is known: the
/// title of a focused button-like element for `return` or `space` with no
/// modifier. Otherwise `None`, the effect being unknown (a `return` in a
/// text field may submit through a default button the tree does not name).
pub(crate) fn press_label(chord: &str, focused: Option<&AxNode>) -> Option<String> {
    let k = chord.parse::<KeyChord>().ok()?;
    if k.mods.cmd || k.mods.ctrl || k.mods.alt {
        return None;
    }
    if !matches!(k.key.as_str(), "return" | "space") {
        return None;
    }
    let node = focused?;
    if is_text_input(node) || !role_in(node, ACTIVATABLE_ROLES) {
        return None;
    }
    node.title.clone()
}

/// Why a text the action would write is refused: a control character in
/// typed text, or in a value for a single-line field. In a multi-line text
/// area (`target_role` `TextArea`) a newline is data and is allowed; every
/// other control character is still refused. An unknown role counts as
/// single-line. The text itself is never quoted.
pub(crate) fn control_char_problem(
    action: &StepAction,
    target_role: Option<&str>,
) -> Option<String> {
    let (text, multiline, what) = match action {
        StepAction::Type(t) => (t.as_str(), false, "typed text"),
        StepAction::AxSet { value, .. } => (
            value.as_str(),
            target_role.is_some_and(is_multiline_role),
            "value",
        ),
        _ => return None,
    };
    let bad = text
        .chars()
        .find(|c| c.is_control() && !(multiline && *c == '\n'))?;
    Some(format!(
        "the {what} holds a control character (U+{:04X}); a newline, tab or escape would act as a \
         key press the gate never saw",
        u32::from(bad)
    ))
}

/// Roles of a container whose text explains what its buttons do.
const DIALOG_ROLES: &[&str] = &["Sheet", "Dialog", "Alert", "SystemDialog"];
/// Subroles that make a window a dialog or an alert.
const DIALOG_SUBROLES: &[&str] = &["Dialog", "SystemDialog", "Alert", "FloatingWindow"];
/// Longest context handed to the gate, in characters.
pub(crate) const CONTEXT_MAX_CHARS: usize = 400;

fn is_dialog(node: &AxNode) -> bool {
    role_in(node, DIALOG_ROLES)
        || node
            .subrole
            .as_deref()
            .is_some_and(|s| DIALOG_SUBROLES.contains(&bare_role(s)))
}

/// The gate's context for the node at `path` in `root`, by the contract
/// of `GateInput::context`: the text of the nearest dialog, sheet or alert
/// that encloses the node (the node itself included), or `""` when none
/// does. The text is the container's title, then the title or value of
/// every static text inside it, in document order, joined by newlines and
/// cut to [`CONTEXT_MAX_CHARS`]; a secure node and everything under it is
/// left out, and a container with no text gives its role. Without a path
/// (nothing focused) the target is unknown: `""` when the tree holds no
/// dialog at all, `None` when it holds one.
pub(crate) fn dialog_context(root: &AxNode, path: Option<&[usize]>) -> Option<String> {
    let Some(path) = path else {
        let mut any = false;
        walk_paths(root, &mut |_, n| any |= is_dialog(n));
        return (!any).then(String::new);
    };
    let mut chain = vec![root];
    let mut node = root;
    for &i in path {
        node = node.children.get(i)?;
        chain.push(node);
    }
    let Some(dialog) = chain.into_iter().rev().find(|n| is_dialog(n)) else {
        return Some(String::new());
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = dialog
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        parts.push(t.to_owned());
    }
    fn texts(n: &AxNode, parts: &mut Vec<String>) {
        if n.secure {
            return;
        }
        if bare_role(&n.role) == "StaticText" {
            let t = n.value.as_deref().or(n.title.as_deref()).map(str::trim);
            if let Some(t) = t.filter(|t| !t.is_empty()) {
                parts.push(t.to_owned());
            }
        }
        for c in &n.children {
            texts(c, parts);
        }
    }
    for c in &dialog.children {
        texts(c, &mut parts);
    }
    if parts.is_empty() {
        parts.push(bare_role(&dialog.role).to_owned());
    }
    Some(parts.join("\n").chars().take(CONTEXT_MAX_CHARS).collect())
}
