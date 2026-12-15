//! Finding and acting on elements of another app through `AXUIElement`.
//!
//! Only role, title, description and identifier are read. A value
//! (`AXValue`) is never read, so a secure field's contents are never seen.

use super::ffi::{self, cf_string, string_of, Owned};
use reflex_types::{ActError, AxNode, Selector};

/// Most elements visited while looking for one, so a huge tree cannot stall
/// a step.
const MAX_NODES: usize = 5000;
/// Deepest level visited.
const MAX_DEPTH: usize = 64;
/// Longest wait for one accessibility call to the app, in seconds.
const MESSAGING_TIMEOUT_S: f32 = 1.0;

/// One accessibility element, owned.
pub struct Element(Owned);

impl Element {
    /// The application element of a process.
    pub fn application(pid: i32) -> Result<Element, ActError> {
        // SAFETY: AXUIElementCreateApplication takes any pid and returns an
        // owned element (+1), or null.
        let raw = unsafe { ffi::AXUIElementCreateApplication(pid) };
        // SAFETY: `raw` comes from a Create function.
        let owned = unsafe { Owned::from_create(raw) }
            .ok_or_else(|| ActError::Platform(format!("no accessibility element for pid {pid}")))?;
        // SAFETY: `owned` is a valid AXUIElement. A failure only leaves the
        // default timeout in place.
        unsafe { ffi::AXUIElementSetMessagingTimeout(owned.get(), MESSAGING_TIMEOUT_S) };
        Ok(Element(owned))
    }

    fn copy_attr(&self, name: &str) -> Option<Owned> {
        let attr = cf_string(name);
        let mut out: ffi::CFTypeRef = std::ptr::null();
        // SAFETY: `self.0` is a valid AXUIElement, `attr` a valid CFString,
        // and `out` a valid out-pointer. On success `out` holds an owned
        // (+1) reference, per the Copy naming rule.
        let err = unsafe { ffi::AXUIElementCopyAttributeValue(self.0.get(), attr.get(), &mut out) };
        if err != ffi::kAXErrorSuccess {
            return None;
        }
        // SAFETY: `out` was returned by a Copy function.
        unsafe { Owned::from_create(out) }
    }

    fn string_attr(&self, name: &str) -> Option<String> {
        self.copy_attr(name).and_then(|v| string_of(v.get()))
    }

    fn children(&self) -> Vec<Element> {
        let Some(array) = self.copy_attr("AXChildren") else {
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

    /// Role, title and identifier as a node, for selector matching. The
    /// title falls back to the description, as many controls only have one.
    fn node(&self) -> AxNode {
        let role = self.string_attr("AXRole").unwrap_or_default();
        let role = role.strip_prefix("AX").unwrap_or(&role).to_owned();
        let mut node = AxNode::new(&role);
        node.title = self
            .string_attr("AXTitle")
            .filter(|t| !t.is_empty())
            .or_else(|| self.string_attr("AXDescription"));
        node.identifier = self.string_attr("AXIdentifier");
        node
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
        let attr = cf_string("AXFocused");
        // SAFETY: valid element and attribute; kCFBooleanTrue is a constant
        // CF object that lives for the whole process.
        let err = unsafe {
            ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), ffi::kCFBooleanTrue)
        };
        check(err, "AXFocused")
    }

    /// Sets `AXSelected` to true.
    pub fn select(&self) -> Result<(), ActError> {
        let attr = cf_string("AXSelected");
        // SAFETY: as in `focus`.
        let err = unsafe {
            ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), ffi::kCFBooleanTrue)
        };
        check(err, "AXSelected")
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

/// Walks the app's tree in document order and returns the `n`th element
/// (from zero) for which `want` is true.
fn nth_matching(app: &Element, n: usize, want: &dyn Fn(&AxNode) -> bool) -> Option<Element> {
    let mut seen = 0usize;
    let mut found = 0usize;
    // Depth-first, children pushed in reverse so they pop in order.
    let mut stack: Vec<(Element, usize)> =
        app.children().into_iter().rev().map(|e| (e, 1)).collect();
    while let Some((el, depth)) = stack.pop() {
        seen += 1;
        if seen > MAX_NODES {
            return None;
        }
        if want(&el.node()) {
            if found == n {
                return Some(el);
            }
            found += 1;
        }
        if depth < MAX_DEPTH {
            stack.extend(el.children().into_iter().rev().map(|c| (c, depth + 1)));
        }
    }
    None
}

/// The element `selector` addresses, with the same matching rules as
/// [`Selector::matches`] and its index.
pub fn find(app: &Element, selector: &Selector) -> Result<Element, ActError> {
    if selector.is_empty() {
        return Err(ActError::Invalid(
            "an empty selector matches everything".into(),
        ));
    }
    nth_matching(app, selector.index.unwrap_or(0), &|n| selector.matches(n))
        .ok_or_else(|| ActError::NotFound(selector.to_string()))
}

/// The row or item titled `label`: a list-like row first, any element second.
pub fn find_choice(app: &Element, label: &str) -> Result<Element, ActError> {
    let rowish = ["Row", "Cell", "MenuItem", "Outline"];
    let titled = |n: &AxNode| {
        n.title
            .as_deref()
            .is_some_and(|t| t.trim().to_lowercase() == label.trim().to_lowercase())
    };
    nth_matching(app, 0, &|n| {
        titled(n) && rowish.iter().any(|r| n.role.eq_ignore_ascii_case(r))
    })
    .or_else(|| nth_matching(app, 0, &titled))
    .ok_or_else(|| ActError::NotFound(format!("no item titled {label:?}")))
}
