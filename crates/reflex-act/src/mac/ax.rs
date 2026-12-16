//! The application-level accessibility calls the macOS sink makes on its
//! own: bringing an app forward (`AXRaise`, `AXMain`, `AXFocused` on its
//! main window, `AXFrontmost` on the app) and reading its `AXMainWindow`,
//! `AXHidden` and `AXFrontmost` flags.
//!
//! Elements inside an app are never found here: the sink reaches the node
//! the gate judged through `reflex_ax::MacAx::element_at`. No value
//! (`AXValue`) is read.

use super::ffi::{self, cf_string, Owned};
use reflex_types::ActError;

/// `kAXErrorAttributeUnsupported`: the element has no such attribute.
const AX_ATTRIBUTE_UNSUPPORTED: ffi::AXErrorCode = -25205;
/// `kAXErrorNoValue`: the attribute has no value.
const AX_NO_VALUE: ffi::AXErrorCode = -25212;

/// One accessibility element, owned.
pub struct Element(Owned);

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

    /// Performs an accessibility action, such as `AXPress`.
    pub fn perform(&self, action: &str) -> Result<(), ActError> {
        let name = cf_string(action);
        // SAFETY: both references are valid for the call.
        let err = unsafe { ffi::AXUIElementPerformAction(self.0.get(), name.get()) };
        check(err, action)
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

    fn set_true(&self, name: &str) -> Result<(), ActError> {
        let attr = cf_string(name);
        // SAFETY: valid element and attribute; kCFBooleanTrue is a constant
        // CF object that lives for the whole process.
        let err = unsafe {
            ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), ffi::kCFBooleanTrue)
        };
        check(err, name)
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
