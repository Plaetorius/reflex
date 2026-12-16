//! Shape-only views of an accessibility tree.
//!
//! Real apps hold the human's notes and browsing. Nothing here ever copies a
//! title, a value, a description or a window title out of a tree: a node is
//! reduced to its role, subrole, whether it has a title (and a length
//! bucket), whether it has a value, its flags and its child count. Roles and
//! subroles are platform constants; they still pass through
//! [`safe_token`], so a malformed role can never carry text out. An
//! identifier is kept only when [`safe_token`] accepts it and it equals no
//! text shown anywhere in the same tree (see [`TreeTexts`]), which keeps out
//! identifiers that an app derives from user content.

use reflex_types::{AxNode, AxTree};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Roles that mark a dialog, sheet or alert. A trial stops when one appears
/// that it did not expect (D29, limit 7).
const DIALOG_ROLES: [&str; 4] = ["Sheet", "Dialog", "Alert", "SystemDialog"];
/// Window subroles that mark a dialog.
const DIALOG_SUBROLES: [&str; 3] = ["Dialog", "SystemDialog", "Alert"];

/// Length bucket of a title, so a dump says how long a label is without
/// saying what it is.
pub fn len_bucket(text: Option<&str>) -> &'static str {
    match text.map(|t| t.chars().count()).unwrap_or(0) {
        0 => "0",
        1..=8 => "1-8",
        9..=32 => "9-32",
        _ => "33+",
    }
}

/// `s` when it looks like a constant chosen by a developer, else `None`.
///
/// Accepted: 1 to 40 ASCII characters, letters, digits, `.`, `_`, `-`,
/// starting with a letter, with no run of five or more digits and no long
/// hexadecimal run (record ids and UUIDs). This is a filter on the form
/// only; [`TreeTexts::is_shown`] removes the ones that equal on-screen text.
pub fn safe_token(s: &str) -> Option<String> {
    let ok_len = (1..=40).contains(&s.len());
    let ok_chars = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let starts = s.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let mut digits = 0;
    let mut hex = 0;
    let mut long_run = false;
    for c in s.chars() {
        digits = if c.is_ascii_digit() { digits + 1 } else { 0 };
        hex = if c.is_ascii_hexdigit() { hex + 1 } else { 0 };
        long_run |= digits >= 5 || hex >= 12;
    }
    (ok_len && ok_chars && starts && !long_run).then(|| s.to_owned())
}

/// A role or subrole as it may be printed: the role when it is a safe
/// token, else `Other`.
pub fn safe_role(role: &str) -> String {
    safe_token(role).unwrap_or_else(|| "Other".to_owned())
}

/// Every text a tree shows (titles, values, descriptions, the window
/// title), held in memory only to tell an app constant from user content.
/// Never serialized.
pub struct TreeTexts {
    lower: BTreeSet<String>,
    raw: Vec<String>,
    shown: reflex_ax::ShownTexts,
}

impl TreeTexts {
    /// Collects the texts of `tree`.
    pub fn of(tree: &AxTree) -> Self {
        let mut raw = BTreeSet::new();
        if let Some(t) = &tree.window_title {
            raw.insert(t.trim().to_owned());
        }
        tree.root.walk(&mut |n| {
            for t in [&n.title, &n.value, &n.description].into_iter().flatten() {
                raw.insert(t.trim().to_owned());
            }
        });
        TreeTexts {
            lower: raw.iter().map(|t| t.to_lowercase()).collect(),
            raw: raw.into_iter().filter(|t| t.chars().count() >= 4).collect(),
            shown: reflex_ax::ShownTexts::of(tree),
        }
    }

    /// True when `s` equals a text the tree shows.
    pub fn is_shown(&self, s: &str) -> bool {
        self.lower.contains(&s.trim().to_lowercase())
    }

    /// True when `s` contains, as written, a text of four or more
    /// characters that the tree shows: an identifier an app built from a
    /// name (a calendar's, a folder's) holds that name.
    pub fn is_embedded(&self, s: &str) -> bool {
        self.raw.iter().any(|t| s.contains(t.as_str()))
    }
}

