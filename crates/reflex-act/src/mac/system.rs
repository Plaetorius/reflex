//! The macOS means of the system commands ([`crate::system`]), all public
//! APIs, none of them run by a test that runs by default:
//!
//! - volume: the default output device's virtual main volume
//!   (`kAudioHardwareServiceDeviceProperty_VirtualMainVolume` through
//!   `AudioHardwareServiceGetPropertyData`/`SetPropertyData`, AudioToolbox);
//! - mute: `kAudioDevicePropertyMute` on the output scope of that device
//!   (`AudioObjectGetPropertyData`/`SetPropertyData`, CoreAudio);
//! - media keys: a system-defined event (`NSEvent
//!   otherEventWithType:NSEventTypeSystemDefined`, subtype 8, the
//!   `NX_KEYTYPE_*` codes of `IOKit/hidsystem/ev_keymap.h`), posted at the
//!   HID level, so the system's media key handler (the app playing) gets it;
//! - lock screen: Control-Command-Q, Apple's documented "Lock Screen"
//!   shortcut (support.apple.com/en-us/102650), its Q translated through
//!   the active keyboard layout, posted at the HID level. No
//!   public API locks the screen directly; the alternatives are a private
//!   framework or a tool that recent systems no longer ship;
//! - screenshot toolbar: Screenshot.app (`com.apple.screenshot.launcher`)
//!   started through LaunchServices by bundle id. It shows the toolbar;
//!   Reflex captures nothing;
//! - brightness: the brightness keys as system-defined events
//!   (`NX_KEYTYPE_BRIGHTNESS_UP` / `_DOWN`), like the media keys;
//! - sleep: `/usr/bin/pmset sleepnow` (documented in `man pmset`);
//! - Mission Control: Mission Control.app (`com.apple.exposelauncher`)
//!   through LaunchServices;
//! - Show Desktop, Spotlight, selection screenshot (and Mission Control
//!   without its app): the user's own binding, read from the symbolic
//!   hotkeys preference (`com.apple.symbolichotkeys`,
//!   `AppleSymbolicHotKeys`, through `CFPreferences`), posted at the HID
//!   level with its modifier keys;
//! - appearance, the trash, log out, restart, shut down: Apple Events,
//!   through `/usr/bin/osascript` with fixed scripts (System Events'
//!   `appearance preferences` and `log out` / `restart` / `shut down`, the
//!   Finder's `empty trash`). The Automation permission is checked first
//!   with `AEDeterminePermissionToAutomateTarget` and `askUserIfNeeded`
//!   false: nothing here shows the consent prompt. Without the permission
//!   the call is `Unsupported` and nothing is sent.
//!
//! Every posted event carries [`super::REFLEX_EVENT_TAG`], so the kill
//! switch does not count it as the user's input.

use super::ffi;
use super::REFLEX_EVENT_TAG;
use crate::system::{
    AutomationConsent, AutomationProbe, Hotkey, HotkeyEntry, KnownFolder, MediaKey, SessionEnd,
    ShortcutError, SystemControl,
};
use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSPasteboard, NSWorkspace};
use objc2_foundation::{
    NSArray, NSFileManager, NSPoint, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
};
use reflex_types::ActError;
use std::ffi::c_void;
use std::process::Command;
use std::time::Duration;

type AudioObjectId = u32;
type OsStatus = i32;

#[repr(C)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

