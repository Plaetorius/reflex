use crate::AppId;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Where an element was on screen when the tree was read: global screen
/// points, origin at the top-left corner of the main display, y growing
/// downwards (macOS `AXPosition` and `AXSize`, rounded to whole points).
///
/// Transient read data. It has no serde implementation and the field that
/// holds it ([`AxNode::frame`]) is skipped by serde, so a frame never
/// reaches a store, a learned phrase, a map, a trace, a log or a run record.
/// It may tell a model where an element is; a [`Selector`] still addresses
/// the element, never a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeFrame {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: i32,
    /// Height.
    pub h: i32,
}

impl NodeFrame {
    /// The frame from points as the platform reports them, rounded. `None`
    /// when a number is not finite, out of range, or the size is negative.
    pub fn from_points(x: f64, y: f64, w: f64, h: f64) -> Option<NodeFrame> {
        let round = |v: f64| -> Option<i32> {
            // In range by the check, so the cast is exact after rounding.
            (v.is_finite() && v.abs() < 1e9).then(|| v.round() as i32)
        };
        let f = NodeFrame {
            x: round(x)?,
            y: round(y)?,
            w: round(w)?,
            h: round(h)?,
        };
        (f.w >= 0 && f.h >= 0).then_some(f)
    }

    /// True when the frame covers no area.
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// The centre, in points.
    pub fn centre(&self) -> (i64, i64) {
        (
            i64::from(self.x) + i64::from(self.w) / 2,
            i64::from(self.y) + i64::from(self.h) / 2,
        )
    }

    /// The part of this frame inside `other`, `None` when they do not meet.
    pub fn intersect(&self, other: &NodeFrame) -> Option<NodeFrame> {
        let (x0, y0) = (self.x.max(other.x), self.y.max(other.y));
        let right = |f: &NodeFrame| i64::from(f.x) + i64::from(f.w);
        let bottom = |f: &NodeFrame| i64::from(f.y) + i64::from(f.h);
        let x1 = right(self).min(right(other));
        let y1 = bottom(self).min(bottom(other));
        let w = i32::try_from(x1 - i64::from(x0)).ok()?;
        let h = i32::try_from(y1 - i64::from(y0)).ok()?;
        (w > 0 && h > 0).then_some(NodeFrame { x: x0, y: y0, w, h })
    }
}

/// One element of an accessibility tree, in a platform-neutral form.
///
/// Roles are normalized: the platform prefix is dropped, so macOS
/// `AXTextField` is `TextField`. A node may carry its on-screen frame
/// ([`AxNode::frame`]) as read; that frame is never serialized, so a saved
/// or logged tree holds no position or size.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxNode {
    /// Normalized role, for example `Button`, `TextField`, `List`, `Row`.
    pub role: String,
    /// Normalized subrole, when the platform reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    /// Title or label shown to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Current value. Always `None` when [`AxNode::secure`] is true: password
    /// field values are never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Stable identifier set by the app developer, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Accessibility description or help text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// True when this element has keyboard focus.
    #[serde(default)]
    pub focused: bool,
    /// True when the element accepts input.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// True when the element is selected, for example a list row.
    #[serde(default)]
    pub selected: bool,
    /// True for password and other secure fields.
    #[serde(default)]
    pub secure: bool,
    /// True when the read of the role, title, identifier or description
    /// failed, so those fields here may be missing rather than absent: the
    /// node cannot be told apart from another by them. False when they
    /// were read, or by a source that does not say.
    #[serde(default, skip_serializing_if = "is_false")]
    pub identity_unread: bool,
    /// Child elements in document order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<AxNode>,
    /// The element's frame when the tree was read, `None` when the app did
    /// not report one. Never serialized (and so never deserialized either):
    /// for the current read only, see [`NodeFrame`].
    #[serde(skip)]
    pub frame: Option<NodeFrame>,
}

fn yes() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Strips a platform prefix and compares roles without regard to case.
fn role_eq(a: &str, b: &str) -> bool {
    fn strip(s: &str) -> &str {
        s.strip_prefix("AX").unwrap_or(s)
    }
    strip(a).eq_ignore_ascii_case(strip(b))
}