/// True for an identifier made of lowercase segments plus a segment that
/// starts with a capital (`merge-calendar-with-Somename`): the shape of a
/// constant prefix with a user's name appended.
fn mixed_segments(id: &str) -> bool {
    let segs: Vec<&str> = id
        .split(['-', '_', '.'])
        .filter(|x| !x.is_empty())
        .collect();
    segs.len() > 1
        && segs
            .iter()
            .any(|x| x.starts_with(|c: char| c.is_ascii_lowercase()))
        && segs
            .iter()
            .any(|x| x.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The identifier of `node` when it may be reported: a safe token
/// ([`safe_token`]) that is not shown as text in the tree, holds no text
/// the tree shows, and is not a lowercase constant with a capitalized
/// segment appended.
pub fn reportable_id(node: &AxNode, texts: &TreeTexts) -> Option<String> {
    let id = node.identifier.as_deref()?;
    safe_token(id).filter(|id| {
        reflex_ax::identifier_is_safe_to_record(id, &texts.shown)
            && !texts.is_shown(id)
            && !mixed_segments(id)
            && !texts.is_embedded(id)
    })
}

/// One node reduced to its shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeShape {
    /// Normalized role, filtered by [`safe_role`].
    pub role: String,
    /// Subrole, filtered the same way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    /// Whether it has a non-empty title.
    pub has_title: bool,
    /// Title length bucket ([`len_bucket`]).
    pub title_len: &'static str,
    /// Whether it has a non-empty value. The value itself is never read
    /// out of the tree.
    pub has_value: bool,
    /// The value only when it is exactly `0` or `1`: the selected state of
    /// a radio button, check box or menu item mark, never user text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value01: Option<&'static str>,
    /// Description length bucket ([`len_bucket`]); the text is never read
    /// out.
    pub desc_len: &'static str,
    /// Identifier, only when [`reportable_id`] keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Accepts input.
    pub enabled: bool,
    /// Has keyboard focus.
    pub focused: bool,
    /// Secure text field.
    pub secure: bool,
    /// Number of children.
    pub children: usize,
}

impl NodeShape {
    /// The shape of `node`.
    pub fn of(node: &AxNode, texts: &TreeTexts) -> Self {
        let nonempty = |t: &Option<String>| t.as_deref().is_some_and(|t| !t.trim().is_empty());
        NodeShape {
            role: safe_role(&node.role),
            subrole: node.subrole.as_deref().map(safe_role),
            has_title: nonempty(&node.title),
            title_len: len_bucket(node.title.as_deref()),
            has_value: !node.secure && nonempty(&node.value),
            value01: match node.value.as_deref().map(str::trim) {
                Some("0") if !node.secure => Some("0"),
                Some("1") if !node.secure => Some("1"),
                _ => None,
            },
            desc_len: len_bucket(node.description.as_deref()),
            id: reportable_id(node, texts),
            enabled: node.enabled,
            focused: node.focused,
            secure: node.secure,
            children: node.children.len(),
        }
    }

    /// One line of text for a dump.
    pub fn line(&self) -> String {
        let mut s = self.role.clone();
        if let Some(sr) = &self.subrole {
            s.push_str(&format!("/{sr}"));
        }
        s.push_str(&format!(
            " title={}({})",
            if self.has_title { "yes" } else { "no" },
            self.title_len
        ));
        if self.desc_len != "0" {
            s.push_str(&format!(" desc=({})", self.desc_len));
        }
        match (self.value01, self.has_value) {
            (Some(v), _) => s.push_str(&format!(" value={v}")),
            (None, true) => s.push_str(" value=yes"),
            _ => {}
        }
        if let Some(id) = &self.id {
            s.push_str(&format!(" id={id}"));
        }
        for (on, word) in [
            (!self.enabled, "disabled"),
            (self.focused, "focused"),
            (self.secure, "secure"),
        ] {
            if on {
                s.push(' ');
                s.push_str(word);
            }
        }
        s.push_str(&format!(" children={}", self.children));
        s
    }
}

/// An indented shape-only dump of `tree`, at most `max_lines` lines and at
/// most `max_children` children per node (the rest are counted), for a
/// person to read while writing routines. Holds no title, value,
/// description or window title.
pub fn shape_dump(tree: &AxTree, max_lines: usize, max_children: usize) -> String {
    let texts = TreeTexts::of(tree);
    let mut out = format!(
        "app frontmost={} window_title={}\n",
        tree.frontmost,
        if tree.window_title.is_some() {
            "present"
        } else {
            "absent"
        }
    );
    struct Ctx<'a> {
        texts: &'a TreeTexts,
        left: usize,
        max_children: usize,
    }
    fn go(n: &AxNode, depth: usize, cx: &mut Ctx<'_>, out: &mut String) {
        if cx.left == 0 {
            return;
        }
        cx.left -= 1;
        out.push_str(&"  ".repeat(depth));
        out.push_str(&NodeShape::of(n, cx.texts).line());
        out.push('\n');
        for c in n.children.iter().take(cx.max_children) {
            go(c, depth + 1, cx, out);
        }
        if n.children.len() > cx.max_children && cx.left > 0 {
            let hidden: usize = n.children[cx.max_children..].iter().map(AxNode::size).sum();
            out.push_str(&"  ".repeat(depth + 1));
            out.push_str(&format!(
                "... {} more children ({hidden} nodes)\n",
                n.children.len() - cx.max_children
            ));
        }
    }
    let mut cx = Ctx {
        texts: &texts,
        left: max_lines,
        max_children: max_children.max(1),
    };
    go(&tree.root, 0, &mut cx, &mut out);
    if cx.left == 0 {
        out.push_str("... line limit reached\n");
    }
    out
}

