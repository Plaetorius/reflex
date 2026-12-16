//! [`WindowControl`] for [`MacAx`]: window actions through accessibility
//! and app hiding through `NSRunningApplication`.
//!
//! The app id resolves to one process by [`MacAx::resolve_pid`] (pins and
//! verified copies included). Each action first checks that its attribute
//! is settable (`AXUIElementIsAttributeSettable`), that the close button
//! exists and is enabled, or that `AXRaise` is listed, and returns a typed
//! [`WindowError`] without acting otherwise. No value is read.

use crate::mac::{copy_attr, copy_attrs, elements, flag, set_timeout};
use crate::windows::{
    perform, perform_hide, Performed, WindowAction, WindowControl, WindowError, WindowState,
};
use crate::MacAx;
use objc2_app_kit::NSRunningApplication;
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType};
use reflex_types::{AppId, AxError as RxError, WindowFlags};
use std::ptr::{self, NonNull};
use std::sync::mpsc;
use std::time::Duration;

/// A live window of an app, from [`WindowControl::target_window`] on
/// [`MacAx`]. Every call messages the app with the reader's messaging
/// timeout. Use it on the thread that created it.
#[derive(Debug)]
pub struct MacWindow {
    el: CFRetained<AXUIElement>,
    app: AppId,
    pid: i32,
}

impl MacWindow {
    /// The process the window belongs to.
    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The app id it was found through.
    pub fn app(&self) -> &AppId {
        &self.app
    }
}

/// An accessibility error met while reaching the app or a window.
fn reach(app: &AppId, what: &'static str, e: AXError) -> WindowError {
    match e {
        AXError::APIDisabled => WindowError::Source(RxError::NotTrusted),
        AXError::InvalidUIElement => WindowError::Source(RxError::AppNotFound(app.clone())),
        other => WindowError::Refused {
            what,
            code: other.0,
        },
    }
}

/// An accessibility error met on a window found earlier.
fn on_window(what: &'static str, e: AXError) -> WindowError {
    match e {
        AXError::APIDisabled => WindowError::Source(RxError::NotTrusted),
        AXError::InvalidUIElement => WindowError::Gone,
        AXError::AttributeUnsupported | AXError::ActionUnsupported | AXError::NoValue => {
            WindowError::Unsupported(what)
        }
        other => WindowError::Refused {
            what,
            code: other.0,
        },
    }
}

fn element(v: Option<CFRetained<CFType>>) -> Option<CFRetained<AXUIElement>> {
    v?.downcast::<AXUIElement>().ok()
}

impl MacAx {
    /// [`perform`] on `app`'s window: subscribes to the app first, then
    /// finds the window, skips the action when its goal holds, acts and
    /// waits up to `timeout` for the post-state. When the subscription
    /// cannot be made, only the timed re-reads are left.
    pub fn window_action(
        &self,
        app: &AppId,
        action: WindowAction,
        timeout: Duration,
    ) -> Result<Performed<WindowState>, WindowError> {
        let sub = self.subscribe_scoped(app);
        let closed = mpsc::channel::<reflex_types::AxEvent>().1;
        let events = sub.as_ref().map_or(&closed, |s| &**s);
        perform(self, app, action, events, timeout)
    }

    /// [`perform_hide`] on `app`, subscribed first like
    /// [`MacAx::window_action`].
    pub fn hide_app(
        &self,
        app: &AppId,
        hidden: bool,
        timeout: Duration,
    ) -> Result<Performed<bool>, WindowError> {
        let sub = self.subscribe_scoped(app);
        let closed = mpsc::channel::<reflex_types::AxEvent>().1;
        let events = sub.as_ref().map_or(&closed, |s| &**s);
        perform_hide(self, app, hidden, events, timeout)
    }

