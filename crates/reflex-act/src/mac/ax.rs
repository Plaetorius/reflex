//! The application-level accessibility calls the macOS sink makes on its
//! own: bringing an app forward (`AXRaise`, `AXMain`, `AXFocused` on its
//! main window, `AXFrontmost` on the app) and reading its `AXMainWindow`,
//! `AXHidden` and `AXFrontmost` flags.
//!
//! Elements inside an app are never found here: the sink reaches the node
//! the gate judged through `reflex_ax::MacAx::element_at`. No value
//! (`AXValue`) is read, but a window's `AXPosition` and `AXSize` for the
//! placement calls ([`Frames`]), and the role, title and string value of
//! the element under a point for the pixel route's hit test
//! ([`elements_at`]: compared with the gated node, never kept or printed).

use super::ffi::{self, cf_string, Owned};
use reflex_types::ActError;

/// `kAXErrorAttributeUnsupported`: the element has no such attribute.
const AX_ATTRIBUTE_UNSUPPORTED: ffi::AXErrorCode = -25205;
/// `kAXErrorNoValue`: the attribute has no value.
const AX_NO_VALUE: ffi::AXErrorCode = -25212;
/// Not an accessibility code: a value that is not readable text, reported
/// as a failed read by [`Element::read_string`].
const AX_NOT_TEXT: ffi::AXErrorCode = i32::MIN;
/// The role or subrole of a secure text field.
const SECURE_TEXT_FIELD: &str = "AXSecureTextField";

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

    /// A string attribute; `None` when it is missing or not a string.
    fn string_attr(&self, name: &str) -> Option<String> {
        self.read_string(name).ok().flatten()
    }

    /// A string attribute with a failed read visible: `Ok(None)` when the
    /// element has no such attribute or no value, `Err` when it did not
    /// answer or the value is not readable text.
    fn read_string(&self, name: &str) -> Result<Option<String>, ffi::AXErrorCode> {
        let Some(v) = self.copy_attr(name)? else {
            return Ok(None);
        };
        // SAFETY: `v` is a valid CF object held for the call.
        unsafe { ffi::rust_string(v.get()) }
            .map(Some)
            .ok_or(AX_NOT_TEXT)
    }

    /// The element's parent (`AXParent`).
    fn parent(&self) -> Option<Element> {
        let v = self.copy_attr("AXParent").ok().flatten()?;
        Some(Element(v))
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

/// The window placement means over accessibility, for
/// [`crate::system::place_window`]: one process, its focused (else main)
/// window, the displays' bounds below the app's menu bar.
pub struct Frames {
    /// The process of the target app, as the caller pinned it.
    pub pid: i32,
    /// The messaging timeout of each call, in seconds.
    pub timeout_s: f32,
}

fn window_error(err: ffi::AXErrorCode, what: &'static str) -> reflex_ax::WindowError {
    use reflex_ax::WindowError;
    match err {
        AX_ATTRIBUTE_UNSUPPORTED => WindowError::Unsupported(what),
        // kAXErrorInvalidUIElement: the window went away.
        -25202 => WindowError::Gone,
        e => WindowError::Refused { what, code: e },
    }
}

impl Element {
    fn window_for_placement(&self) -> Option<Element> {
        self.copy_attr("AXFocusedWindow")
            .ok()
            .flatten()
            .or_else(|| self.copy_attr("AXMainWindow").ok().flatten())
            .map(Element)
    }

    /// An `AXValue` attribute of type `kind` read into `T`.
    fn value_attr<T: Default>(&self, name: &str, kind: ffi::AXValueType) -> Option<T> {
        let v = self.copy_attr(name).ok().flatten()?;
        let mut out = T::default();
        // SAFETY: `v` is a valid CF object; its type is checked before
        // AXValueGetValue, which writes a `T` (the C struct of `kind`) to
        // a valid out-pointer.
        let ok = unsafe {
            ffi::CFGetTypeID(v.get()) == ffi::AXValueGetTypeID()
                && ffi::AXValueGetValue(v.get(), kind, (&mut out as *mut T).cast()) != 0
        };
        ok.then_some(out)
    }

    fn frame(&self) -> Option<reflex_ax::Frame> {
        let p: ffi::CGPoint = self.value_attr("AXPosition", ffi::kAXValueCGPointType)?;
        let s: ffi::CGSize = self.value_attr("AXSize", ffi::kAXValueCGSizeType)?;
        Some(reflex_ax::Frame {
            x: p.x,
            y: p.y,
            w: s.width,
            h: s.height,
        })
    }

    fn set_value<T>(
        &self,
        name: &'static str,
        kind: ffi::AXValueType,
        value: &T,
    ) -> Result<(), reflex_ax::WindowError> {
        // SAFETY: `value` points to the C struct of `kind` for the call;
        // the result is owned (+1) or null.
        let v = unsafe { Owned::from_create(ffi::AXValueCreate(kind, (value as *const T).cast())) }
            .ok_or(reflex_ax::WindowError::Unsupported(name))?;
        let attr = cf_string(name);
        // SAFETY: valid element, attribute and value for the call.
        let err = unsafe { ffi::AXUIElementSetAttributeValue(self.0.get(), attr.get(), v.get()) };
        match err {
            ffi::kAXErrorSuccess => Ok(()),
            e => Err(window_error(e, name)),
        }
    }
}

/// Each active display's bounds: global points, origin at the top left of
/// the main display, as accessibility frames are.
fn display_bounds() -> Vec<reflex_ax::Frame> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: the list has room for 16 ids and the call writes at most that
    // many, and their count; both pointers live for the call.
    if unsafe { ffi::CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) } != 0 {
        return Vec::new();
    }
    ids[..(count as usize).min(ids.len())]
        .iter()
        .map(|&d| {
            // SAFETY: a display id from the list; the call only reads it.
            let r = unsafe { ffi::CGDisplayBounds(d) };
            reflex_ax::Frame {
                x: r.origin.x,
                y: r.origin.y,
                w: r.size.width,
                h: r.size.height,
            }
        })
        .collect()
}