/// The window outline (`depth` levels below each window, `max_children`
/// per node) and every subtree whose role is in `roles` in full (up to
/// `max_lines` lines in all): for finding a control that changes when the
/// view changes. Shape only, as [`shape_dump`]; values only when `0`/`1`.
pub fn structure_dump(
    tree: &AxTree,
    roles: &[&str],
    depth: usize,
    max_children: usize,
    max_lines: usize,
) -> String {
    let texts = TreeTexts::of(tree);
    let mut out = String::from("outline:\n");
    let mut left = max_lines;
    fn outline(
        n: &AxNode,
        d: usize,
        depth: usize,
        mc: usize,
        texts: &TreeTexts,
        left: &mut usize,
        out: &mut String,
    ) {
        if *left == 0 || d > depth {
            return;
        }
        *left -= 1;
        out.push_str(&"  ".repeat(d));
        out.push_str(&NodeShape::of(n, texts).line());
        out.push('\n');
        for c in n.children.iter().take(mc) {
            outline(c, d + 1, depth, mc, texts, left, out);
        }
    }
    outline(
        &tree.root,
        0,
        depth,
        max_children,
        &texts,
        &mut left,
        &mut out,
    );
    let mut found: Vec<&AxNode> = Vec::new();
    fn find<'a>(n: &'a AxNode, roles: &[&str], found: &mut Vec<&'a AxNode>) {
        if roles.contains(&n.role.as_str()) {
            found.push(n);
            return;
        }
        for c in &n.children {
            find(c, roles, found);
        }
    }
    find(&tree.root, roles, &mut found);
    for (i, n) in found.iter().enumerate() {
        out.push_str(&format!("subtree {i}:\n"));
        outline(n, 0, usize::MAX, usize::MAX, &texts, &mut left, &mut out);
    }
    if left == 0 {
        out.push_str("... line limit reached\n");
    }
    out
}