const fn four(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const SYSTEM_OBJECT: AudioObjectId = 1;
const DEFAULT_OUTPUT_DEVICE: u32 = four(b"dOut");
const SCOPE_GLOBAL: u32 = four(b"glob");
const SCOPE_OUTPUT: u32 = four(b"outp");
const ELEMENT_MAIN: u32 = 0;
const DEVICE_MUTE: u32 = four(b"mute");
const VIRTUAL_MAIN_VOLUME: u32 = four(b"vmvc");

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectHasProperty(id: AudioObjectId, address: *const PropertyAddress) -> u8;
    fn AudioObjectGetPropertyData(
        id: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    fn AudioObjectSetPropertyData(
        id: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data: *const c_void,
    ) -> OsStatus;
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioHardwareServiceHasProperty(id: AudioObjectId, address: *const PropertyAddress) -> u8;
    fn AudioHardwareServiceGetPropertyData(
        id: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    fn AudioHardwareServiceSetPropertyData(
        id: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data: *const c_void,
    ) -> OsStatus;
}

/// `NX_KEYTYPE_PLAY`, `NX_KEYTYPE_NEXT`, `NX_KEYTYPE_PREVIOUS`,
/// `NX_KEYTYPE_BRIGHTNESS_UP`, `NX_KEYTYPE_BRIGHTNESS_DOWN`.
const fn media_code(key: MediaKey) -> isize {
    match key {
        MediaKey::PlayPause => 16,
        MediaKey::Next => 17,
        MediaKey::Previous => 18,
        MediaKey::BrightnessUp => 2,
        MediaKey::BrightnessDown => 3,
    }
}

/// The event subtype of media keys (`NX_SUBTYPE_AUX_CONTROL_BUTTONS`,
/// `IOKit/hidsystem/IOLLEvent.h`).
const AUX_CONTROL_BUTTONS: i16 = 8;

/// The bundle id of Screenshot.app.
pub const SCREENSHOT_BUNDLE: &str = "com.apple.screenshot.launcher";

/// The macOS [`SystemControl`]. Holds nothing: every call reads the
/// current default output device.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacSystem;

fn status(what: &str, s: OsStatus) -> Result<(), ActError> {
    if s == 0 {
        Ok(())
    } else {
        Err(ActError::Platform(format!("{what} failed (status {s})")))
    }
}

fn output_device() -> Result<AudioObjectId, ActError> {
    let addr = PropertyAddress {
        selector: DEFAULT_OUTPUT_DEVICE,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    };
    let mut id: AudioObjectId = 0;
    let mut size = std::mem::size_of::<AudioObjectId>() as u32;
    // SAFETY: `addr` is a valid address; `id` is a writable u32 and `size`
    // says so; no qualifier.
    let s = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM_OBJECT,
            &addr,
            0,
            std::ptr::null(),
            &mut size,
            (&mut id as *mut AudioObjectId).cast(),
        )
    };
    status("reading the default output device", s)?;
    if id == 0 {
        return Err(ActError::Platform("no default output device".into()));
    }
    Ok(id)
}

fn volume_address() -> PropertyAddress {
    PropertyAddress {
        selector: VIRTUAL_MAIN_VOLUME,
        scope: SCOPE_OUTPUT,
        element: ELEMENT_MAIN,
    }
}

fn mute_address() -> PropertyAddress {
    PropertyAddress {
        selector: DEVICE_MUTE,
        scope: SCOPE_OUTPUT,
        element: ELEMENT_MAIN,
    }
}

/// Posts one Quartz event at the HID level, tagged as Reflex's.
///
/// # Safety
/// `ev` must be a valid CGEvent.
unsafe fn post_tagged(ev: ffi::CGEventRef) {
    // SAFETY: per this function's contract `ev` is valid; the field is a
    // documented integer field.
    unsafe {
        ffi::CGEventSetIntegerValueField(ev, ffi::kCGEventSourceUserData, REFLEX_EVENT_TAG);
        ffi::CGEventPost(ffi::kCGHIDEventTap, ev);
    }
}

fn media_event(key: MediaKey, down: bool) -> Result<(), ActError> {
    let state: isize = if down { 0xa } else { 0xb };
    let flags = NSEventModifierFlags((state as usize) << 8);
    let data1 = (media_code(key) << 16) | (state << 8);
    let ev = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::SystemDefined,
        NSPoint::new(0.0, 0.0),
        flags,
        0.0,
        0,
        None,
        AUX_CONTROL_BUTTONS,
        data1,
        -1,
    )
    .ok_or_else(|| ActError::Platform("cannot create a media key event".into()))?;
    let cg = ev
        .CGEvent()
        .ok_or_else(|| ActError::Platform("a media key event has no Quartz event".into()))?;
    let ptr: *const _ = &*cg;
    // SAFETY: `cg` is a valid CGEvent retained for this scope.
    unsafe { post_tagged(ptr.cast_mut().cast()) };
    Ok(())
}

