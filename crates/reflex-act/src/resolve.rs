//! One resolver for "where does this action land", shared by the engine
//! (which gates the node) and the macOS sink (which acts on it).
//!
//! Everything works on child-index paths over an [`AxNode`] tree, with the
//! walk order and selector semantics of [`AxNode::find`] /
//! [`AxNode::find_path`].

use reflex_types::{AxNode, AxTree, KeyChord, Predicate, Selector, StepAction};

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

/// Separates the levels of a menu command in a `choose` label:
/// `File > New Note` is the item "New Note" of the menu bar's "File" menu.
pub const MENU_SEPARATOR: &str = " > ";

/// The path of the menu item a menu command names (`File > New Note`,
/// levels split on [`MENU_SEPARATOR`]): the first level is a `MenuBarItem`
/// of the app's `MenuBar`, each next level a `MenuItem` inside the menu the
/// previous level opens (through its `Menu` child), compared without regard
/// to case or surrounding spaces. `None` when a level is missing: nothing
/// else is ever picked in its place.
pub(crate) fn menu_path(root: &AxNode, command: &str) -> Option<Vec<usize>> {
    let mut levels = command.split(MENU_SEPARATOR).map(str::trim);
    let first = levels.next()?;
    let bar = root
        .children
        .iter()
        .position(|c| role_in(c, &["MenuBar"]))?;
    let mut path = vec![bar];
    let mut node = &root.children[bar];
    let mut wanted: (&str, &[&str]) = (first, &["MenuBarItem"]);
    loop {
        // The item is a direct child, or a child of the `Menu` the parent
        // opens.
        let mut found = None;
        for (i, c) in node.children.iter().enumerate() {
            if is_titled(c, wanted.0, wanted.1) {
                found = Some((vec![i], c));
                break;
            }
            if role_in(c, &["Menu"]) {
                if let Some((j, m)) = c
                    .children
                    .iter()
                    .enumerate()
                    .find(|(_, m)| is_titled(m, wanted.0, wanted.1))
                {
                    found = Some((vec![i, j], m));
                    break;
                }
            }
        }
        let (steps, next) = found?;
        path.extend(steps);
        node = next;
        match levels.next() {
            Some(level) => wanted = (level, &["MenuItem"]),
            None => return Some(path),
        }
    }
}

fn is_titled(node: &AxNode, title: &str, roles: &[&str]) -> bool {
    role_in(node, roles) && node.title.as_deref().is_some_and(|t| same_text(t, title))
}

