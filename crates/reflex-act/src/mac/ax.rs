//! Finding and acting on elements of another app through `AXUIElement`.
//!
//! The sink never walks an app on its own. It finds the node in a tree
//! `reflex_ax::MacAx` read (the tree the gate judged, during a delivery),
//! with the shared [`AxNode::find_path`] semantics, and then reaches the
//! live element behind that node with [`element_at`]: down the tree's path,
//! level by level, checking each element's identity against its node. Role
//! and title follow `MacAx`'s rules (`AXSecureTextField` is a secure
//! `TextField`; the title is `AXTitle`, else `AXDescription`).
//!
//! Only role, subrole, title, description, identifier and the app-level
//! flags are read here. A value (`AXValue`) is never read, so a secure
//! field's contents are never seen.

use super::ffi::{self, cf_string, string_of, Owned};
use crate::resolve::{self, Misaligned};
use reflex_types::{ActError, AxNode};

/// `kAXErrorAttributeUnsupported`: the element has no such attribute.
const AX_ATTRIBUTE_UNSUPPORTED: ffi::AXErrorCode = -25205;
/// `kAXErrorNoValue`: the attribute has no value.
const AX_NO_VALUE: ffi::AXErrorCode = -25212;

/// One accessibility element, owned.
pub struct Element(Owned);

/// What the gate compares: role, title, identifier and secure state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub role: String,
    pub title: Option<String>,
    pub identifier: Option<String>,
    pub secure: bool,
}

impl Identity {
    /// Whether this identity is the one `node` was read with.
    pub fn matches(&self, node: &AxNode) -> bool {
        self.role == node.role
            && self.title == node.title
            && self.identifier == node.identifier
            && self.secure == node.secure
    }
}

impl Element {
    /// The application element of a process.
    pub fn application(pid: i32, timeout_s: f32) -> Result<Element, ActError> {
        // SAFETY: AXUIElementCreateApplication takes any pid and returns an
        // owned element (+1), or null.
        let raw = unsafe { ffi::AXUIElementCreateApplication(pid) };
        // SAFETY: `raw` comes from a Create function.
        let owned = unsafe { Owned::from_create(raw) }
            .ok_or_else(|| ActError::Platform(format!("no accessibility element for pid {pid}")))?;
        let el = Element(owned);
        el.set_timeout(timeout_s);
        Ok(el)
    }

    fn set_timeout(&self, timeout_s: f32) {
        // SAFETY: `self.0` is a valid AXUIElement. A failure only leaves the
        // default timeout in place.
        unsafe { ffi::AXUIElementSetMessagingTimeout(self.0.get(), timeout_s) };
    }

    /// Copies an attribute. `Ok(None)` when the element has no such
    /// attribute or no value; `Err` when the element did not answer.
    fn copy_attr(&self, name: &str) -> Result<Option<Owned>, ffi::AXErrorCode> {
        let attr = cf_string(name);
        let mut out: ffi::CFTypeRef = std::ptr::null();
        // SAFETY: `self.0` is a valid AXUIElement, `attr` a valid CFString,
        // and `out` a valid out-pointer. On success `out` holds an owned
        // (+1) reference, per the Copy naming rule.
        let err = unsafe { ffi::AXUIElementCopyAttributeValue(self.0.get(), attr.get(), &mut out) };
        match err {
            ffi::kAXErrorSuccess => {
                // SAFETY: `out` was returned by a Copy function.
                Ok(unsafe { Owned::from_create(out) })
            }
            AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE => Ok(None),
            e => Err(e),
        }
    }

    fn string_attr(&self, name: &str) -> Option<String> {
        self.copy_attr(name)
            .ok()
            .flatten()
            .and_then(|v| string_of(v.get()))
            .filter(|s| !s.is_empty())
    }