impl SystemControl for MacSystem {
    fn volume(&self) -> Result<f32, ActError> {
        let dev = output_device()?;
        let addr = volume_address();
        // SAFETY: valid device id and address.
        if unsafe { AudioHardwareServiceHasProperty(dev, &addr) } == 0 {
            return Err(ActError::Platform(
                "the output device has no volume control".into(),
            ));
        }
        let mut v: f32 = 0.0;
        let mut size = std::mem::size_of::<f32>() as u32;
        // SAFETY: `v` is a writable f32 and `size` says so.
        let s = unsafe {
            AudioHardwareServiceGetPropertyData(
                dev,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut v as *mut f32).cast(),
            )
        };
        status("reading the volume", s)?;
        Ok(v)
    }

    fn set_volume(&self, volume: f32) -> Result<(), ActError> {
        let dev = output_device()?;
        let addr = volume_address();
        let v = volume.clamp(0.0, 1.0);
        // SAFETY: `v` is a readable f32 of the given size.
        let s = unsafe {
            AudioHardwareServiceSetPropertyData(
                dev,
                &addr,
                0,
                std::ptr::null(),
                std::mem::size_of::<f32>() as u32,
                (&v as *const f32).cast(),
            )
        };
        status("setting the volume", s)
    }

    fn muted(&self) -> Result<bool, ActError> {
        let dev = output_device()?;
        let addr = mute_address();
        // SAFETY: valid device id and address.
        if unsafe { AudioObjectHasProperty(dev, &addr) } == 0 {
            return Err(ActError::Platform(
                "the output device cannot be muted".into(),
            ));
        }
        let mut m: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: `m` is a writable u32 and `size` says so.
        let s = unsafe {
            AudioObjectGetPropertyData(
                dev,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut m as *mut u32).cast(),
            )
        };
        status("reading mute", s)?;
        Ok(m != 0)
    }

    fn set_muted(&self, muted: bool) -> Result<(), ActError> {
        let dev = output_device()?;
        let addr = mute_address();
        let m: u32 = muted.into();
        // SAFETY: `m` is a readable u32 of the given size.
        let s = unsafe {
            AudioObjectSetPropertyData(
                dev,
                &addr,
                0,
                std::ptr::null(),
                std::mem::size_of::<u32>() as u32,
                (&m as *const u32).cast(),
            )
        };
        status("setting mute", s)
    }

    fn media_key(&self, key: MediaKey) -> Result<(), ActError> {
        media_event(key, true)?;
        media_event(key, false)
    }

    fn lock_screen(&self) -> Result<(), ActError> {
        // Control-Command-Q is a menu key equivalent, matched by the
        // character Q: the key that types Q on the user's layout (AZERTY
        // has it where US has A), the ANSI one only without a layout.
        let layouts = super::layout::current();
        let keycode = super::keys::keycode("q", true, layouts.as_deref()).ok_or_else(|| {
            ActError::Unsupported("no key types Q on this keyboard layout".into())
        })?;
        self.post_hotkey(Hotkey {
            keycode,
            flags: ffi::kCGEventFlagMaskControl | ffi::kCGEventFlagMaskCommand,
        })
    }

    fn screenshot_toolbar(&self) -> Result<(), ActError> {
        open_app(SCREENSHOT_BUNDLE, true)
    }

    fn sleep_now(&self) -> Result<(), ActError> {
        let out = Command::new("/usr/bin/pmset")
            .arg("sleepnow")
            .output()
            .map_err(|e| ActError::Platform(format!("cannot run pmset: {e}")))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(ActError::Platform("pmset refused to sleep".into()))
        }
    }

    fn toggle_dark_mode(&self) -> Result<(bool, bool), ActError> {
        automation_allowed(SYSTEM_EVENTS_BUNDLE)?;
        let out = osascript(TOGGLE_DARK)?;
        let mut words = out.split_whitespace().map(parse_bool);
        match (words.next(), words.next()) {
            (Some(Some(before)), Some(Some(after))) => Ok((before, after)),
            _ => Err(ActError::Platform(
                "the appearance could not be read back".into(),
            )),
        }
    }

    fn dark_mode(&self) -> Result<bool, ActError> {
        automation_allowed(SYSTEM_EVENTS_BUNDLE)?;
        parse_bool(osascript(READ_DARK)?.trim())
            .ok_or_else(|| ActError::Platform("the appearance could not be read".into()))
    }

    fn open_system_app(&self, bundle_id: &str) -> Result<(), ActError> {
        open_app(bundle_id, true)
    }

    fn symbolic_hotkey(&self, id: u32) -> Result<Option<HotkeyEntry>, ActError> {
        let prefs = read_symbolic_hotkeys().map_err(ActError::from)?;
        match prefs {
            None => Ok(None),
            Some(dict) => hotkey_entry(&dict, id).map_err(ActError::from),
        }
    }

    fn post_hotkey(&self, key: Hotkey) -> Result<(), ActError> {
        // SAFETY: plain constructor; the result is owned (+1) or null.
        let source = unsafe { ffi::CGEventSourceCreate(ffi::kCGEventSourceStatePrivate) };
        if source.is_null() {
            return Err(ActError::Platform("cannot create an event source".into()));
        }
        let source = Owned(source);
        // The modifier keys go down and up around the key, each with the
        // flags held so far: at the HID level the window server takes the
        // modifier state from these events.
        let mods = super::keys::modifier_keys_of(key.flags);
        let mut held = key.flags & !mods.iter().fold(0, |a, (_, f)| a | f);
        let post = |code: u16, down: bool, flags: u64| -> Result<(), ActError> {
            // SAFETY: `source.0` is a valid source; the result is owned or
            // null, checked below, and released by `Owned`.
            let ev = Owned(unsafe { ffi::CGEventCreateKeyboardEvent(source.0, code, down) });
            if ev.0.is_null() {
                return Err(ActError::Platform("cannot create a key event".into()));
            }
            // SAFETY: `ev.0` is a valid event just created.
            unsafe {
                ffi::CGEventSetFlags(ev.0, flags);
                post_tagged(ev.0);
            }
            Ok(())
        };
        for &(code, flag) in &mods {
            held |= flag;
            post(code, true, held)?;
        }
        post(key.keycode, true, key.flags)?;
        post(key.keycode, false, key.flags)?;
        for &(code, flag) in mods.iter().rev() {
            held &= !flag;
            post(code, false, held)?;
        }
        Ok(())
    }

    fn empty_trash(&self) -> Result<(), ActError> {
        automation_allowed(FINDER_BUNDLE)?;
        osascript(EMPTY_TRASH_SCRIPT).map(|_| ())
    }

    fn end_session(&self, how: SessionEnd) -> Result<(), ActError> {
        automation_allowed(SYSTEM_EVENTS_BUNDLE)?;
        let script = match how {
            SessionEnd::LogOut => "tell application \"System Events\" to log out",
            SessionEnd::Restart => "tell application \"System Events\" to restart",
            SessionEnd::ShutDown => "tell application \"System Events\" to shut down",
        };
        osascript(script).map(|_| ())
    }

    fn open_folder(&self, folder: KnownFolder) -> Result<(), ActError> {
        let url = folder_url(folder)?;
        // The same means as an `open` step: LaunchServices through
        // `/usr/bin/open`, an argument vector, `-u` so the next argument is
        // only ever a URL; `-b` so the Finder opens it, whatever app the
        // user made the handler of folders.
        let out = Command::new("/usr/bin/open")
            .arg("-b")
            .arg(FINDER_BUNDLE)
            .arg("-u")
            .arg(url)
            .output()
            .map_err(|e| ActError::Platform(format!("cannot run open: {e}")))?;
        if !out.status.success() {
            return Err(ActError::Platform(format!(
                "the Finder did not open the {folder:?} folder"
            )));
        }
        finder_came_forward(&NSWorkspace::sharedWorkspace(), "the folder")
    }

    fn reveal_front_document(&self) -> Result<(), ActError> {
        let ws = NSWorkspace::sharedWorkspace();
        let front = ws
            .frontmostApplication()
            .ok_or_else(|| ActError::NotFound("no app is in front".into()))?;
        let url = front_document(front.processIdentifier())?;
        ws.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        finder_came_forward(&ws, "the document")
    }
}