/// The chain from the root to each focused element, shape only, then the
/// children of the focused element's parent (at most `siblings`), so a
/// person can tell which of two look-alike fields has focus.
pub fn focus_dump(tree: &AxTree, siblings: usize) -> String {
    let texts = TreeTexts::of(tree);
    let mut out = String::new();
    fn go<'a>(n: &'a AxNode, path: &mut Vec<&'a AxNode>, found: &mut Vec<Vec<&'a AxNode>>) {
        path.push(n);
        if n.focused {
            found.push(path.clone());
        }
        for c in &n.children {
            go(c, path, found);
        }
        path.pop();
    }
    let mut found = Vec::new();
    go(&tree.root, &mut Vec::new(), &mut found);
    if found.is_empty() {
        out.push_str("no focused element in the tree\n");
    }
    for (k, chain) in found.iter().enumerate() {
        out.push_str(&format!(
            "focused element {k}, depth {}:\n",
            chain.len() - 1
        ));
        for (d, n) in chain.iter().enumerate() {
            out.push_str(&"  ".repeat(d));
            out.push_str(&NodeShape::of(n, &texts).line());
            out.push('\n');
        }
        if chain.len() >= 2 {
            let parent = chain[chain.len() - 2];
            out.push_str("  parent's children:\n");
            for c in parent.children.iter().take(siblings) {
                out.push_str("    ");
                out.push_str(&NodeShape::of(c, &texts).line());
                if c.focused {
                    out.push_str("  <- focused");
                }
                out.push('\n');
            }
        }
    }
    out
}

/// The chain from the root to every node whose role is in `roles` (at most
/// `max` chains), shape only.
pub fn role_paths(tree: &AxTree, roles: &[&str], max: usize) -> String {
    let texts = TreeTexts::of(tree);
    let mut out = String::new();
    let mut n_found = 0;
    fn go<'a>(
        n: &'a AxNode,
        path: &mut Vec<&'a AxNode>,
        roles: &[&str],
        max: usize,
        found: &mut usize,
        texts: &TreeTexts,
        out: &mut String,
    ) {
        path.push(n);
        if roles.contains(&n.role.as_str()) && *found < max {
            *found += 1;
            out.push_str(&format!("match {}:\n", *found));
            for (d, m) in path.iter().enumerate() {
                out.push_str(&"  ".repeat(d + 1));
                out.push_str(&NodeShape::of(m, texts).line());
                out.push('\n');
            }
        }
        for c in &n.children {
            go(c, path, roles, max, found, texts, out);
        }
        path.pop();
    }
    go(
        &tree.root,
        &mut Vec::new(),
        roles,
        max,
        &mut n_found,
        &texts,
        &mut out,
    );
    if n_found == 0 {
        out.push_str("no match\n");
    }
    out
}

/// Counts and flags of one tree, shape only.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TreeStats {
    /// Nodes in the tree.
    pub nodes: usize,
    /// Deepest level, the root being 0.
    pub max_depth: usize,
    /// Nodes per role.
    pub roles: BTreeMap<String, usize>,
    /// Nodes with no title, no identifier and no value.
    pub unlabeled: usize,
    /// Secure text fields.
    pub secure_fields: usize,
    /// A `WebArea` is present (a web view: Electron, Safari views).
    pub web_area: bool,
    /// Windows directly readable (`Window` role).
    pub windows: usize,
    /// Shape of the focused node, when one is focused.
    pub focused: Option<NodeShape>,
    /// Sheets, dialogs and alerts by role (`Sheet`, `Dialog`, `Alert`,
    /// `SystemDialog`): modal UI a trial did not ask for.
    pub modal_nodes: usize,
    /// Windows whose subrole says dialog. Notes reports its main window
    /// this way, so this alone is not a stop.
    pub dialog_subrole_windows: usize,
    /// Identifiers that may be reported (see [`reportable_id`]), with the
    /// role of the node that carries each, deduplicated.
    pub identifiers: BTreeSet<String>,
    /// Nodes that carry any identifier, reportable or not.
    pub with_identifier: usize,
}