    fn bool_attr(&self, name: &str) -> Option<bool> {
        let v = self.copy_attr(name).ok().flatten()?;
        // SAFETY: `v` is a valid CF object; only its type and boolean value
        // are read, after the type check.
        unsafe {
            if ffi::CFGetTypeID(v.get()) == ffi::CFBooleanGetTypeID() {
                Some(ffi::CFBooleanGetValue(v.get()) != 0)
            } else {
                None
            }
        }
    }

    fn children(&self) -> Vec<Element> {
        self.elements("AXChildren")
    }

    /// The elements of an array attribute; empty when it is not an array.
    fn elements(&self, attr: &str) -> Vec<Element> {
        let Some(array) = self.copy_attr(attr).ok().flatten() else {
            return Vec::new();
        };
        let a = array.get();
        // SAFETY: `a` is a valid CF object held by `array`. The type is
        // checked before array calls, indices stay below the count, and each
        // child is retained before `array` is released.
        unsafe {
            if ffi::CFGetTypeID(a) != ffi::CFArrayGetTypeID() {
                return Vec::new();
            }
            (0..ffi::CFArrayGetCount(a))
                .filter_map(|i| Owned::retain(ffi::CFArrayGetValueAtIndex(a, i)))
                .map(Element)
                .collect()
        }
    }

    /// The element's parent (`AXParent`), if it answers with one.
    fn parent(&self) -> Option<Element> {
        self.copy_attr("AXParent").ok().flatten().map(Element)
    }

    /// Whether both handles name the same accessibility element.
    fn same_as(&self, other: &Element) -> bool {
        // SAFETY: both are valid CF objects held by their `Owned`.
        unsafe { ffi::CFEqual(self.0.get(), other.0.get()) != 0 }
    }

    /// The raw role, as the platform names it (`AXTextArea`).
    pub fn raw_role(&self) -> Option<String> {
        self.string_attr("AXRole")
    }

    /// Role, title, identifier and secure state, read now, normalized as
    /// `MacAx` does. `Err` when the element did not answer.
    pub fn identity(&self) -> Result<Identity, ActError> {
        let raw_role = match self.copy_attr("AXRole") {
            Ok(v) => v
                .and_then(|v| string_of(v.get()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "AXUnknown".into()),
            Err(e) => {
                return Err(ActError::NotFound(format!(
                    "the element no longer answers (AXError {e})"
                )))
            }
        };
        let raw_subrole = self.string_attr("AXSubrole");
        let secure =
            raw_role == "AXSecureTextField" || raw_subrole.as_deref() == Some("AXSecureTextField");
        let role = if raw_role == "AXSecureTextField" {
            "TextField".to_owned()
        } else {
            raw_role.strip_prefix("AX").unwrap_or(&raw_role).to_owned()
        };
        let title = self
            .string_attr("AXTitle")
            .or_else(|| self.string_attr("AXDescription"));
        Ok(Identity {
            role,
            title,
            identifier: self.string_attr("AXIdentifier"),
            secure,
        })
    }

    /// Performs an accessibility action, such as `AXPress`.
    pub fn perform(&self, action: &str) -> Result<(), ActError> {
        let name = cf_string(action);
        // SAFETY: both references are valid for the call.
        let err = unsafe { ffi::AXUIElementPerformAction(self.0.get(), name.get()) };
        check(err, action)
    }

    /// Sets `AXFocused` to true.
    pub fn focus(&self) -> Result<(), ActError> {
        self.set_true("AXFocused")
    }

    /// Sets `AXFrontmost` to true on an application element: the
    /// accessibility server brings the app forward with its key window.
    /// The fallback of `MacInput`'s activation when LaunchServices did not
    /// bring the app forward.
    pub fn set_frontmost(&self) -> Result<(), ActError> {
        self.set_true("AXFrontmost")
    }

    /// On an application element: `AXRaise` on its main window (else its
    /// first window), and `AXMain` and `AXFocused` set on it. Failures are
    /// ignored; the caller checks the system's front.
    pub fn raise_main_window(&self) {
        let window = self
            .copy_attr("AXMainWindow")
            .ok()
            .flatten()
            .map(Element)
            .or_else(|| self.elements("AXWindows").into_iter().next());
        if let Some(w) = window {
            let _ = w.perform("AXRaise");
            let _ = w.set_true("AXMain");
            let _ = w.set_true("AXFocused");
        }
    }

    /// Sets `AXSelected` to true.
    pub fn select(&self) -> Result<(), ActError> {
        self.set_true("AXSelected")
    }

    fn set_true(&self, name: &str) -> Result<(), ActError> {
        let attr = cf_string(name);
        // SAFETY: valid element and attribute; kCFBooleanTrue is a constant
        // CF object that lives for the whole process.
        let err = unsafe {
            ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), ffi::kCFBooleanTrue)
        };
        check(err, name)
    }

    /// Sets `AXValue` to a string. Writing a secure field is allowed; its
    /// value is never read back.
    pub fn set_value(&self, value: &str) -> Result<(), ActError> {
        let attr = cf_string("AXValue");
        let v = cf_string(value);
        // SAFETY: valid element, attribute and CFString value.
        let err = unsafe { ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), v.get()) };
        check(err, "AXValue")
    }
}

