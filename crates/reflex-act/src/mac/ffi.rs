//! Raw C declarations from CoreFoundation, HIServices (Accessibility) and
//! CoreGraphics (Quartz events). Signatures follow the macOS SDK headers:
//! `CFBase.h`, `CFString.h`, `CFArray.h`, `CFRunLoop.h`, `CFMachPort.h`,
//! `AXUIElement.h`, `CGEvent.h`, `CGEventSource.h`, `CGEventTypes.h` and
//! `CGRemoteOperation.h`.
#![allow(non_upper_case_globals, non_snake_case, missing_docs)]

use std::ffi::{c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;
pub type Boolean = u8;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;

pub type AXUIElementRef = *const c_void;
pub type AXErrorCode = i32;

pub type CGEventRef = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type CGEventTapProxy = *mut c_void;
pub type CGEventType = u32;
pub type CGEventMask = u64;
pub type CGEventFlags = u64;
pub type CGEventField = u32;
pub type CGEventTapCallBack = unsafe extern "C" fn(
    proxy: CGEventTapProxy,
    kind: CGEventType,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef;

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;

pub const kAXErrorSuccess: AXErrorCode = 0;
pub const kAXErrorActionUnsupported: AXErrorCode = -25206;
pub const kAXErrorAPIDisabled: AXErrorCode = -25211;

pub const kCGEventSourceStatePrivate: i32 = -1;
pub const kCGHIDEventTap: u32 = 0;
pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
pub const kCGEventTapOptionListenOnly: u32 = 1;
pub const kCGScrollEventUnitLine: u32 = 1;

pub const kCGKeyboardEventAutorepeat: CGEventField = 8;
pub const kCGKeyboardEventKeycode: CGEventField = 9;
pub const kCGEventSourceUserData: CGEventField = 42;

pub const kCGEventFlagMaskShift: CGEventFlags = 0x0002_0000;
pub const kCGEventFlagMaskControl: CGEventFlags = 0x0004_0000;
pub const kCGEventFlagMaskAlternate: CGEventFlags = 0x0008_0000;
pub const kCGEventFlagMaskCommand: CGEventFlags = 0x0010_0000;

pub const kCGEventLeftMouseDown: CGEventType = 1;
pub const kCGEventLeftMouseUp: CGEventType = 2;
pub const kCGEventRightMouseDown: CGEventType = 3;
pub const kCGEventRightMouseUp: CGEventType = 4;
pub const kCGEventMouseMoved: CGEventType = 5;
pub const kCGEventLeftMouseDragged: CGEventType = 6;
pub const kCGEventRightMouseDragged: CGEventType = 7;
pub const kCGEventKeyDown: CGEventType = 10;
pub const kCGEventKeyUp: CGEventType = 11;
pub const kCGEventFlagsChanged: CGEventType = 12;
pub const kCGEventScrollWheel: CGEventType = 22;
pub const kCGEventOtherMouseDown: CGEventType = 25;
pub const kCGEventOtherMouseUp: CGEventType = 26;
pub const kCGEventOtherMouseDragged: CGEventType = 27;
pub const kCGEventTapDisabledByTimeout: CGEventType = 0xFFFF_FFFE;
pub const kCGEventTapDisabledByUserInput: CGEventType = 0xFFFF_FFFF;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFRunLoopCommonModes: CFStringRef;
    pub static kCFRunLoopDefaultMode: CFStringRef;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> Boolean;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(boolean: CFTypeRef) -> Boolean;

    pub fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external_representation: Boolean,
    ) -> CFStringRef;
    pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(
        s: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> Boolean;

    pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, idx: CFIndex) -> *const c_void;

    pub fn CFMachPortCreateRunLoopSource(
        alloc: CFAllocatorRef,
        port: CFMachPortRef,
        order: CFIndex,
    ) -> CFRunLoopSourceRef;
    pub fn CFMachPortInvalidate(port: CFMachPortRef);
    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after: Boolean) -> i32;
    pub fn CFRunLoopStop(rl: CFRunLoopRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub fn AXIsProcessTrusted() -> Boolean;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXErrorCode;
    pub fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXErrorCode;
    pub fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXErrorCode;
    pub fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXErrorCode;
    /// Deprecated since macOS 10.9 but still the LaunchServices front
    /// application; see `ax::system_frontmost_pid`.
    pub fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i16;
    pub fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut i32) -> i32;
}

/// A Process Manager process serial number.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessSerialNumber {
    pub high: u32,
    pub low: u32,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    pub fn CGEventSourceSetUserData(source: CGEventSourceRef, user_data: i64);
    pub fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        keycode: u16,
        key_down: bool,
    ) -> CGEventRef;
    pub fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, string: *const u16);
    pub fn CGEventSetFlags(event: CGEventRef, flags: CGEventFlags);
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: CGEventField, value: i64);
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: CGEventField) -> i64;
    pub fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    pub fn CGEventPost(tap: u32, event: CGEventRef);
    pub fn CGEventPostToPid(pid: i32, event: CGEventRef);
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: CGEventMask,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;
    /// Checks the Input Monitoring permission. Never prompts (unlike
    /// `CGRequestListenEventAccess`, which this crate never calls).
    pub fn CGPreflightListenEventAccess() -> bool;
}

/// An owned Core Foundation reference, released on drop.
pub struct Owned(CFTypeRef);

impl Owned {
    /// Takes ownership of a reference from a Create or Copy function.
    /// Returns `None` for null.
    ///
    /// # Safety
    /// `r` must be null or a Core Foundation object the caller owns (+1).
    pub unsafe fn from_create(r: CFTypeRef) -> Option<Owned> {
        (!r.is_null()).then_some(Owned(r))
    }

    /// Retains a reference the caller does not own.
    ///
    /// # Safety
    /// `r` must be null or a valid Core Foundation object.
    pub unsafe fn retain(r: CFTypeRef) -> Option<Owned> {
        if r.is_null() {
            return None;
        }
        // SAFETY: `r` is a valid CF object per this function's contract.
        Some(Owned(unsafe { CFRetain(r) }))
    }

    /// The raw reference, valid while `self` lives.
    pub fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self.0` is non-null and owned by this value (+1), and it
        // is released exactly once.
        unsafe { CFRelease(self.0) }
    }
}

/// A new CFString holding `s`.
pub fn cf_string(s: &str) -> Owned {
    let len = CFIndex::try_from(s.len()).unwrap_or(CFIndex::MAX);
    // SAFETY: the pointer and length describe the bytes of `s`, which are
    // valid UTF-8 and outlive the call; the result is owned (+1).
    let r = unsafe {
        CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), len, kCFStringEncodingUTF8, 0)
    };
    // SAFETY: `r` comes from a Create function. CFStringCreateWithBytes only
    // returns null for invalid bytes, and a Rust `&str` is valid UTF-8; an
    // empty string stands in for the impossible case.
    unsafe { Owned::from_create(r) }.unwrap_or_else(|| cf_string(""))
}

/// The text of a CF object when it is a CFString.
pub fn string_of(r: CFTypeRef) -> Option<String> {
    if r.is_null() {
        return None;
    }
    // SAFETY: `r` is a valid, non-null CF object (the caller holds it); the
    // type check comes before any string call, and the buffer is sized by
    // CFStringGetMaximumSizeForEncoding plus the terminator.
    unsafe {
        if CFGetTypeID(r) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(r);
        let cap = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; usize::try_from(cap).ok()?];
        if CFStringGetCString(r, buf.as_mut_ptr().cast(), cap, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        String::from_utf8(buf).ok()
    }
}