/// The path of the item a `choose` with this label picks. A label holding
/// [`MENU_SEPARATOR`] is a menu command, resolved by [`menu_path`] only.
/// Otherwise the first row-like node titled `label` in document order, else
/// the first node with that title.
pub(crate) fn choice_path(root: &AxNode, label: &str) -> Option<Vec<usize>> {
    if label.contains(MENU_SEPARATOR) {
        return menu_path(root, label);
    }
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
/// title of the focused button-like element for `space` with no modifier,
/// which presses the focused control. Otherwise `None`, the effect being
/// unknown. `return` and `enter` press the window's default button, not
/// the focused control, and the tree does not name the default button
/// (`AXDefaultButton` is not in `AxNode`), so their label is always `None`
/// and the gate's `submit:unknown-effect` applies.
pub(crate) fn press_label(chord: &str, focused: Option<&AxNode>) -> Option<String> {
    let k = chord.parse::<KeyChord>().ok()?;
    if k.mods.cmd || k.mods.ctrl || k.mods.alt {
        return None;
    }
    if k.key != "space" {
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
/// Longest dialog text handed to the gate, in characters. A dialog with
/// more text is passed as unknown (`None`), never cut: a risk word past a
/// cut would be invisible while the context looked fully known.
pub(crate) const CONTEXT_CEILING_CHARS: usize = 20_000;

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
    bare_role(&node.role) == "Window"
        && node
            .subrole
            .as_deref()
            .is_some_and(|s| bare_role(s) == "StandardWindow")
}

/// The gate's context for the node at `path` in `root`, by the contract of
/// `GateInput::context` (`None` unknown, `Some("")` read and in no dialog,
/// `Some(text)` the dialog's text). The gate fails closed on `None`, so it
/// is given whenever the answer is not certain:
///
/// - Nearest enclosing sheet, alert, system dialog, popover or web dialog
///   (the node itself included): its title, then the title and value of every
///   static text, text area, heading, group and web area inside it, in
///   document order, newline-joined. Secure nodes and everything under them
///   are left out. No readable text, or more than
///   [`CONTEXT_CEILING_CHARS`]: `None`.
/// - No such container, and the node sits in a standard window (role
///   `Window`, subrole `StandardWindow`): `Some("")`.
/// - A window with subrole `Dialog`, `FloatingWindow` or
///   `SystemFloatingWindow` nearer than any dialog: `None`. It may be the
///   app's main window (Notes, Calendar), whose text is the user's.
/// - Anything else (no target, a window of another kind or none, a tree
///   without subroles): `None`. Modality is not in the tree, so a window
///   is only trusted when it says it is a standard one.
pub(crate) fn dialog_context(root: &AxNode, path: Option<&[usize]>) -> Option<String> {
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

/// The selector of `sel` with its identifier replaced by `mark` unless
/// `keep` allows it.
fn hide_id(sel: &mut Selector, keep: &dyn Fn(&str) -> bool, mark: &str) {
    if sel.identifier.as_deref().is_some_and(|id| !keep(id)) {
        sel.identifier = Some(mark.to_owned());
    }
}

/// `p` for a record: every selector identifier that `keep` refuses
/// (`reflex_ax::identifier_is_safe_to_record`) replaced by `mark`. Lookups
/// keep using the original.
pub(crate) fn predicate_for_record(
    p: &Predicate,
    keep: &dyn Fn(&str) -> bool,
    mark: &str,
) -> Predicate {
    fn go(p: &mut Predicate, keep: &dyn Fn(&str) -> bool, mark: &str) {
        match p {
            Predicate::Focused(sel) | Predicate::Exists(sel) => hide_id(sel, keep, mark),
            Predicate::Value { target, .. }
            | Predicate::Count { target, .. }
            | Predicate::ChildCount { target, .. } => hide_id(target, keep, mark),
            Predicate::All(ps) | Predicate::Any(ps) => {
                ps.iter_mut().for_each(|p| go(p, keep, mark))
            }
            Predicate::Not(inner) => go(inner, keep, mark),
            Predicate::Frontmost(_)
            | Predicate::WindowTitle { .. }
            | Predicate::FocusedValue { .. } => {}
        }
    }
    let mut out = p.clone();
    go(&mut out, keep, mark);
    out
}

/// `action` for a record, its selector identifier hidden as in
/// [`predicate_for_record`].
pub(crate) fn action_for_record(
    action: &StepAction,
    keep: &dyn Fn(&str) -> bool,
    mark: &str,
) -> StepAction {
    let mut out = action.clone();
    match &mut out {
        StepAction::AxPress(sel)
        | StepAction::AxFocus(sel)
        | StepAction::Click(sel)
        | StepAction::AxSet { target: sel, .. } => hide_id(sel, keep, mark),
        _ => {}
    }
    out
}

/// Roles whose children are rows. `reflex_ax::MacAx` reads only the first
/// `max_rows` of them, plus the row on the way to the focused element.
pub(crate) fn has_rows(role: &str) -> bool {
    matches!(bare_role(role), "Table" | "Outline" | "List" | "Grid")
}

/// Where child `k` of a tree node sits among the live children of the
/// element behind that node.
///
/// A tree keeps the children its walk read, in document order; a child
/// whose read failed, or that a limit left unread, is not in it. The tree's
/// children are therefore an in-order subsequence of the live ones, and the
/// tree index is the live index only when nothing before it was left out.
/// `same(live, tree)` says whether live child `live` matches tree child
/// `tree`. The answer is the live index when every in-order matching puts
/// child `k` at the same place, found as the leftmost and the rightmost
/// matching; `Err` otherwise, so an element that cannot be told apart from
/// a sibling is never guessed.
pub(crate) fn align(
    live: usize,
    tree: usize,
    k: usize,
    mut same: impl FnMut(usize, usize) -> bool,
) -> Result<usize, Misaligned> {
    if k >= tree || tree > live {
        return Err(Misaligned::Changed);
    }
    let mut left = None;
    let mut a = 0;
    for t in 0..=k {
        while a < live && !same(a, t) {
            a += 1;
        }
        if a == live {
            return Err(Misaligned::Changed);
        }
        if t == k {
            left = Some(a);
        }
        a += 1;
    }
    let mut right = None;
    let mut b = live;
    for t in (k..tree).rev() {
        loop {
            if b == 0 {
                return Err(Misaligned::Changed);
            }
            b -= 1;
            if same(b, t) {
                break;
            }
        }
        if t == k {
            right = Some(b);
        }
    }
    match (left, right) {
        (Some(l), Some(r)) if l == r => Ok(l),
        (Some(l), Some(r)) if l > r => Err(Misaligned::Changed),
        _ => Err(Misaligned::Ambiguous),
    }
}

/// Why [`align`] found no single live child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Misaligned {
    /// The live children no longer contain the tree's children in order.
    Changed,
    /// More than one live child could be the one the tree holds.
    Ambiguous,
}

#[cfg(test)]
mod align_tests {
    use super::{align, Misaligned};

    fn run(live: &str, tree: &str, k: usize) -> Result<usize, Misaligned> {
        let (l, t): (Vec<char>, Vec<char>) = (live.chars().collect(), tree.chars().collect());
        align(l.len(), t.len(), k, |a, b| l[a] == t[b])
    }

    #[test]
    fn nothing_left_out_keeps_the_index() {
        assert_eq!(run("abc", "abc", 1), Ok(1));
    }

    #[test]
    fn a_child_left_out_before_shifts_the_index() {
        // The walk could not read "x"; the tree holds a, b, c.
        assert_eq!(run("axbc", "abc", 1), Ok(2));
        assert_eq!(run("axbc", "abc", 2), Ok(3));
    }

    #[test]
    fn identical_siblings_around_a_gap_are_refused() {
        // Tree "aa" out of live "aaa": the second "a" may be live 1 or 2.
        assert_eq!(run("aaa", "aa", 1), Err(Misaligned::Ambiguous));
        assert_eq!(run("aaa", "aa", 0), Err(Misaligned::Ambiguous));
        // A distinct neighbour pins it down.
        assert_eq!(run("aaba", "aab", 1), Ok(1));
    }

    #[test]
    fn a_tree_the_live_children_no_longer_hold_is_changed() {
        assert_eq!(run("abc", "abd", 0), Err(Misaligned::Changed));
        assert_eq!(run("ab", "abc", 0), Err(Misaligned::Changed));
        assert_eq!(run("abc", "ab", 5), Err(Misaligned::Changed));
    }
}

#[cfg(test)]
mod record_tests {
    use super::{action_for_record, predicate_for_record};
    use reflex_types::{Predicate, Selector, StepAction};

    fn id(i: &str) -> Selector {
        Selector {
            identifier: Some(i.to_owned()),
            ..Default::default()
        }
    }

    #[test]
    fn refused_identifiers_are_hidden_everywhere_in_a_predicate() {
        let keep = |i: &str| i == "search";
        let p = Predicate::All(vec![
            Predicate::Focused(id("search")),
            Predicate::Not(Box::new(Predicate::Exists(id("cal-Alice")))),
        ]);
        let shown = predicate_for_record(&p, &keep, "<redacted>");
        let text = shown.to_string();
        assert!(text.contains("search"), "{text}");
        assert!(!text.contains("Alice"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
    }

    #[test]
    fn an_action_selector_identifier_is_hidden_and_its_value_kept() {
        let keep = |_: &str| false;
        let a = StepAction::AxSet {
            target: id("cal-Alice"),
            value: "x".into(),
        };
        let StepAction::AxSet { target, value } = action_for_record(&a, &keep, "<redacted>") else {
            panic!("kind changed");
        };
        assert_eq!(target.identifier.as_deref(), Some("<redacted>"));
        assert_eq!(value, "x");
        let press = action_for_record(&StepAction::Press("cmd+k".into()), &keep, "<redacted>");
        assert_eq!(press, StepAction::Press("cmd+k".into()));
    }
}