/// The check of a Finder call: the Finder is the frontmost app at one of
/// [`FINDER_REREADS`], counted from now. `Platform` otherwise.
fn finder_came_forward(ws: &NSWorkspace, what: &str) -> Result<(), ActError> {
    let start = std::time::Instant::now();
    for mark in FINDER_REREADS {
        std::thread::sleep(mark.saturating_sub(start.elapsed()));
        let finder = ws
            .frontmostApplication()
            .and_then(|a| a.bundleIdentifier())
            .is_some_and(|b| b.to_string() == FINDER_BUNDLE);
        if finder {
            return Ok(());
        }
    }
    Err(ActError::Platform(format!(
        "the Finder did not come forward with {what}"
    )))
}

/// When the frontmost app is read again after a Finder call. Fixed reads,
/// not a poll.
const FINDER_REREADS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(150),
    Duration::from_millis(500),
    Duration::from_millis(1500),
];

/// The general pasteboard's change count (`NSPasteboard changeCount`). The
/// pasteboard's contents are never read.
pub fn pasteboard_change_count() -> i64 {
    NSPasteboard::generalPasteboard().changeCount() as i64
}

/// The URL string of `folder`, resolved now through `NSFileManager` for the
/// current user, and only when it is a folder that exists. The path is
/// never put in an error message.
fn folder_url(folder: KnownFolder) -> Result<String, ActError> {
    let fm = NSFileManager::defaultManager();
    let url = match folder {
        KnownFolder::Home => Some(fm.homeDirectoryForCurrentUser()),
        other => {
            let dir = match other {
                KnownFolder::Downloads => NSSearchPathDirectory::DownloadsDirectory,
                KnownFolder::Documents => NSSearchPathDirectory::DocumentDirectory,
                _ => NSSearchPathDirectory::DesktopDirectory,
            };
            fm.URLsForDirectory_inDomains(dir, NSSearchPathDomainMask::UserDomainMask)
                .firstObject()
        }
    };
    let missing = || ActError::NotFound(format!("no {folder:?} folder for this user"));
    let url = url.ok_or_else(missing)?;
    let is_dir = url.isFileURL()
        && url
            .path()
            .is_some_and(|p| std::path::Path::new(&p.to_string()).is_dir());
    if !is_dir {
        return Err(missing());
    }
    url.absoluteString()
        .map(|s| s.to_string())
        .ok_or_else(missing)
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringGetTypeID() -> ffi::CFTypeID;
}