fn check(err: ffi::AXErrorCode, what: &str) -> Result<(), ActError> {
    match err {
        ffi::kAXErrorSuccess => Ok(()),
        ffi::kAXErrorActionUnsupported => Err(ActError::Unsupported(format!(
            "the element does not support {what}"
        ))),
        ffi::kAXErrorAPIDisabled => Err(ActError::Platform(
            "accessibility permission is not granted".into(),
        )),
        e => Err(ActError::Platform(format!(
            "{what} failed with AXError {e}"
        ))),
    }
}

/// Longest chain of parents followed up from the focused element.
const MAX_CHAIN: usize = 64;

/// The live element behind the node at `path` of `root`, a tree
/// `reflex_ax::MacAx` read from the application element `app`.
///
/// The walk down follows the tree level by level. The tree keeps only the
/// children its walk read, so a tree index is the live index only when no
/// earlier sibling was left out; each step therefore places the tree's
/// child among the live children:
///
/// 1. the same number of children: the index, if the live child's identity
///    (role, title, identifier, secure state) matches;
/// 2. a table, list, outline or grid: the walk reads its first `max_rows`
///    children, so an index below that is the live index; past it, the walk
///    read only the row on the way to the focused element, found through
///    the focused element's parents;
/// 3. otherwise the in-order matching of [`resolve::align`], refused when
///    the child cannot be told apart from a sibling the walk left out.
///
/// Every element taken is one whose identity matches its tree node, read
/// now: an element that changed since the walk is refused.
pub fn element_at(
    app: Element,
    root: &AxNode,
    path: &[usize],
    max_rows: usize,
    timeout_s: f32,
) -> Result<Element, ActError> {
    let gone = || ActError::NotFound("the resolved element is gone".into());
    let mut node = root;
    let mut cur: Option<Element> = None;
    for (depth, &k) in path.iter().enumerate() {
        let want = node.children.get(k).ok_or_else(gone)?;
        let parent = cur.as_ref().unwrap_or(&app);
        let mut kids = parent.children();
        if depth == 0 {
            // As the walk does: every window, even one left out of
            // `AXChildren`.
            for w in app.elements("AXWindows") {
                if !kids.iter().any(|c| c.same_as(&w)) {
                    kids.push(w);
                }
            }
        }
        for kid in &kids {
            kid.set_timeout(timeout_s);
        }
        let i = locate(&app, parent, &kids, node, k, max_rows)?;
        node = want;
        cur = Some(kids.swap_remove(i));
    }
    match cur {
        Some(el) => Ok(el),
        None => {
            // The path names the application element itself.
            let now = app.identity()?;
            if now.matches(root) {
                Ok(app)
            } else {
                Err(changed(root))
            }
        }
    }
}

fn changed(node: &AxNode) -> ActError {
    ActError::NotFound(format!(
        "the {} changed after it was resolved; not acting on it",
        node.role
    ))
}

