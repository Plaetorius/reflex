//! Finding and acting on elements of another app through `AXUIElement`.
//!
//! The sink resolves an action on a mirror of the tree `reflex_ax::MacAx`
//! hands the gate: the same root (the application element), the same walk
//! order and limits (`MacAxConfig`), the same role normalization
//! (`AXSecureTextField` is a secure `TextField`), the same title rule
//! (`AXTitle`, else `AXDescription`), and the same skipping of children
//! that do not answer. Paths into the mirror are therefore paths into the
//! tree the gate judged, and the node is found with the shared
//! [`AxNode::find_path`] semantics.
//!
//! Only role, subrole, title, description, identifier and enabled state are
//! read. A value (`AXValue`) is never read, so a secure field's contents
//! are never seen.

use super::ffi::{self, cf_string, string_of, Owned};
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
    /// Unlike `NSRunningApplication activateWithOptions:`, this is not
    /// subject to the cooperative activation of macOS 14 and later, which
    /// ignores an activation request from a process that is not active
    /// itself (a command-line tool or a background agent).
    pub fn set_frontmost(&self) -> Result<(), ActError> {
        self.set_true("AXFrontmost")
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

    /// The node `MacAx` would build for this element, without children.
    /// `Err` when the element does not answer, as `MacAx` then leaves it out.
    fn node(&self) -> Result<AxNode, ActError> {
        let id = self.identity()?;
        let mut node = AxNode::new(&id.role);
        node.title = id.title;
        node.identifier = id.identifier;
        node.secure = id.secure;
        node.enabled = self.bool_attr("AXEnabled").unwrap_or(true);
        Ok(node)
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

/// The app's tree as `MacAx` builds it, with the element behind every node.
pub struct Mirror {
    /// The tree, root first: the application element.
    pub root: AxNode,
    elements: ElementTree,
}

struct ElementTree {
    element: Element,
    children: Vec<ElementTree>,
}

impl Mirror {
    /// Walks the app's tree with `MacAx`'s limits (`MacAxConfig`): at most
    /// `max_nodes` nodes, children read only below `max_depth`, and the
    /// messaging timeout set on every element.
    pub fn read(app: Element, config: &reflex_ax::MacAxConfig) -> Result<Mirror, ActError> {
        let mut left = config.max_nodes;
        let limits = Limits {
            max_depth: config.max_depth,
            timeout_s: config.messaging_timeout.as_secs_f32(),
            deadline: std::time::Instant::now() + config.snapshot_budget,
        };
        let (root, elements) = build(app, 0, &mut left, &limits, false)?;
        Ok(Mirror { root, elements })
    }

    /// The element behind the node at `path`.
    pub fn element(&self, path: &[usize]) -> Option<&Element> {
        path.iter()
            .try_fold(&self.elements, |t, &i| t.children.get(i))
            .map(|t| &t.element)
    }
}

struct Limits {
    max_depth: usize,
    timeout_s: f32,
    deadline: std::time::Instant,
}

/// The same walk as `MacAx`'s (reflex-ax `mac.rs`, `Walk::node`): children
/// in `AXChildren` order, plus at the root every `AXWindows` window left
/// out of it; the first menu of the menu bar (the Apple menu) is kept
/// without its subtree; the node limit and the snapshot time budget stop
/// the walk. Any difference shifts paths, so this must follow that walk.
fn build(
    element: Element,
    depth: usize,
    left: &mut usize,
    limits: &Limits,
    prune: bool,
) -> Result<(AxNode, ElementTree), ActError> {
    *left = left.saturating_sub(1);
    element.set_timeout(limits.timeout_s);
    let mut node = element.node()?;
    let mut tree = ElementTree {
        element,
        children: Vec::new(),
    };
    if depth < limits.max_depth && !prune {
        let mut children = tree.element.children();
        if depth == 0 {
            for w in tree.element.elements("AXWindows") {
                if !children.iter().any(|c| c.same_as(&w)) {
                    children.push(w);
                }
            }
        }
        let menu_bar = node.role == "MenuBar";
        for (i, child) in children.into_iter().enumerate() {
            if *left == 0 || std::time::Instant::now() >= limits.deadline {
                break;
            }
            // A child that vanished or did not answer is left out, as in
            // `MacAx`, so paths stay aligned with the gated tree.
            if let Ok((n, t)) = build(child, depth + 1, left, limits, menu_bar && i == 0) {
                node.children.push(n);
                tree.children.push(t);
            }
        }
    }
    Ok((node, tree))
}

/// The pid of the app the accessibility server reports as focused
/// (`AXFocusedApplication` of the system-wide element), read now. `None`
/// when it does not answer. Only the app's identity is read.
pub fn focused_app_pid(timeout_s: f32) -> Option<i32> {
    // SAFETY: Create rule; the result is owned (+1) or null.
    let raw = unsafe { ffi::AXUIElementCreateSystemWide() };
    // SAFETY: `raw` comes from a Create function.
    let system = Element(unsafe { Owned::from_create(raw) }?);
    system.set_timeout(timeout_s);
    let app = system.copy_attr("AXFocusedApplication").ok().flatten()?;
    let mut pid: i32 = 0;
    // SAFETY: `app` is a valid AXUIElement held by `app`; `pid` is a valid
    // out-pointer.
    let err = unsafe { ffi::AXUIElementGetPid(app.get(), &mut pid) };
    (err == ffi::kAXErrorSuccess && pid > 0).then_some(pid)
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