    /// The flags of `app`'s front window, as [`AxSource::window_flags`]
    /// defines it: `AXFocusedWindow`, else `AXMainWindow`, else the first
    /// of `AXWindows` (minimized windows are listed there). `Ok(None)` when
    /// every one of those reads succeeded and found no window. A failed
    /// read is an error, so the answer is unknown, never "no window".
    ///
    /// [`AxSource::window_flags`]: reflex_types::AxSource::window_flags
    pub fn front_window_flags(&self, app: &AppId) -> Result<Option<WindowFlags>, WindowError> {
        let (pid, root) = self.application_element(app)?;
        let mut found = None;
        for attr in ["AXFocusedWindow", "AXMainWindow"] {
            let v = copy_attr(&root, &CFString::from_static_str(attr))
                .map_err(|e| reach(app, attr, e))?;
            if let Some(w) = element(v) {
                found = Some(w);
                break;
            }
        }
        if found.is_none() {
            let windows = copy_attr(&root, &CFString::from_static_str("AXWindows"))
                .map_err(|e| reach(app, "AXWindows", e))?;
            found = elements(windows.as_ref()).into_iter().next();
        }
        let Some(el) = found else {
            return Ok(None);
        };
        set_timeout(&el, self.timeout_secs());
        let window = MacWindow {
            el,
            app: app.clone(),
            pid,
        };
        let state = self.window_state(&window)?;
        if !state.exists {
            // Gone between the two reads: not known which window is front.
            return Err(WindowError::Gone);
        }
        Ok(Some(WindowFlags {
            minimized: state.minimized,
            full_screen: state.full_screen,
        }))
    }

    fn application_element(
        &self,
        app: &AppId,
    ) -> Result<(i32, CFRetained<AXUIElement>), WindowError> {
        let pid = self.resolve_pid(app).map_err(WindowError::Source)?;
        // SAFETY: `AXUIElementCreateApplication` returns a new element under
        // the Create rule; `CFRetained` releases it. A dead pid only makes
        // later calls fail.
        let el = unsafe { AXUIElement::new_application(pid) };
        set_timeout(&el, self.timeout_secs());
        Ok((pid, el))
    }

    /// Sets a boolean window attribute after checking it is settable.
    fn set_flag(&self, w: &MacWindow, attr: &'static str, on: bool) -> Result<(), WindowError> {
        let name = CFString::from_static_str(attr);
        let mut settable: u8 = 0;
        // SAFETY: `el` is a valid element and `settable` a live local
        // Boolean the call writes into.
        let err = unsafe {
            w.el.is_attribute_settable(&name, NonNull::from(&mut settable))
        };
        if err != AXError::Success {
            return Err(on_window(attr, err));
        }
        // An attribute the window does not have reads as not settable in
        // some apps: tell the two apart by reading it.
        if copy_attr(&w.el, &name)
            .map_err(|e| on_window(attr, e))?
            .is_none()
        {
            return Err(WindowError::Unsupported(attr));
        }
        if settable == 0 {
            return Err(WindowError::NotSettable(attr));
        }
        // SAFETY: `el` is valid; these attributes take a CFBoolean.
        let err = unsafe { w.el.set_attribute_value(&name, CFBoolean::new(on)) };
        if err != AXError::Success {
            return Err(on_window(attr, err));
        }
        Ok(())
    }

    fn press_close(&self, w: &MacWindow) -> Result<(), WindowError> {
        const WHAT: &str = "AXCloseButton";
        let button = element(
            copy_attr(&w.el, &CFString::from_static_str(WHAT)).map_err(|e| on_window(WHAT, e))?,
        )
        .ok_or(WindowError::Unsupported(WHAT))?;
        set_timeout(&button, self.timeout_secs());
        let enabled = copy_attr(&button, &CFString::from_static_str("AXEnabled"))
            .map_err(|e| on_window(WHAT, e))?;
        if flag(enabled.as_ref()) == Some(false) {
            return Err(WindowError::Disabled(WHAT));
        }
        // SAFETY: `button` is a valid element and the action a CFString.
        let err = unsafe { button.perform_action(&CFString::from_static_str("AXPress")) };
        if err != AXError::Success {
            return Err(on_window(WHAT, err));
        }
        Ok(())
    }

    fn raise(&self, w: &MacWindow) -> Result<(), WindowError> {
        const WHAT: &str = "AXRaise";
        let mut out: *const CFArray = ptr::null();
        // SAFETY: `out` is a live local the call writes into; on success the
        // array follows the Copy rule and is owned once by `CFRetained`.
        let err = unsafe { w.el.copy_action_names(NonNull::from(&mut out)) };
        if err != AXError::Success {
            return Err(on_window(WHAT, err));
        }
        let listed = NonNull::new(out.cast_mut()).is_some_and(|p| {
            // SAFETY: owned +1 reference, see above.
            let arr: CFRetained<CFArray> = unsafe { CFRetained::from_raw(p) };
            // SAFETY: an action name array holds CFStrings; each item is
            // still checked by `downcast_ref`.
            let arr: &CFArray<CFType> = unsafe { &*(&*arr as *const CFArray).cast() };
            arr.iter().any(|n| {
                n.downcast_ref::<CFString>()
                    .is_some_and(|s| s.to_string() == WHAT)
            })
        });
        if !listed {
            return Err(WindowError::Unsupported(WHAT));
        }
        // SAFETY: `el` is a valid element and the action a CFString.
        let err = unsafe { w.el.perform_action(&CFString::from_static_str(WHAT)) };
        if err != AXError::Success {
            return Err(on_window(WHAT, err));
        }
        Ok(())
    }
}