impl crate::system::WindowFrames for Frames {
    type Window = Element;

    fn frame_window(&self, _app: &reflex_types::AppId) -> Result<Element, reflex_ax::WindowError> {
        let app = Element::application(self.pid, self.timeout_s)
            .map_err(|_| reflex_ax::WindowError::NoWindow)?;
        app.window_for_placement()
            .ok_or(reflex_ax::WindowError::NoWindow)
    }

    fn read_frame(
        &self,
        window: &Element,
    ) -> Result<Option<reflex_ax::Frame>, reflex_ax::WindowError> {
        Ok(window.frame())
    }

    fn usable_area(
        &self,
        _app: &reflex_types::AppId,
        frame: reflex_ax::Frame,
    ) -> Option<reflex_ax::Frame> {
        let displays = display_bounds();
        let (cx, cy) = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
        let inside =
            |d: &reflex_ax::Frame| cx >= d.x && cx < d.x + d.w && cy >= d.y && cy < d.y + d.h;
        let distance = |d: &reflex_ax::Frame| {
            let dx = (d.x + d.w / 2.0 - cx).abs();
            let dy = (d.y + d.h / 2.0 - cy).abs();
            dx * dx + dy * dy
        };
        let display = displays.iter().find(|d| inside(d)).copied().or_else(|| {
            displays
                .iter()
                .copied()
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        })?;
        // Below the menu bar: its height as the app reports it (the Dock is
        // not taken out; the system keeps a window off it when it can).
        let bar = Element::application(self.pid, self.timeout_s)
            .ok()
            .and_then(|app| app.copy_attr("AXMenuBar").ok().flatten().map(Element))
            .and_then(|bar| bar.frame())
            .map_or(0.0, |f| f.h.clamp(0.0, 64.0));
        Some(reflex_ax::Frame {
            y: display.y + bar,
            h: display.h - bar,
            ..display
        })
    }

    fn set_position(&self, window: &Element, x: f64, y: f64) -> Result<(), reflex_ax::WindowError> {
        window.set_value(
            "AXPosition",
            ffi::kAXValueCGPointType,
            &ffi::CGPoint { x, y },
        )
    }

