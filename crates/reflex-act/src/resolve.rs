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

/// The path of the first `MenuItem` titled `title` anywhere in `root`'s
/// menu bar, in document order (the File menu before the Window menu);
/// `None` when there is none. Titles compare without regard to case or
/// surrounding spaces.
pub(crate) fn menu_item_titled(root: &AxNode, title: &str) -> Option<Vec<usize>> {
    let bar = root
        .children
        .iter()
        .position(|c| role_in(c, &["MenuBar"]))?;
    let mut found: Option<Vec<usize>> = None;
    walk_paths(&root.children[bar], &mut |path, node| {
        if found.is_none() && is_titled(node, title, &["MenuItem"]) {
            let mut full = vec![bar];
            full.extend_from_slice(path);
            found = Some(full);
        }
    });
    found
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
        | StepAction::Choose(_)
        | StepAction::PointerClick { .. }
        | StepAction::Drag { .. }
        | StepAction::Stroke { .. } => TargetKind::Element,
        StepAction::Press(_) | StepAction::Type(_) => TargetKind::Focused,
        // A context menu opens on one element: resolved like a press, so a
        // partial read is read again deeper and the sink acts on the
        // element the gate judged.
        StepAction::Call { name, .. } if name == crate::system::ELEMENT_SHOW_MENU => {
            TargetKind::Element
        }
        StepAction::Call { .. }
        | StepAction::Open(_)
        | StepAction::Launch(_)
        | StepAction::Quit(_)
        | StepAction::Scroll { .. } => TargetKind::None,
    }
}

/// The selector of an element-targeting action, when it has one: for a
/// drag, the element it starts on (the one it ends on is
/// [`drop_selector`]).
pub(crate) fn selector_of(action: &StepAction) -> Option<&Selector> {
    match action {
        StepAction::AxPress(s)
        | StepAction::AxFocus(s)
        | StepAction::Click(s)
        | StepAction::AxSet { target: s, .. }
        | StepAction::PointerClick { target: s, .. }
        | StepAction::Stroke { target: s, .. }
        | StepAction::Drag { from: s, .. } => Some(s),
        _ => None,
    }
}

/// The element a drag ends on.
pub(crate) fn drop_selector(action: &StepAction) -> Option<&Selector> {
    match action {
        StepAction::Drag { to, .. } => Some(to),
        _ => None,
    }
}

/// Where a drag ends in `root`: the path of the node its `to` selector
/// finds ([`find_target`]). `None` for any other action, or an empty
/// selector.
pub(crate) fn drop_path(root: &AxNode, action: &StepAction) -> Option<Vec<usize>> {
    let sel = drop_selector(action)?;
    if sel.is_empty() {
        return None;
    }
    find_target(root, sel)
}