/// Window flags read together by [`WindowControl::window_state`].
const STATE: [&str; 3] = ["AXMinimized", "AXFullScreen", "AXMain"];

impl WindowControl for MacAx {
    type Window = MacWindow;

    fn target_window(&self, app: &AppId, action: WindowAction) -> Result<MacWindow, WindowError> {
        let (pid, root) = self.application_element(app)?;
        let found = if action == WindowAction::Restore {
            let windows = copy_attr(&root, &CFString::from_static_str("AXWindows"))
                .map_err(|e| reach(app, "AXWindows", e))?;
            let minimized = CFString::from_static_str("AXMinimized");
            elements(windows.as_ref()).into_iter().find(|w| {
                set_timeout(w, self.timeout_secs());
                flag(copy_attr(w, &minimized).ok().flatten().as_ref()) == Some(true)
            })
        } else {
            let mut found = None;
            for attr in ["AXFocusedWindow", "AXMainWindow"] {
                let v = copy_attr(&root, &CFString::from_static_str(attr))
                    .map_err(|e| reach(app, attr, e))?;
                if let Some(w) = element(v) {
                    found = Some(w);
                    break;
                }
            }
            found
        };
        let el = found.ok_or(WindowError::NoWindow)?;
        set_timeout(&el, self.timeout_secs());
        Ok(MacWindow {
            el,
            app: app.clone(),
            pid,
        })
    }

    fn act(&self, w: &MacWindow, action: WindowAction) -> Result<(), WindowError> {
        match action {
            WindowAction::Minimize => self.set_flag(w, "AXMinimized", true),
            WindowAction::Restore => self.set_flag(w, "AXMinimized", false),
            WindowAction::EnterFullScreen => self.set_flag(w, "AXFullScreen", true),
            WindowAction::ExitFullScreen => self.set_flag(w, "AXFullScreen", false),
            WindowAction::Close => self.press_close(w),
            WindowAction::Raise => self.raise(w),
        }
    }

    fn window_state(&self, w: &MacWindow) -> Result<WindowState, WindowError> {
        let names: Vec<CFRetained<CFString>> =
            STATE.iter().map(|n| CFString::from_static_str(n)).collect();
        let names = CFArray::from_retained_objects(&names);
        // SAFETY: erasing the element type of an array of CFStrings; the
        // accessibility call reads it as an untyped CFArray of CFStrings.
        let names: CFRetained<CFArray> = unsafe { CFRetained::cast_unchecked(names) };
        match copy_attrs(&w.el, &names) {
            // A slot the window cannot answer holds an error value, which
            // `flag` reads as `None`.
            Ok(v) => Ok(WindowState {
                exists: true,
                minimized: flag(v.first()),
                full_screen: flag(v.get(1)),
                main: flag(v.get(2)),
            }),
            Err(AXError::InvalidUIElement) => Ok(WindowState::GONE),
            Err(e) => Err(on_window("window state", e)),
        }
    }

    /// `NSRunningApplication.hide` / `unhide` on the resolved process. A
    /// `false` answer (the system refused) is `Refused` with code 0.
    fn set_hidden(&self, app: &AppId, hidden: bool) -> Result<(), WindowError> {
        let pid = self.resolve_pid(app).map_err(WindowError::Source)?;
        let running = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| WindowError::Source(RxError::AppNotFound(app.clone())))?;
        let ok = if hidden {
            running.hide()
        } else {
            running.unhide()
        };
        if ok {
            Ok(())
        } else {
            Err(WindowError::Refused {
                what: if hidden { "hide" } else { "unhide" },
                code: 0,
            })
        }
    }

    /// The app's own `AXHidden`, read live. Not
    /// `NSRunningApplication.isHidden`, which changes only when this
    /// process's main run loop runs.
    fn is_hidden(&self, app: &AppId) -> Result<bool, WindowError> {
        const WHAT: &str = "AXHidden";
        let (_, root) = self.application_element(app)?;
        let v =
            copy_attr(&root, &CFString::from_static_str(WHAT)).map_err(|e| reach(app, WHAT, e))?;
        flag(v.as_ref()).ok_or(WindowError::Unsupported(WHAT))
    }
}