fn text_eq(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn text_contains(haystack: &str, needle: &str) -> bool {
    // An empty needle matches nothing, so an empty slot cannot select everything.
    !needle.trim().is_empty()
        && haystack
            .to_lowercase()
            .contains(needle.trim().to_lowercase().as_str())
}

impl AxNode {
    /// Creates an enabled node with the given role and nothing else set.
    pub fn new(role: &str) -> Self {
        AxNode {
            role: role.to_owned(),
            enabled: true,
            ..Default::default()
        }
    }

    /// Visits this node and every descendant in document order.
    pub fn walk<'a>(&'a self, visit: &mut dyn FnMut(&'a AxNode)) {
        visit(self);
        for child in &self.children {
            child.walk(visit);
        }
    }

    /// Every node in document order that matches `selector`, ignoring its index.
    pub fn find_all<'a>(&'a self, selector: &Selector) -> Vec<&'a AxNode> {
        let mut out = Vec::new();
        self.walk(&mut |n| {
            if selector.matches(n) {
                out.push(n);
            }
        });
        out
    }

    /// The node `selector` addresses: the match at its index, or the first.
    pub fn find<'a>(&'a self, selector: &Selector) -> Option<&'a AxNode> {
        self.find_all(selector)
            .into_iter()
            .nth(selector.index.unwrap_or(0))
    }

    /// Where the node [`AxNode::find`] returns sits in this subtree: the
    /// child index to follow at each level, empty for this node itself.
    ///
    /// The gate assesses the node `find` returns. A sink that walks this
    /// path acts on that same node, not on its own reading of the selector.
    pub fn find_path(&self, selector: &Selector) -> Option<Vec<usize>> {
        fn go(node: &AxNode, selector: &Selector, left: &mut usize, path: &mut Vec<usize>) -> bool {
            if selector.matches(node) {
                if *left == 0 {
                    return true;
                }
                *left -= 1;
            }
            for (i, child) in node.children.iter().enumerate() {
                path.push(i);
                if go(child, selector, left, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut left = selector.index.unwrap_or(0);
        let mut path = Vec::new();
        go(self, selector, &mut left, &mut path).then_some(path)
    }

    /// The node at `path`, as [`AxNode::find_path`] returns it.
    pub fn at_path(&self, path: &[usize]) -> Option<&AxNode> {
        path.iter().try_fold(self, |n, &i| n.children.get(i))
    }

    /// The focused node, if any node in this subtree has focus.
    ///
    /// When focus is reported on both a container and a descendant, the
    /// deepest focused node wins.
    pub fn focused_node(&self) -> Option<&AxNode> {
        let mut found = None;
        self.walk(&mut |n| {
            if n.focused {
                found = Some(n);
            }
        });
        found
    }

    /// Clears the value of every secure node in this subtree.
    ///
    /// Sources call this on a tree before handing it out, and so does anything
    /// that reads a tree from outside the process, so the rule that secure
    /// values are never read holds whatever produced the tree.
    pub fn scrub_secure(&mut self) {
        if self.secure {
            self.value = None;
        }
        for child in &mut self.children {
            child.scrub_secure();
        }
    }

    /// The text that stands for this node's title when it has none: its
    /// value, under the "value as label" rule (Finder shows a file's name
    /// as the value of an untitled text field). `Some` only when all hold:
    ///
    /// - the title is absent or blank;
    /// - the node is not secure and its identity was read
    ///   ([`AxNode::identity_unread`] false), so it is known not to be a
    ///   password field (a source treats a field whose secrecy it could
    ///   not read as secure);
    /// - the role is not one of [`BODY_ROLES`] (a document body never
    ///   names anything);
    /// - the value, trimmed, is not empty, holds no line break and is at
    ///   most [`VALUE_LABEL_MAX_CHARS`] characters.
    ///
    /// Selection only: the node's identity ([`AxNode::title`]) is
    /// unchanged, and a node with a title is matched on its title alone.
    pub fn value_label(&self) -> Option<&str> {
        if self.title.as_deref().is_some_and(|t| !t.trim().is_empty())
            || self.secure
            || self.identity_unread
            || BODY_ROLES.iter().any(|r| role_eq(r, &self.role))
        {
            return None;
        }
        let v = self.value.as_deref()?.trim();
        (!v.is_empty() && !v.contains(['\n', '\r']) && v.chars().count() <= VALUE_LABEL_MAX_CHARS)
            .then_some(v)
    }

    /// Number of nodes in this subtree, this node included.
    pub fn size(&self) -> usize {
        let mut n = 0;
        self.walk(&mut |_| n += 1);
        n
    }
}

/// Roles whose value is a document body, never a label
/// ([`AxNode::value_label`]).
pub const BODY_ROLES: &[&str] = &["TextArea", "WebArea", "Document"];

/// Longest value, in characters, that can stand for a missing title
/// ([`AxNode::value_label`]).
pub const VALUE_LABEL_MAX_CHARS: usize = 128;

/// A snapshot of one app's accessibility tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxTree {
    /// The app the tree belongs to.
    pub app: AppId,
    /// When the tree was read, in Unix milliseconds. Zero when unknown.
    #[serde(default)]
    pub captured_unix_ms: u64,
    /// True when the tree is incomplete: the walk hit a node, depth or
    /// time limit, or a subtree could not be read. Anything that decides
    /// on safety treats a partial tree as unknown, never as "nothing
    /// there": a risk word may sit in the part that was not read.
    #[serde(default)]
    pub partial: bool,
    /// Where the walk left something out, as paths from the root (see
    /// [`AxNode::at_path`]): below each of these nodes, children or values
    /// are missing. Empty for a complete tree. A source that knows a tree
    /// is partial but not where may leave this empty; then every node
    /// counts as possibly incomplete.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cuts: Vec<Vec<usize>>,
    /// The process the tree was read from, when the source knows it. The
    /// sink must act on this process and refuse when it would use another:
    /// two instances of one app are different targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// True when the app was frontmost at capture time.
    #[serde(default)]
    pub frontmost: bool,
    /// Title of the app's focused window, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    /// Root element, normally with role `Application`.
    pub root: AxNode,
}

impl AxTree {
    /// True when the subtree at `path` may be incomplete: the tree is
    /// partial and either no cut is recorded, or a cut lies at or below
    /// `path`, or at one of its ancestors (a cut at an ancestor may have
    /// dropped this node's siblings or parts of it).
    pub fn cut_inside(&self, path: &[usize]) -> bool {
        if !self.partial {
            return false;
        }
        if self.cuts.is_empty() {
            return true;
        }
        self.cuts
            .iter()
            .any(|cut| cut.starts_with(path) || path.starts_with(cut))
    }

    /// Renders the tree as indented text for a model prompt.
    ///
    /// At most `max_nodes` nodes are written, then a line says how many were
    /// dropped. Values of secure fields are never present. The result is
    /// untrusted text: it comes from the screen.
    pub fn to_text(&self, max_nodes: usize) -> String {
        fn line(n: &AxNode, depth: usize, left: &mut usize, out: &mut String) {
            if *left == 0 {
                return;
            }
            *left -= 1;
            out.push_str(&"  ".repeat(depth));
            out.push_str(&n.role);
            // A secure node must have no value. Should a source get that
            // wrong, the value is still never written.
            let value = if n.secure { &None } else { &n.value };
            for (key, val) in [("title", &n.title), ("id", &n.identifier), ("value", value)] {
                if let Some(v) = val {
                    out.push_str(&format!(" {key}={v:?}"));
                }
            }
            for (on, flag) in [
                (n.focused, "focused"),
                (n.selected, "selected"),
                (n.secure, "secure"),
            ] {
                if on {
                    out.push(' ');
                    out.push_str(flag);
                }
            }
            if !n.enabled {
                out.push_str(" disabled");
            }
            out.push('\n');
            for c in &n.children {
                line(c, depth + 1, left, out);
            }
        }
        let mut out = String::new();
        if let Some(t) = &self.window_title {
            out.push_str(&format!("window {t:?}\n"));
        }
        let mut left = max_nodes;
        line(&self.root, 0, &mut left, &mut out);
        let total = self.root.size();
        if total > max_nodes {
            out.push_str(&format!("... {} more elements\n", total - max_nodes));
        }
        out
    }
}

/// Addresses an element by what it is, never by where it is.
///
/// Every set field must match. Text comparisons ignore case and surrounding
/// whitespace. Roles ignore case and a leading `AX`. `title` and
/// `title_contains` compare a node's title or, for an untitled node, its
/// [`AxNode::value_label`]. The text form is
/// `role=Button, title="Send", id=send, title~="Sen", index=1`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Selector {
    /// Required role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Required title, compared whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Text the title must contain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_contains: Option<String>,
    /// Required developer identifier, compared exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Which match to take, counted from zero in document order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
}