/// One attribute of an accessibility element, owned, or `None`.
fn ax_attribute(element: &ffi::Owned, name: &str) -> Option<ffi::Owned> {
    let attr = ffi::cf_string(name);
    let mut value: ffi::CFTypeRef = std::ptr::null();
    // SAFETY: `element` is a live AX element and `attr` a CFString; on
    // success `value` is owned by the caller (Copy rule) and taken below.
    let err = unsafe { ffi::AXUIElementCopyAttributeValue(element.get(), attr.get(), &mut value) };
    if err != ffi::kAXErrorSuccess {
        return None;
    }
    // SAFETY: `value` came from a Copy function.
    unsafe { ffi::Owned::from_create(value) }
}

/// The document of `pid`'s focused (else main) window: its `AXDocument`, a
/// file URL of a file that exists. `NotFound` otherwise. Neither the URL
/// nor the path is logged or put in an error.
fn front_document(pid: i32) -> Result<Retained<NSURL>, ActError> {
    let none = || ActError::NotFound("the app in front shows no saved document".into());
    // SAFETY: plain constructor; the result is owned (+1) or null.
    let app = unsafe { ffi::Owned::from_create(ffi::AXUIElementCreateApplication(pid)) }
        .ok_or_else(none)?;
    let window = ax_attribute(&app, "AXFocusedWindow")
        .or_else(|| ax_attribute(&app, "AXMainWindow"))
        .ok_or_else(none)?;
    let doc = ax_attribute(&window, "AXDocument").ok_or_else(none)?;
    // SAFETY: `doc` is a live CF object.
    if unsafe { ffi::CFGetTypeID(doc.get()) != CFStringGetTypeID() } {
        return Err(none());
    }
    // SAFETY: a CFString is toll-free bridged to NSString; `doc` keeps it
    // alive while the reference is used.
    let text: &NSString = unsafe { &*doc.get().cast::<NSString>() };
    let url = NSURL::URLWithString(text).ok_or_else(none)?;
    let exists = url.isFileURL()
        && url
            .path()
            .is_some_and(|p| std::path::Path::new(&p.to_string()).exists());
    if exists {
        Ok(url)
    } else {
        Err(none())
    }
}