/// Index among `kids`, the live children of `parent`, of child `k` of
/// `node`. See [`element_at`].
fn locate(
    app: &Element,
    parent: &Element,
    kids: &[Element],
    node: &AxNode,
    k: usize,
    max_rows: usize,
) -> Result<usize, ActError> {
    let tree = &node.children;
    let want = &tree[k];
    let mut ids: Vec<Option<Option<Identity>>> = (0..kids.len()).map(|_| None).collect();
    let mut same = |i: usize, t: &AxNode| -> bool {
        ids[i]
            .get_or_insert_with(|| kids[i].identity().ok())
            .as_ref()
            .is_some_and(|id| id.matches(t))
    };
    if kids.len() == tree.len() && same(k, want) {
        return Ok(k);
    }
    if resolve::has_rows(&node.role) {
        if k < max_rows {
            if k < kids.len() && same(k, want) {
                return Ok(k);
            }
        } else if let Some(i) = focused_child(app, parent, kids) {
            if same(i, want) {
                return Ok(i);
            }
        }
    }
    resolve::align(kids.len(), tree.len(), k, |a, t| same(a, &tree[t])).map_err(|e| match e {
        Misaligned::Changed => changed(want),
        Misaligned::Ambiguous => ActError::NotFound(format!(
            "the {} cannot be told apart from a sibling the walk left out; not acting on it",
            want.role
        )),
    })
}

/// Index among `kids` of the child of `parent` on the way to the app's
/// focused element, if the focus is under `parent`.
fn focused_child(app: &Element, parent: &Element, kids: &[Element]) -> Option<usize> {
    let mut up = app
        .copy_attr("AXFocusedUIElement")
        .ok()
        .flatten()
        .map(Element)?;
    for _ in 0..MAX_CHAIN {
        let p = up.parent()?;
        if p.same_as(parent) {
            return kids.iter().position(|c| c.same_as(&up));
        }
        up = p;
    }
    None
}

/// The process the system says is frontmost, read now from LaunchServices
/// (`GetFrontProcess`, the front application `lsappinfo front` reports).
/// `None` when it cannot be read: a caller that needs the target in front
/// then treats it as not in front.
///
/// Not the app's own `AXFrontmost`, which some apps (Obsidian) report
/// wrongly. Not `AXFocusedApplication` of the system-wide element nor
/// `NSWorkspace.frontmostApplication` either: measured in a long-running
/// test process, both kept naming the process that was in front when they
/// were first read for seconds after another app came forward, while
/// `GetFrontProcess` and the window server's window order followed at
/// once. The read does not message any app, so `_timeout_s` does not
/// apply; it is kept for callers.
pub fn system_frontmost_pid(_timeout_s: f32) -> Option<i32> {
    let mut psn = ffi::ProcessSerialNumber::default();
    let mut pid: i32 = 0;
    // SAFETY: both functions take valid out-pointers to plain values and
    // write only through them.
    let ok =
        unsafe { ffi::GetFrontProcess(&mut psn) == 0 && ffi::GetProcessPID(&psn, &mut pid) == 0 };
    (ok && pid > 0).then_some(pid)
}

/// Whether the process's application element has a main window
/// (`AXMainWindow`). `None` when the app did not answer.
pub fn has_main_window(pid: i32, timeout_s: f32) -> Option<bool> {
    let app = Element::application(pid, timeout_s).ok()?;
    match app.copy_attr("AXMainWindow") {
        Ok(v) => Some(v.is_some()),
        Err(_) => None,
    }
}

/// `AXHidden` and `AXFrontmost` of a process's application element, read
/// now from the accessibility server. `None` for an attribute that did not
/// answer.
pub fn app_flags(pid: i32, timeout_s: f32) -> (Option<bool>, Option<bool>) {
    match Element::application(pid, timeout_s) {
        Ok(app) => (app.bool_attr("AXHidden"), app.bool_attr("AXFrontmost")),
        Err(_) => (None, None),
    }
}