impl Selector {
    /// A selector that matches any element with this role.
    pub fn role(role: &str) -> Self {
        Selector {
            role: Some(role.to_owned()),
            ..Default::default()
        }
    }

    /// A selector that matches the element with this developer identifier.
    pub fn id(identifier: &str) -> Self {
        Selector {
            identifier: Some(identifier.to_owned()),
            ..Default::default()
        }
    }

    /// Adds a required title.
    pub fn with_title(mut self, title: &str) -> Self {
        self.title = Some(title.to_owned());
        self
    }

    /// True when every set field except the index matches `node`. The
    /// title fields compare the node's title, or its
    /// [`AxNode::value_label`] when it has none; an empty `title` still
    /// asks for no title at all.
    pub fn matches(&self, node: &AxNode) -> bool {
        self.matches_with(node, true)
    }

    /// [`Selector::matches`] on the title alone, never a value: whether
    /// the node is addressed by what its title says. A selector that
    /// matches a node only through [`Selector::matches`] names it by its
    /// content (see [`Selector::by_value`]).
    pub fn matches_title(&self, node: &AxNode) -> bool {
        self.matches_with(node, false)
    }

    /// True when this selector matches `node` only through the node's
    /// value ([`AxNode::value_label`]): the text in it is the user's
    /// content (a file name), so it must not be stored as a route.
    pub fn by_value(&self, node: &AxNode) -> bool {
        self.matches(node) && !self.matches_title(node)
    }

