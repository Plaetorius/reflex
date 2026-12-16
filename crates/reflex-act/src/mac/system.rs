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
//!   shortcut (support.apple.com/en-us/102650), posted at the HID level. No
//!   public API locks the screen directly; the alternatives are a private
//!   framework or a tool that recent systems no longer ship;
//! - screenshot toolbar: Screenshot.app (`com.apple.screenshot.launcher`)
//!   started through LaunchServices by bundle id. It shows the toolbar;
//!   Reflex captures nothing.
//!
//! Every posted event carries [`super::REFLEX_EVENT_TAG`], so the kill
//! switch does not count it as the user's input.

use super::ffi;
use super::REFLEX_EVENT_TAG;
use crate::system::{MediaKey, SystemControl};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSWorkspace};
use objc2_foundation::{NSPoint, NSString};
use reflex_types::ActError;
use std::ffi::c_void;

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

/// `NX_KEYTYPE_PLAY`, `NX_KEYTYPE_NEXT`, `NX_KEYTYPE_PREVIOUS`.
const fn media_code(key: MediaKey) -> isize {
    match key {
        MediaKey::PlayPause => 16,
        MediaKey::Next => 17,
        MediaKey::Previous => 18,
    }
}

/// The event subtype of media keys (`NX_SUBTYPE_AUX_CONTROL_BUTTONS`,
/// `IOKit/hidsystem/IOLLEvent.h`).
const AUX_CONTROL_BUTTONS: i16 = 8;

/// Key code of Q (`kVK_ANSI_Q`, `HIToolbox/Events.h`).
const KEY_Q: u16 = 12;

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
        // SAFETY: plain constructor; the result is owned (+1) or null.
        let source = unsafe { ffi::CGEventSourceCreate(ffi::kCGEventSourceStatePrivate) };
        if source.is_null() {
            return Err(ActError::Platform("cannot create an event source".into()));
        }
        let source = Owned(source);
        let flags = ffi::kCGEventFlagMaskControl | ffi::kCGEventFlagMaskCommand;
        for down in [true, false] {
            // SAFETY: `source.0` is a valid source; the result is owned or
            // null, checked below, and released by `Owned`.
            let ev = Owned(unsafe { ffi::CGEventCreateKeyboardEvent(source.0, KEY_Q, down) });
            if ev.0.is_null() {
                return Err(ActError::Platform("cannot create a key event".into()));
            }
            // SAFETY: `ev.0` is a valid event just created.
            unsafe {
                ffi::CGEventSetFlags(ev.0, flags);
                post_tagged(ev.0);
            }
        }
        Ok(())
    }

    fn screenshot_toolbar(&self) -> Result<(), ActError> {
        let ws = NSWorkspace::sharedWorkspace();
        let url = ws
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(SCREENSHOT_BUNDLE))
            .ok_or_else(|| ActError::Unsupported("Screenshot.app is not installed".into()))?;
        let config = objc2_app_kit::NSWorkspaceOpenConfiguration::configuration();
        config.setActivates(true);
        config.setAddsToRecentItems(false);
        config.setPromptsUserIfNeeded(false);
        ws.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
        Ok(())
    }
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