/// The paths of the open menus in `root`: every `Menu` node with no
/// `MenuBar` above it (a context menu, which the app lists as its own
/// child or under the element it opened on), outermost first. A menu-bar
/// menu is not open in this sense: its items are listed whether it shows
/// or not.
pub(crate) fn open_menu_paths(root: &AxNode) -> Vec<Vec<usize>> {
    fn go(node: &AxNode, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if role_in(node, &["MenuBar"]) {
            return;
        }
        if role_in(node, &["Menu"]) {
            out.push(path.clone());
            return;
        }
        for (i, c) in node.children.iter().enumerate() {
            path.push(i);
            go(c, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    go(root, &mut Vec::new(), &mut out);
    out
}

/// True when `root` holds an open menu ([`open_menu_paths`]) with at
/// least one item: a context menu opened by `element.show_menu` (or the
/// pointer) and read while it shows.
pub fn has_open_menu(root: &AxNode) -> bool {
    open_menu_paths(root).iter().any(|p| {
        root.at_path(p)
            .is_some_and(|m| m.children.iter().any(|c| role_in(c, &["MenuItem"])))
    })
}

/// The node an element selector names in `root`, as [`AxNode::find_path`]
/// finds it (so with [`Selector::matches`]: a title-less name holder is
/// matched on its value, `AxNode::value_label`), with one exception: with
/// a menu open ([`open_menu_paths`]) and no `index`, a match inside that
/// menu comes first. After `element.show_menu`, "Rename" is the context
/// menu's item, not the menu bar's File > Rename, which acts on the
/// selection instead of the element the menu opened on.
pub(crate) fn find_target(root: &AxNode, sel: &Selector) -> Option<Vec<usize>> {
    if sel.index.is_none() {
        for menu in open_menu_paths(root) {
            let Some(node) = root.at_path(&menu) else {
                continue;
            };
            if let Some(rest) = node.find_path(sel) {
                let mut path = menu;
                path.extend(rest);
                return Some(path);
            }
        }
    }
    root.find_path(sel)
}

/// Roles a name field sits directly in when it is a static name holder
/// (a Finder list's row or cell).
const NAME_HOLDER_PARENTS: &[&str] = &["Row", "Cell", "OutlineRow"];

/// True when the node at `path` holds a name rather than content the user
/// edits: a `StaticText`, or a `TextField` directly inside a row or a cell
/// (a list's name column).
fn static_name_holder(root: &AxNode, path: &[usize]) -> bool {
    let Some(node) = root.at_path(path) else {
        return false;
    };
    if role_in(node, &["StaticText"]) {
        return true;
    }
    if !role_in(node, &["TextField"]) {
        return false;
    }
    let Some((_, up)) = path.split_last() else {
        return false;
    };
    root.at_path(up).is_some_and(|p| {
        role_in(p, NAME_HOLDER_PARENTS)
            || p.subrole
                .as_deref()
                .is_some_and(|s| bare_role(s).eq_ignore_ascii_case("OutlineRow"))
    })
}

/// The node at `path` as the gate reads it. A node the selector matched
/// only through its value (`Selector::by_value`) gets that value as its
/// label only when it is a static name holder ([`static_name_holder`]: a
/// Finder row's name field) and the value qualifies
/// (`AxNode::value_label`: not secure, identity read, one short line).
/// Every other value-matched node goes to the gate with no label, so the
/// gate asks: an editable field whose content reads "OK" is never judged
/// as an "OK" button. The copy is for the gate only: the identity compared
/// before delivery stays the node as read.
pub(crate) fn gate_view(root: &AxNode, path: &[usize], sel: Option<&Selector>) -> Option<AxNode> {
    let node = root.at_path(path)?;
    let mut out = node.clone();
    if sel.is_some_and(|s| s.by_value(node)) {
        out.title = node
            .value_label()
            .filter(|_| static_name_holder(root, path))
            .map(str::to_owned);
    }
    Some(out)
}

/// True when `sel` matched the node at `path` only through its value and
/// [`gate_view`] leaves it unlabeled: the selector's own `title` and
/// `title_contains` are then that value, and must not reach the gate either.
fn unlabeled_by_value(root: &AxNode, path: &[usize], sel: Option<&Selector>) -> bool {
    root.at_path(path)
        .zip(sel)
        .is_some_and(|(n, s)| s.by_value(n))
        && gate_view(root, path, sel).is_some_and(|v| v.title.is_none())
}

/// The action as the gate judges it: when the source (`path`, for an
/// element-targeting action or `element.show_menu`) or a drag's drop target
/// (`drop`) was matched only by its value and is not a static name holder
/// ([`gate_view`]), its selector loses `title` and `title_contains` (role,
/// identifier and index stay), so the gate reads no label anywhere and
/// asks (`unknown-target`, `drop:unknown-target`): a free-standing field or
/// an untitled button whose value reads "Cancel" is never allowed as a
/// "Cancel" button. The engine also judges the action as written and keeps
/// the stricter verdict, so a risk word in the value ("Delete") still
/// asks with its own reason. Any other action is returned as it is.
pub(crate) fn unnamed_for_gate(
    root: &AxNode,
    action: &StepAction,
    path: Option<&[usize]>,
    drop: Option<&[usize]>,
) -> StepAction {
    let mut out = action.clone();
    let unname = |s: &mut Selector| {
        s.title = None;
        s.title_contains = None;
    };
    if path.is_some_and(|p| unlabeled_by_value(root, p, element_selector(action).as_ref())) {
        match &mut out {
            StepAction::Call { name, args } if name == crate::system::ELEMENT_SHOW_MENU => {
                args.remove("title");
                args.remove("title_contains");
            }
            StepAction::AxPress(s)
            | StepAction::AxFocus(s)
            | StepAction::Click(s)
            | StepAction::AxSet { target: s, .. }
            | StepAction::PointerClick { target: s, .. }
            | StepAction::Stroke { target: s, .. }
            | StepAction::Drag { from: s, .. } => unname(s),
            _ => {}
        }
    }
    if drop.is_some_and(|p| unlabeled_by_value(root, p, drop_selector(action))) {
        if let StepAction::Drag { to, .. } = &mut out {
            unname(to);
        }
    }
    out
}

/// The selector naming an element-targeting action's element, the
/// arguments of `element.show_menu` included.
pub(crate) fn element_selector(action: &StepAction) -> Option<Selector> {
    match action {
        StepAction::Call { name, args } if name == crate::system::ELEMENT_SHOW_MENU => {
            crate::system::show_menu_selector(args).ok()
        }
        other => selector_of(other).cloned(),
    }
}

/// Where the action lands in `root`: the path of the node.
pub(crate) fn landing_path(root: &AxNode, action: &StepAction) -> Option<Vec<usize>> {
    match action {
        StepAction::Choose(label) => choice_path(root, label),
        StepAction::Press(_) | StepAction::Type(_) => focused_path(root),
        StepAction::Call { name, args } if name == crate::system::ELEMENT_SHOW_MENU => {
            let sel = crate::system::show_menu_selector(args).ok()?;
            find_target(root, &sel)
        }
        other => {
            let sel = selector_of(other)?;
            // An empty selector would match the root: never a target.
            if sel.is_empty() {
                return None;
            }
            find_target(root, sel)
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
/// replaced by the pinned selector of the node the gate judged; for a drag,
/// its `to` too, by the node at `drop` when given.
pub(crate) fn pinned_action(
    tree: &AxTree,
    action: &StepAction,
    path: &[usize],
    drop: Option<&[usize]>,
) -> StepAction {
    let Some(pinned) = pinned_selector(&tree.root, path) else {
        return action.clone();
    };
    match action {
        StepAction::PointerClick {
            button,
            count,
            hold_ms,
            ..
        } => StepAction::PointerClick {
            target: pinned,
            button: *button,
            count: *count,
            hold_ms: *hold_ms,
        },
        StepAction::Stroke { points, .. } => StepAction::Stroke {
            target: pinned,
            points: points.clone(),
        },
        StepAction::Drag {
            to,
            from_at,
            to_at,
            hold_ms,
            ..
        } => StepAction::Drag {
            from: pinned,
            to: drop
                .and_then(|p| pinned_selector(&tree.root, p))
                .unwrap_or_else(|| to.clone()),
            from_at: *from_at,
            to_at: *to_at,
            hold_ms: *hold_ms,
        },
        StepAction::AxPress(_) => StepAction::AxPress(pinned),
        StepAction::AxFocus(_) => StepAction::AxFocus(pinned),
        StepAction::Click(_) => StepAction::Click(pinned),
        StepAction::AxSet { value, .. } => StepAction::AxSet {
            target: pinned,
            value: value.clone(),
        },
        StepAction::Call { name, .. } if name == crate::system::ELEMENT_SHOW_MENU => {
            StepAction::Call {
                name: name.clone(),
                args: crate::system::show_menu_args(&pinned),
            }
        }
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

/// `action` as it may be printed, logged or saved: its selector's
/// identifier passed through [`reflex_ax::hide_unsafe_identifier`] against
/// `shown`, the texts of the tree it was judged on. Act with the original.
pub(crate) fn action_for_record(action: &StepAction, shown: &reflex_ax::ShownTexts) -> StepAction {
    map_selectors(action, &|sel: &Selector| {
        reflex_ax::hide_unsafe_identifier(sel, shown)
    })
}

/// `predicate` with every selector passed through `hide`.
pub(crate) fn map_predicate_selectors(
    predicate: &reflex_types::Predicate,
    hide: &dyn Fn(&Selector) -> Selector,
) -> reflex_types::Predicate {
    use reflex_types::Predicate as P;
    match predicate {
        P::Focused(sel) => P::Focused(hide(sel)),
        P::Exists(sel) => P::Exists(hide(sel)),
        P::Value { target, op, text } => P::Value {
            target: hide(target),
            op: *op,
            text: text.clone(),
        },
        P::Count { target, op, n } => P::Count {
            target: hide(target),
            op: *op,
            n: *n,
        },
        P::ChildCount { target, op, n } => P::ChildCount {
            target: hide(target),
            op: *op,
            n: *n,
        },
        P::All(ps) => P::All(
            ps.iter()
                .map(|p| map_predicate_selectors(p, hide))
                .collect(),
        ),
        P::Any(ps) => P::Any(
            ps.iter()
                .map(|p| map_predicate_selectors(p, hide))
                .collect(),
        ),
        P::Not(p) => P::Not(Box::new(map_predicate_selectors(p, hide))),
        other => other.clone(),
    }
}

/// `action` with every selector passed through `hide`.
pub(crate) fn map_selectors(
    action: &StepAction,
    hide: &dyn Fn(&Selector) -> Selector,
) -> StepAction {
    match action {
        StepAction::AxPress(sel) => StepAction::AxPress(hide(sel)),
        StepAction::AxFocus(sel) => StepAction::AxFocus(hide(sel)),
        StepAction::Click(sel) => StepAction::Click(hide(sel)),
        StepAction::AxSet { target, value } => StepAction::AxSet {
            target: hide(target),
            value: value.clone(),
        },
        StepAction::PointerClick {
            target,
            button,
            count,
            hold_ms,
        } => StepAction::PointerClick {
            target: hide(target),
            button: *button,
            count: *count,
            hold_ms: *hold_ms,
        },
        StepAction::Drag {
            from,
            to,
            from_at,
            to_at,
            hold_ms,
        } => StepAction::Drag {
            from: hide(from),
            to: hide(to),
            from_at: *from_at,
            to_at: *to_at,
            hold_ms: *hold_ms,
        },
        StepAction::Stroke { target, points } => StepAction::Stroke {
            target: hide(target),
            points: points.clone(),
        },
        // A context menu's element is a selector written as arguments.
        StepAction::Call { name, args } if name == crate::system::ELEMENT_SHOW_MENU => {
            match crate::system::show_menu_selector(args) {
                Ok(sel) => StepAction::Call {
                    name: name.clone(),
                    args: crate::system::show_menu_args(&hide(&sel)),
                },
                Err(_) => action.clone(),
            }
        }
        other => other.clone(),
    }
}

/// `sel` as it may be recorded against the trees read for its step
/// (before and after delivery). Its title and `title_contains` are
/// replaced by [`crate::results::REDACTED`] when it finds its element only
/// through the element's value (`Selector::by_value`: a file name in a
/// list, the user's content) in any of `trees`, and also, failing closed,
/// when it finds its element in none of them or no tree was read: a title
/// that cannot be shown to be a title is not recorded. A selector with no
/// title and no `title_contains` is returned as it is.
pub(crate) fn hide_value_title(sel: &Selector, trees: &[&AxNode]) -> Selector {
    if sel.title.is_none() && sel.title_contains.is_none() {
        return sel.clone();
    }
    let mut found = false;
    let mut by_value = false;
    for tree in trees {
        let paths = [find_target(tree, sel), tree.find_path(sel)];
        for node in paths.iter().flatten().filter_map(|p| tree.at_path(p)) {
            found = true;
            by_value |= sel.by_value(node);
        }
    }
    if found && !by_value {
        return sel.clone();
    }
    let mut out = sel.clone();
    let mark = || crate::results::REDACTED.to_owned();
    out.title = out.title.as_ref().map(|_| mark());
    out.title_contains = out.title_contains.as_ref().map(|_| mark());
    out
}

#[cfg(test)]
mod record_tests {
    use super::action_for_record;
    use reflex_ax::{ShownTexts, HIDDEN_IDENTIFIER};
    use reflex_types::{Selector, StepAction};

    #[test]
    fn an_action_selector_identifier_is_hidden_and_its_value_kept() {
        let a = StepAction::AxSet {
            target: Selector::id("cal-12345678"),
            value: "x".into(),
        };
        let StepAction::AxSet { target, value } = action_for_record(&a, &ShownTexts::none()) else {
            panic!("kind changed");
        };
        assert_eq!(target.identifier.as_deref(), Some(HIDDEN_IDENTIFIER));
        assert_eq!(value, "x");
        let kept = action_for_record(
            &StepAction::AxPress(Selector::id("mute")),
            &ShownTexts::none(),
        );
        assert_eq!(kept, StepAction::AxPress(Selector::id("mute")));
        let press = StepAction::Press("cmd+k".into());
        assert_eq!(action_for_record(&press, &ShownTexts::none()), press);
    }
}

#[cfg(test)]
mod menu_item_tests {
    use super::*;

    fn titled(role: &str, title: &str, children: Vec<AxNode>) -> AxNode {
        AxNode {
            title: Some(title.into()),
            children,
            ..AxNode::new(role)
        }
    }

    #[test]
    fn the_first_menu_item_with_the_title_in_the_menu_bar_only() {
        let root = AxNode {
            children: vec![
                titled("Window", "New Window", vec![]),
                AxNode {
                    children: vec![
                        titled(
                            "MenuBarItem",
                            "File",
                            vec![titled(
                                "Menu",
                                "File",
                                vec![
                                    titled("MenuItem", "New Private Window", vec![]),
                                    titled("MenuItem", "New Window", vec![]),
                                ],
                            )],
                        ),
                        titled(
                            "MenuBarItem",
                            "Window",
                            vec![titled(
                                "Menu",
                                "Window",
                                vec![titled("MenuItem", "new window ", vec![])],
                            )],
                        ),
                    ],
                    ..AxNode::new("MenuBar")
                },
            ],
            ..AxNode::new("Application")
        };
        assert_eq!(
            menu_item_titled(&root, "New Window"),
            Some(vec![1, 0, 0, 1])
        );
        assert_eq!(menu_item_titled(&root, "Close Window"), None);
    }
}

#[cfg(test)]
mod value_title_tests {
    use super::hide_value_title;
    use crate::results::REDACTED;
    use reflex_types::{AxNode, Selector};

    /// An app with one row whose name field shows `value`, and a button.
    fn app(value: Option<&str>) -> AxNode {
        let mut root = AxNode::new("Application");
        let mut button = AxNode::new("Button");
        button.title = Some("Create".into());
        root.children.push(button);
        if let Some(v) = value {
            let mut field = AxNode::new("TextField");
            field.value = Some(v.into());
            let mut row = AxNode::new("Row");
            row.children.push(field);
            root.children.push(row);
        }
        root
    }

    fn named(role: &str, title: &str) -> Selector {
        Selector::role(role).with_title(title)
    }

    #[test]
    fn a_title_matched_by_value_only_after_delivery_is_hidden() {
        let (before, after) = (app(None), app(Some("Bench new")));
        let out = hide_value_title(&named("TextField", "Bench new"), &[&before, &after]);
        assert_eq!(out.title.as_deref(), Some(REDACTED));
        // And the other way round.
        let out = hide_value_title(&named("TextField", "Bench new"), &[&after, &before]);
        assert_eq!(out.title.as_deref(), Some(REDACTED));
    }

    #[test]
    fn a_title_found_in_no_tree_or_with_no_tree_is_hidden() {
        let tree = app(None);
        let sel = Selector {
            title_contains: Some("Bench".into()),
            ..Selector::role("TextField")
        };
        let out = hide_value_title(&sel, &[&tree, &tree]);
        assert_eq!(out.title_contains.as_deref(), Some(REDACTED));
        let out = hide_value_title(&named("Button", "Create"), &[]);
        assert_eq!(out.title.as_deref(), Some(REDACTED));
    }

    #[test]
    fn a_title_matched_by_title_is_kept_and_a_titleless_selector_untouched() {
        let (before, after) = (app(None), app(Some("Bench new")));
        let sel = named("Button", "Create");
        assert_eq!(hide_value_title(&sel, &[&before, &after]), sel);
        let role_only = Selector::role("Row");
        assert_eq!(hide_value_title(&role_only, &[]), role_only);
    }
}