    fn matches_with(&self, node: &AxNode, value: bool) -> bool {
        let own = node.title.as_deref().unwrap_or("");
        let label = match node.value_label() {
            Some(v) if value => v,
            _ => own,
        };
        self.role.as_deref().is_none_or(|r| role_eq(r, &node.role))
            && self.title.as_deref().is_none_or(|t| {
                if t.trim().is_empty() {
                    text_eq(t, own)
                } else {
                    text_eq(t, label)
                }
            })
            && self
                .title_contains
                .as_deref()
                .is_none_or(|t| text_contains(label, t))
            && self
                .identifier
                .as_deref()
                .is_none_or(|i| node.identifier.as_deref() == Some(i))
    }

    /// True when no field is set, so the selector would match everything.
    pub fn is_empty(&self) -> bool {
        self == &Selector::default()
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if let Some(r) = &self.role {
            parts.push(format!("role={r}"));
        }
        if let Some(t) = &self.title {
            parts.push(format!("title={t:?}"));
        }
        if let Some(t) = &self.title_contains {
            parts.push(format!("title~={t:?}"));
        }
        if let Some(i) = &self.identifier {
            parts.push(format!("id={i:?}"));
        }
        if let Some(i) = self.index {
            parts.push(format!("index={i}"));
        }
        f.write_str(&parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_marks_its_own_subtree_its_ancestors_and_what_lies_below_it() {
        let mut tree: AxTree = serde_json::from_str(
            r#"{"app":"a","root":{"role":"Application"},"captured_unix_ms":0}"#,
        )
        .unwrap();
        assert!(!tree.cut_inside(&[0]), "a complete tree has no cut");
        tree.partial = true;
        assert!(
            tree.cut_inside(&[0]),
            "partial with no cut recorded: anywhere"
        );
        tree.cuts = vec![vec![1, 2]];
        assert!(tree.cut_inside(&[1, 2]));
        assert!(tree.cut_inside(&[1]), "the cut lies below this node");
        assert!(tree.cut_inside(&[1, 2, 0]), "this node lies below the cut");
        assert!(!tree.cut_inside(&[0]));
        assert!(!tree.cut_inside(&[1, 3]));
    }

    #[test]
    fn find_path_addresses_the_node_find_returns() {
        let mut a = AxNode::new("Button");
        a.title = Some("Delete".into());
        let mut b = AxNode::new("Button");
        b.title = Some("Delete".into());
        b.identifier = Some("second".into());
        let mut group = AxNode::new("Group");
        group.children = vec![AxNode::new("StaticText"), b];
        let mut root = AxNode::new("Window");
        root.children = vec![a, group];

        let first = Selector::role("Button").with_title("Delete");
        assert_eq!(root.find_path(&first), Some(vec![0]));
        let mut second = first.clone();
        second.index = Some(1);
        let path = root.find_path(&second).unwrap();
        assert_eq!(path, vec![1, 1]);
        assert_eq!(root.at_path(&path), root.find(&second));
        assert_eq!(root.find_path(&Selector::role("Window")), Some(vec![]));
        let mut third = first.clone();
        third.index = Some(2);
        assert_eq!(root.find_path(&third), None);
        assert_eq!(root.at_path(&[5]), None);
    }

    fn sample() -> AxTree {
        let mut field = AxNode::new("TextField");
        field.identifier = Some("search".into());
        field.focused = true;
        field.value = Some("jack".into());
        let mut secret = AxNode::new("TextField");
        secret.secure = true;
        let mut send = AxNode::new("AXButton");
        send.title = Some(" Send ".into());
        let mut cancel = AxNode::new("Button");
        cancel.title = Some("Cancel".into());
        let mut root = AxNode::new("Application");
        root.children = vec![field, secret, send, cancel];
        AxTree {
            app: "fixture".into(),
            captured_unix_ms: 0,
            partial: false,
            pid: None,
            frontmost: true,
            window_title: Some("Main".into()),
            root,
            cuts: Vec::new(),
        }
    }

    #[test]
    fn selector_matches_by_role_title_and_id() {
        let t = sample();
        assert_eq!(t.root.find_all(&Selector::role("button")).len(), 2);
        assert!(t
            .root
            .find(&Selector::role("Button").with_title("send"))
            .is_some());
        assert!(t.root.find(&Selector::id("search")).is_some());
        assert!(t.root.find(&Selector::id("Search")).is_none());
        let second = Selector {
            index: Some(1),
            ..Selector::role("Button")
        };
        assert_eq!(
            t.root.find(&second).unwrap().title.as_deref(),
            Some("Cancel")
        );
        let part = Selector {
            title_contains: Some("anc".into()),
            ..Default::default()
        };
        assert_eq!(t.root.find_all(&part).len(), 1);
    }

    #[test]
    fn focused_node_is_found() {
        let t = sample();
        assert_eq!(
            t.root.focused_node().unwrap().identifier.as_deref(),
            Some("search")
        );
    }

    #[test]
    fn text_dump_is_bounded_and_hides_nothing_it_should_show() {
        let t = sample();
        let full = t.to_text(100);
        assert!(full.contains("TextField id=\"search\" value=\"jack\" focused"));
        assert!(full.contains("secure"));
        let short = t.to_text(2);
        assert!(short.contains("... 3 more elements"));
    }

    #[test]
    fn secure_values_are_never_printed_and_can_be_scrubbed() {
        let mut t = sample();
        t.root.children[1].value = Some("hunter2".into());
        assert!(!t.to_text(100).contains("hunter2"));
        t.root.scrub_secure();
        assert_eq!(t.root.children[1].value, None);
        assert_eq!(t.root.children[0].value.as_deref(), Some("jack"));
    }

    #[test]
    fn an_empty_title_contains_matches_nothing() {
        let t = sample();
        let empty = Selector {
            title_contains: Some(" ".into()),
            ..Default::default()
        };
        assert!(t.root.find_all(&empty).is_empty());
    }

    #[test]
    fn a_serialized_tree_holds_no_frame() {
        let mut t = sample();
        let frame = NodeFrame::from_points(1234.4, 567.6, 89.0, 21.0).unwrap();
        assert_eq!(
            frame,
            NodeFrame {
                x: 1234,
                y: 568,
                w: 89,
                h: 21
            }
        );
        t.root.frame = Some(frame);
        for c in &mut t.root.children {
            c.frame = Some(frame);
        }
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("frame"), "{json}");
        for n in ["1234", "568", "89"] {
            assert!(!json.contains(n), "{n} in {json}");
        }
        let back: AxTree = serde_json::from_str(&json).unwrap();
        let mut none = 0;
        back.root.walk(&mut |n| {
            assert_eq!(n.frame, None);
            none += 1;
        });
        assert_eq!(none, t.root.size());
        // The text dump has no frame either.
        assert!(!t.to_text(100).contains("1234"));
    }

    #[test]
    fn frames_round_meet_and_refuse_nonsense() {
        assert_eq!(NodeFrame::from_points(f64::NAN, 0.0, 1.0, 1.0), None);
        assert_eq!(NodeFrame::from_points(0.0, 0.0, -1.0, 1.0), None);
        let a = NodeFrame::from_points(0.0, 0.0, 100.0, 50.0).unwrap();
        let b = NodeFrame::from_points(50.0, 25.0, 100.0, 100.0).unwrap();
        assert_eq!(
            a.intersect(&b),
            NodeFrame::from_points(50.0, 25.0, 50.0, 25.0)
        );
        let far = NodeFrame::from_points(500.0, 0.0, 10.0, 10.0).unwrap();
        assert_eq!(a.intersect(&far), None);
        assert_eq!(a.centre(), (50, 25));
        assert!(NodeFrame::from_points(0.0, 0.0, 0.0, 10.0)
            .unwrap()
            .is_empty());
    }

    fn name_field(value: &str) -> AxNode {
        let mut n = AxNode::new("TextField");
        n.value = Some(value.into());
        n
    }

    #[test]
    fn an_untitled_name_field_is_matched_by_its_value() {
        let sel = Selector::role("TextField").with_title("report.txt");
        let n = name_field(" Report.txt ");
        assert!(sel.matches(&n));
        assert!(sel.by_value(&n));
        assert!(!sel.matches_title(&n));
        let part = Selector {
            title_contains: Some("port".into()),
            ..Default::default()
        };
        assert!(part.matches(&n));
        let mut root = AxNode::new("Row");
        root.children = vec![AxNode::new("Image"), n];
        assert_eq!(root.find_path(&sel), Some(vec![1]));
        // An empty title still asks for no title.
        assert!(Selector::role("TextField")
            .with_title("")
            .matches(&name_field("x")));
    }

    #[test]
    fn a_titled_node_matches_on_its_title_only() {
        let mut n = name_field("report.txt");
        n.title = Some("Name".into());
        assert!(!Selector::default().with_title("report.txt").matches(&n));
        assert!(Selector::default().with_title("name").matches(&n));
        assert!(!Selector::default().with_title("name").by_value(&n));
    }

    #[test]
    fn secure_unread_bodies_and_long_values_are_never_labels() {
        let sel = |t: &str| Selector::default().with_title(t);
        let mut secret = name_field("hunter2");
        secret.secure = true;
        assert!(!sel("hunter2").matches(&secret));
        let mut maybe = name_field("hunter2");
        maybe.identity_unread = true;
        assert!(
            !sel("hunter2").matches(&maybe),
            "maybe secure counts as secure"
        );
        let mut body = name_field("Dear Ann");
        body.role = "TextArea".into();
        assert!(!sel("Dear Ann").matches(&body));
        let mut web = name_field("Page");
        web.role = "AXWebArea".into();
        assert!(!sel("Page").matches(&web));
        assert!(!sel("one").matches(&name_field("one\ntwo")));
        let long = "x".repeat(VALUE_LABEL_MAX_CHARS + 1);
        assert!(!sel(&long).matches(&name_field(&long)));
        let edge = "x".repeat(VALUE_LABEL_MAX_CHARS);
        assert!(sel(&edge).matches(&name_field(&edge)));
        assert!(!sel("a").matches(&name_field("  ")));
    }

    #[test]
    fn selector_prints_its_text_form() {
        let s = Selector {
            index: Some(1),
            ..Selector::role("Button").with_title("Send")
        };
        assert_eq!(s.to_string(), "role=Button, title=\"Send\", index=1");
    }
}