    fn set_size(&self, window: &Element, w: f64, h: f64) -> Result<(), reflex_ax::WindowError> {
        window.set_value(
            "AXSize",
            ffi::kAXValueCGSizeType,
            &ffi::CGSize {
                width: w,
                height: h,
            },
        )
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

/// The element of process `pid` under the global point (`x`, `y`)
/// (`AXUIElementCopyElementAtPosition` on the app's element, so only that
/// process's elements are found), then up to `ancestors` of its parents,
/// innermost first: role, title, identifier, frame, and a string value
/// unless the element is a secure text field ([`hit_element`]). `None` when
/// nothing could be read there or a role could not be read.
pub fn elements_at(
    pid: i32,
    x: f64,
    y: f64,
    ancestors: usize,
    timeout_s: f32,
) -> Option<Vec<crate::pixel::HitElement>> {
    let app = Element::application(pid, timeout_s).ok()?;
    let mut raw: ffi::AXUIElementRef = std::ptr::null();
    // Screen points fit an f32 with room to spare.
    #[allow(clippy::cast_possible_truncation)]
    let (fx, fy) = (x as f32, y as f32);
    // SAFETY: `app` is a valid AXUIElement and `raw` a valid out-pointer;
    // on success it holds an owned (+1) element, per the Copy rule.
    let err = unsafe { ffi::AXUIElementCopyElementAtPosition(app.0.get(), fx, fy, &mut raw) };
    if err != ffi::kAXErrorSuccess {
        return None;
    }
    // SAFETY: `raw` was returned by a Copy function.
    let mut el = Element(unsafe { Owned::from_create(raw) }?);
    el.set_timeout(timeout_s);
    let mut out = Vec::new();
    loop {
        out.push(hit_element(&el)?);
        if out.len() > ancestors {
            break;
        }
        match el.parent() {
            Some(p) => {
                p.set_timeout(timeout_s);
                el = p;
            }
            None => break,
        }
    }
    Some(out)
}

/// True for a secure text field: `AXSecureTextField` as its role or its
/// subrole, or a subrole that could not be read (fail closed: it may be a
/// secure field's). Only an absent subrole or one read as something else
/// counts as not secure.
fn is_secure<E>(role: &str, subrole: &Result<Option<String>, E>) -> bool {
    role == SECURE_TEXT_FIELD
        || match subrole {
            Ok(sub) => sub.as_deref() == Some(SECURE_TEXT_FIELD),
            Err(_) => true,
        }
}

/// One element of a hit test. A role or subrole of `AXSecureTextField`, or
/// a subrole that could not be read, makes it secure, and its value is
/// then never read; a title that could not be read is reported as unread,
/// not as absent. `None` when its role could not be read.
fn hit_element(el: &Element) -> Option<crate::pixel::HitElement> {
    let role = el.read_string("AXRole").ok().flatten()?;
    let secure = is_secure(&role, &el.read_string("AXSubrole"));
    let (title, title_unread) = match el.read_string("AXTitle") {
        Ok(t) => (t, false),
        Err(_) => (None, true),
    };
    Some(crate::pixel::HitElement {
        role,
        title,
        title_unread,
        value: if secure {
            None
        } else {
            el.string_attr("AXValue")
        },
        identifier: el.string_attr("AXIdentifier"),
        frame: el.frame(),
        secure,
    })
}

#[cfg(test)]
mod secure_tests {
    use super::is_secure;

    #[test]
    fn a_failed_subrole_read_or_a_secure_role_is_secure() {
        let unread: Result<Option<String>, i32> = Err(-25204);
        assert!(is_secure("AXTextField", &unread));
        assert!(is_secure("AXSecureTextField", &Ok::<_, i32>(None)));
        assert!(is_secure(
            "AXTextField",
            &Ok::<_, i32>(Some("AXSecureTextField".into()))
        ));
    }

    #[test]
    fn only_an_absent_or_other_subrole_is_not_secure() {
        assert!(!is_secure("AXTextField", &Ok::<_, i32>(None)));
        assert!(!is_secure(
            "AXTextField",
            &Ok::<_, i32>(Some("AXSearchField".into()))
        ));
    }
}