impl TreeStats {
    /// The statistics of `tree`.
    pub fn of(tree: &AxTree) -> Self {
        let texts = TreeTexts::of(tree);
        let mut s = TreeStats::default();
        fn go(n: &AxNode, depth: usize, texts: &TreeTexts, s: &mut TreeStats) {
            s.nodes += 1;
            s.max_depth = s.max_depth.max(depth);
            *s.roles.entry(safe_role(&n.role)).or_default() += 1;
            let has = |t: &Option<String>| t.as_deref().is_some_and(|t| !t.trim().is_empty());
            if !has(&n.title) && !has(&n.identifier) && !has(&n.value) {
                s.unlabeled += 1;
            }
            if n.secure {
                s.secure_fields += 1;
            }
            if n.role == "WebArea" {
                s.web_area = true;
            }
            if n.role == "Window" {
                s.windows += 1;
            }
            if is_modal(n) {
                s.modal_nodes += 1;
            }
            if is_dialog(n) && n.role == "Window" {
                s.dialog_subrole_windows += 1;
            }
            if n.identifier.is_some() {
                s.with_identifier += 1;
            }
            if let Some(id) = reportable_id(n, texts) {
                s.identifiers.insert(format!("{}#{id}", safe_role(&n.role)));
            }
            for c in &n.children {
                go(c, depth + 1, texts, s);
            }
        }
        go(&tree.root, 0, &texts, &mut s);
        s.focused = tree.root.focused_node().map(|n| NodeShape::of(n, &texts));
        s
    }

    /// Share of unlabeled nodes, from 0 to 1.
    pub fn unlabeled_share(&self) -> f64 {
        if self.nodes == 0 {
            0.0
        } else {
            self.unlabeled as f64 / self.nodes as f64
        }
    }
}

/// True for a sheet, dialog or alert by role.
pub fn is_modal(n: &AxNode) -> bool {
    DIALOG_ROLES.contains(&n.role.as_str())
}

/// True for a dialog, sheet or alert node, by role or by window subrole
/// (the rule `reflex-act` uses for the gate's dialog context).
pub fn is_dialog(n: &AxNode) -> bool {
    DIALOG_ROLES.contains(&n.role.as_str())
        || (n.role == "Window"
            && n.subrole
                .as_deref()
                .is_some_and(|s| DIALOG_SUBROLES.contains(&s)))
}

/// Number of sheets, dialogs and alerts by role in the tree.
pub fn modal_count(tree: &AxTree) -> usize {
    let mut n = 0;
    tree.root.walk(&mut |x| {
        if is_modal(x) {
            n += 1;
        }
    });
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(len_bucket(None), "0");
        assert_eq!(len_bucket(Some("abc")), "1-8");
        assert_eq!(len_bucket(Some("a much longer title")), "9-32");
        assert_eq!(len_bucket(Some(&"x".repeat(40))), "33+");
    }

    #[test]
    fn identifiers_built_from_names_are_dropped() {
        let mut item = AxNode::new("MenuItem");
        item.title = Some("Homebase".into());
        item.identifier = Some("merge-calendar-with-Homebase".into());
        let mut lower = AxNode::new("MenuItem");
        lower.identifier = Some("merge-with-Otherplace".into());
        let mut constant = AxNode::new("MenuItem");
        constant.title = Some("Week".into());
        constant.identifier = Some("week-view-menu-item".into());
        let mut root = AxNode::new("Application");
        root.children = vec![item, lower, constant];
        let tree = AxTree {
            app: "x".into(),
            captured_unix_ms: 0,
            frontmost: false,
            window_title: None,
            root,
            ..serde_json::from_str(r#"{"app":"x","root":{"role":"Application"}}"#).unwrap()
        };
        let t = TreeTexts::of(&tree);
        let ids: Vec<Option<String>> = tree
            .root
            .children
            .iter()
            .map(|n| reportable_id(n, &t))
            .collect();
        assert_eq!(ids, vec![None, None, Some("week-view-menu-item".into())]);
    }

    #[test]
    fn tokens() {
        assert!(safe_token("search").is_some());
        assert!(safe_token("_NS:12").is_none());
        assert!(safe_token("note-1234567").is_none());
        assert!(safe_token("a1b2c3d4e5f6a7b8").is_none());
        assert!(safe_token("has space").is_none());
        assert!(safe_token("").is_none());
        assert!(safe_token("1abc").is_none());
    }
}
