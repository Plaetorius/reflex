//! The pixel route's pointer on macOS: the front process, the window under
//! a point (`CGWindowListCopyWindowInfo`), and a left click or the events of
//! a gesture (any button's down, up and drag, a move) posted through the
//! sink's own event code (tagged with `REFLEX_EVENT_TAG`).

use super::ffi;
use crate::pixel::{HitElement, Pointer, PointerEvent, ScreenPoint, WindowAt};
use reflex_types::ActError;
use std::ffi::c_void;

/// Parents read above the element under a point, for the hit test.
const HIT_ANCESTORS: usize = 3;
/// The accessibility messaging timeout of a hit test, in seconds.
const HIT_TIMEOUT_S: f32 = 0.5;

/// A [`Pointer`] over Quartz events and the window server's window list.
///
/// The window under a point is the first on-screen window, front to back,
/// whose bounds contain it, whatever its transparency: a clear window of
/// another app can still take the click. The one exception is the process
/// set with [`MacPointer::ignoring`], for an embedding app whose own overlay
/// (a drawn pointer that ignores mouse events) sits over the target.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacPointer {
    ignored: Option<i32>,
}

impl MacPointer {
    /// Ignores no window.
    pub fn new() -> Self {
        Self::default()
    }

    /// Skips the windows of process `pid` when looking under a point. Only
    /// for windows that never take a click.
    pub fn ignoring(mut self, pid: i32) -> Self {
        self.ignored = Some(pid);
        self
    }
}

/// One number from a window's dictionary.
///
/// # Safety
/// `dict` must be a valid CFDictionary for the call.
unsafe fn number<T: Default>(
    dict: ffi::CFDictionaryRef,
    key: ffi::CFStringRef,
    kind: isize,
) -> Option<T> {
    // SAFETY: `dict` and `key` are valid; the value is borrowed (Get rule).
    let v = unsafe { ffi::CFDictionaryGetValue(dict, key) };
    if v.is_null() {
        return None;
    }
    let mut out = T::default();
    // SAFETY: `v` is a CFNumber per the window list's documented schema;
    // `out` has the size `kind` names.
    let ok = unsafe { ffi::CFNumberGetValue(v, kind, (&mut out as *mut T).cast::<c_void>()) };
    (ok != 0).then_some(out)
}

impl Pointer for MacPointer {
    fn front_pid(&self) -> Option<i32> {
        reflex_ax::front_pid()
    }

    fn window_at(&self, point: ScreenPoint) -> Option<WindowAt> {
        // SAFETY: a plain query; the result is owned (+1) or null.
        let list = unsafe {
            ffi::CGWindowListCopyWindowInfo(
                ffi::kCGWindowListOptionOnScreenOnly | ffi::kCGWindowListExcludeDesktopElements,
                ffi::kCGNullWindowID,
            )
        };
        // SAFETY: `list` comes from a Copy function.
        let list = unsafe { ffi::Owned::from_create(list) }?;
        // SAFETY: `list` is a valid CFArray.
        let count = unsafe { ffi::CFArrayGetCount(list.get()) };
        for i in 0..count {
            // SAFETY: `i` is in range; the dictionary is borrowed from the
            // array, which outlives this loop.
            let dict = unsafe { ffi::CFArrayGetValueAtIndex(list.get(), i) };
            if dict.is_null() {
                continue;
            }
            // SAFETY: `dict` is a window dictionary; the keys are the
            // framework's constants.
            let (bounds, pid, layer) = unsafe {
                let b = ffi::CFDictionaryGetValue(dict, ffi::kCGWindowBounds);
                let mut rect = ffi::CGRect::default();
                let has_rect =
                    !b.is_null() && ffi::CGRectMakeWithDictionaryRepresentation(b, &mut rect);
                (
                    has_rect.then_some(rect),
                    number::<i32>(dict, ffi::kCGWindowOwnerPID, ffi::kCFNumberSInt32Type),
                    number::<i32>(dict, ffi::kCGWindowLayer, ffi::kCFNumberSInt32Type),
                )
            };
            let Some(r) = bounds else { continue };
            let inside = point.x >= r.origin.x
                && point.x < r.origin.x + r.size.width
                && point.y >= r.origin.y
                && point.y < r.origin.y + r.size.height;
            if !inside {
                continue;
            }
            // A window whose owner cannot be read could be anyone's.
            let pid = pid?;
            if self.ignored == Some(pid) {
                continue;
            }
            return Some(WindowAt {
                pid,
                menu_bar: layer.is_none_or(|l| l >= ffi::kCGMainMenuWindowLevel),
            });
        }
        None
    }

    fn click(&self, point: ScreenPoint) -> Result<(), ActError> {
        super::input::post_click(point.x, point.y)
    }

    fn post(&self, event: &PointerEvent) -> Result<(), ActError> {
        super::input::post_pointer_event(event)
    }

    fn elements_at(&self, pid: i32, point: ScreenPoint) -> Option<Vec<HitElement>> {
        super::ax::elements_at(pid, point.x, point.y, HIT_ANCESTORS, HIT_TIMEOUT_S)
    }
}