/// The direct window routes on macOS: `MacAx::window_action` and
/// `MacAx::hide_app`, each subscribed to the app before it acts.
impl crate::system::WindowRoutes for reflex_ax::MacAx {
    fn window(
        &self,
        app: &reflex_types::AppId,
        action: reflex_ax::WindowAction,
        timeout: Duration,
    ) -> Result<reflex_ax::Performed<reflex_ax::WindowState>, reflex_ax::WindowError> {
        self.window_action(app, action, timeout)
    }

    fn hide(
        &self,
        app: &reflex_types::AppId,
        timeout: Duration,
    ) -> Result<reflex_ax::Performed<bool>, reflex_ax::WindowError> {
        self.hide_app(app, true, timeout)
    }

    fn place(
        &self,
        app: &reflex_types::AppId,
        placement: crate::system::Placement,
        timeout: Duration,
    ) -> Result<reflex_ax::Frame, reflex_ax::WindowError> {
        let pid = self
            .resolve_pid(app)
            .map_err(reflex_ax::WindowError::Source)?;
        let frames = super::ax::Frames {
            pid,
            timeout_s: 1.0,
        };
        crate::system::place_window(&frames, app, placement, timeout)
    }
}

/// Opens a system app by bundle id through LaunchServices, without
/// waiting. `Unsupported` when it is not installed.
fn open_app(bundle_id: &str, activates: bool) -> Result<(), ActError> {
    let ws = NSWorkspace::sharedWorkspace();
    let url = ws
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))
        .ok_or_else(|| ActError::Unsupported(format!("{bundle_id} is not installed")))?;
    let config = objc2_app_kit::NSWorkspaceOpenConfiguration::configuration();
    config.setActivates(activates);
    config.setAddsToRecentItems(false);
    config.setPromptsUserIfNeeded(false);
    ws.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
    Ok(())
}

/// The bundle id of System Events, the target of the appearance and
/// session scripts (dark mode, log out, restart, shut down).
pub const SYSTEM_EVENTS_BUNDLE: &str = "com.apple.systemevents";
/// The bundle id of the Finder, the target of `finder.empty_trash`.
pub const FINDER_BUNDLE: &str = "com.apple.finder";

/// Switches the appearance; prints whether it was dark and whether it is.
const TOGGLE_DARK: &str = "tell application \"System Events\" to tell appearance preferences
set was to dark mode
set dark mode to not was
return (was as text) & \" \" & (dark mode as text)
end tell";
/// Prints whether the appearance is dark.
const READ_DARK: &str =
    "tell application \"System Events\" to tell appearance preferences to get dark mode";
/// Empties the trash.
const EMPTY_TRASH_SCRIPT: &str = "tell application \"Finder\" to empty trash";

fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Runs a fixed AppleScript with `/usr/bin/osascript` (an argument vector,
/// never a shell) and returns what it printed.
fn osascript(script: &str) -> Result<String, ActError> {
    let out = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|e| ActError::Platform(format!("cannot run osascript: {e}")))?;
    if !out.status.success() {
        return Err(ActError::Platform(format!(
            "the script failed (status {:?})",
            out.status.code()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[repr(C)]
struct AeDesc {
    descriptor_type: u32,
    data_handle: *mut c_void,
}

/// `typeApplicationBundleID`.
const TYPE_BUNDLE_ID: u32 = four(b"bund");
/// `typeWildCard`.
const TYPE_WILDCARD: u32 = four(b"****");
#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn AECreateDesc(type_code: u32, data: *const c_void, size: isize, result: *mut AeDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AeDesc) -> i16;
    fn AEDeterminePermissionToAutomateTarget(
        target: *const AeDesc,
        event_class: u32,
        event_id: u32,
        ask_user_if_needed: u8,
    ) -> i32;
}

/// The macOS [`AutomationProbe`]: `AEDeterminePermissionToAutomateTarget`
/// on a bundle id descriptor, and a hidden LaunchServices start.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacAutomation;

impl AutomationProbe for MacAutomation {
    fn permission(&self, bundle_id: &str, ask: bool) -> Result<i32, ActError> {
        let mut desc = AeDesc {
            descriptor_type: 0,
            data_handle: std::ptr::null_mut(),
        };
        // SAFETY: the pointer and length describe the bytes of `bundle_id`,
        // which outlive the call (the descriptor copies them); `desc` is a
        // live local the call fills.
        let err = unsafe {
            AECreateDesc(
                TYPE_BUNDLE_ID,
                bundle_id.as_ptr().cast(),
                bundle_id.len() as isize,
                &mut desc,
            )
        };
        if err != 0 {
            return Err(ActError::Platform(format!(
                "cannot address {bundle_id} (error {err})"
            )));
        }
        // SAFETY: `desc` was created above and is disposed once, after the
        // call. With `ask` false no prompt is shown.
        let status = unsafe {
            let s = AEDeterminePermissionToAutomateTarget(
                &desc,
                TYPE_WILDCARD,
                TYPE_WILDCARD,
                u8::from(ask),
            );
            AEDisposeDesc(&mut desc);
            s
        };
        Ok(status)
    }

    fn start_hidden(&self, bundle_id: &str) -> Result<(), ActError> {
        open_app(bundle_id, false)
    }
}

/// How long a target started for an Automation check has to come up.
const AUTOMATION_START_WAIT: Duration = Duration::from_secs(2);

/// The Automation permission of this process for `bundle_id`
/// ([`SYSTEM_EVENTS_BUNDLE`], [`FINDER_BUNDLE`]), read now. Never shows
/// the macOS prompt and starts nothing: a target that is not running is
/// `NotRunning`.
pub fn automation_consent(bundle_id: &str) -> Result<AutomationConsent, ActError> {
    crate::system::automation_consent(&MacAutomation, bundle_id)
}

/// Shows the macOS Automation prompt for `bundle_id` when it was never
/// asked, starting the target hidden first when it is not running, and
/// returns the answer. Only on the user's click; blocks while the prompt
/// is up, so call it off the main thread.
pub fn request_automation(bundle_id: &str) -> Result<AutomationConsent, ActError> {
    crate::system::request_automation(&MacAutomation, bundle_id, AUTOMATION_START_WAIT)
}

/// Refuses (`Unsupported`, nothing sent) unless this process may already
/// send Apple Events to `bundle_id`; never prompts.
fn automation_allowed(bundle_id: &str) -> Result<(), ActError> {
    crate::system::automation_ready(&MacAutomation, bundle_id, AUTOMATION_START_WAIT)
}

/// The symbolic hotkeys preference's domain and key.
const HOTKEYS_DOMAIN: &str = "com.apple.symbolichotkeys";
const HOTKEYS_KEY: &str = "AppleSymbolicHotKeys";
/// `kCFPropertyListXMLFormat_v1_0`.
const XML_FORMAT: isize = 100;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFPreferencesAppSynchronize(app: ffi::CFStringRef) -> u8;
    fn CFPreferencesCopyAppValue(key: ffi::CFStringRef, app: ffi::CFStringRef) -> ffi::CFTypeRef;
    fn CFPropertyListCreateData(
        alloc: ffi::CFAllocatorRef,
        list: ffi::CFTypeRef,
        format: isize,
        options: usize,
        error: *mut ffi::CFTypeRef,
    ) -> ffi::CFTypeRef;
    fn CFDataGetLength(data: ffi::CFTypeRef) -> isize;
    fn CFDataGetBytePtr(data: ffi::CFTypeRef) -> *const u8;
}

/// The `AppleSymbolicHotKeys` dictionary, read fresh. `Ok(None)` when the
/// preference holds none (every shortcut at its default).
fn read_symbolic_hotkeys() -> Result<Option<plist::Value>, ShortcutError> {
    let domain = ffi::cf_string(HOTKEYS_DOMAIN);
    let key = ffi::cf_string(HOTKEYS_KEY);
    // SAFETY: valid CFStrings; the value follows the Copy rule (owned or
    // null) and is released by `ffi::Owned`.
    let value = unsafe {
        CFPreferencesAppSynchronize(domain.get());
        ffi::Owned::from_create(CFPreferencesCopyAppValue(key.get(), domain.get()))
    };
    let Some(value) = value else {
        return Ok(None);
    };
    // SAFETY: `value` is a valid property list; the data follows the
    // Create rule and is released by `ffi::Owned`; its bytes are read
    // while it lives.
    let bytes = unsafe {
        let data = ffi::Owned::from_create(CFPropertyListCreateData(
            std::ptr::null(),
            value.get(),
            XML_FORMAT,
            0,
            std::ptr::null_mut(),
        ))
        .ok_or_else(|| ShortcutError::Unreadable("cannot serialize the preference".into()))?;
        let len = usize::try_from(CFDataGetLength(data.get())).unwrap_or(0);
        let ptr = CFDataGetBytePtr(data.get());
        if ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(ptr, len).to_vec()
        }
    };
    plist::Value::from_reader_xml(std::io::Cursor::new(bytes))
        .map(Some)
        .map_err(|e| ShortcutError::Unreadable(e.to_string()))
}

/// The entry with `id` in an `AppleSymbolicHotKeys` dictionary. `Ok(None)`
/// when there is none.
fn hotkey_entry(dict: &plist::Value, id: u32) -> Result<Option<HotkeyEntry>, ShortcutError> {
    let dict = dict
        .as_dictionary()
        .ok_or_else(|| ShortcutError::Unreadable("the preference is not a dictionary".into()))?;
    let Some(entry) = dict.get(&id.to_string()) else {
        return Ok(None);
    };
    let entry = entry
        .as_dictionary()
        .ok_or_else(|| ShortcutError::Unreadable(format!("entry {id} is not a dictionary")))?;
    let int = |v: &plist::Value| {
        v.as_signed_integer()
            .or_else(|| v.as_unsigned_integer().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| v.as_real().map(|r| r as i64))
    };
    let enabled = entry
        .get("enabled")
        .and_then(|v| v.as_boolean().or_else(|| int(v).map(|i| i != 0)));
    // A parameter that is not a number is dropped, so the list is too short
    // and `binding` calls it malformed.
    let parameters = entry
        .get("value")
        .and_then(|v| v.as_dictionary())
        .and_then(|v| v.get("parameters"))
        .map(|p| {
            p.as_array()
                .map(|a| a.iter().filter_map(int).collect())
                .unwrap_or_default()
        });
    Ok(Some(HotkeyEntry {
        enabled,
        parameters,
    }))
}

/// An owned Quartz object (event or event source), released on drop.
struct Owned(*mut c_void);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a +1 reference from a Create function, released once.
            unsafe { ffi::CFRelease(self.0.cast_const()) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{binding, SystemShortcut};

    /// A preference as macOS writes it: Show Desktop turned off, Spotlight
    /// moved to control-space, Mission Control with `enabled` only.
    const PREFS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>32</key><dict><key>enabled</key><true/></dict>
<key>36</key><dict><key>enabled</key><false/><key>value</key><dict>
  <key>parameters</key><array><integer>65535</integer><integer>103</integer><integer>8388608</integer></array>
  <key>type</key><string>standard</string></dict></dict>
<key>64</key><dict><key>enabled</key><integer>1</integer><key>value</key><dict>
  <key>parameters</key><array><integer>32</integer><integer>49</integer><integer>262144</integer></array>
  <key>type</key><string>standard</string></dict></dict>
</dict></plist>"#;

    fn prefs() -> plist::Value {
        plist::Value::from_reader_xml(std::io::Cursor::new(PREFS)).unwrap()
    }

    #[test]
    fn the_preference_entries_are_read_as_written() {
        let p = prefs();
        let get = |s: SystemShortcut| binding(s, hotkey_entry(&p, s.id()).unwrap().as_ref());
        assert_eq!(
            get(SystemShortcut::ShowDesktop),
            Err(ShortcutError::Disabled(SystemShortcut::ShowDesktop))
        );
        assert_eq!(
            get(SystemShortcut::Spotlight),
            Ok(Hotkey {
                keycode: 49,
                flags: 0x40000
            })
        );
        assert_eq!(
            get(SystemShortcut::MissionControl),
            Ok(SystemShortcut::MissionControl.default_binding())
        );
        // No entry: the default.
        assert_eq!(hotkey_entry(&p, 30).unwrap(), None);
        assert!(hotkey_entry(&plist::Value::Boolean(true), 30).is_err());
    }
}
