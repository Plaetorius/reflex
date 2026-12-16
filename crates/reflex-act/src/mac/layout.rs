//! The user's active keyboard layouts, read through Text Input Sources and
//! `UCKeyTranslate` (public Carbon/CoreServices APIs), as
//! [`super::keys::LayoutMap`]s.
//!
//! [`current`] reads the active keyboard layout's id and the current
//! ASCII-capable layout's id at every call (cheap), and builds a layout's
//! map only the first time its id is seen: one map per layout, cached for
//! the process, so a layout switch takes effect at the next chord. A layout
//! with no Unicode key layout data (some input methods) is skipped. When
//! neither can be read, `None`: the caller falls back to the ANSI table.
//!
//! Read-only: nothing here posts input or changes the layout. Measured on
//! this machine that these reads work from a thread other than the main
//! one (a small C probe, macOS 27); Apple documents no thread rule for them.

use super::ffi::{self, CFStringRef, CFTypeRef};
use super::keys::{Layer, LayoutMap};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// `kUCKeyActionDisplay`: what the key shows, without key-down state.
const KEY_ACTION_DISPLAY: u16 = 3;
/// `kUCKeyTranslateNoDeadKeysMask`: a dead key gives its own character.
const NO_DEAD_KEYS: u32 = 1;
/// `cmdKey >> 8` and `shiftKey >> 8` (`Events.h`), as `UCKeyTranslate`
/// takes modifiers.
const CMD: u32 = 0x01;
const SHIFT: u32 = 0x02;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> CFTypeRef;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFStringGetCString(s: CFStringRef, buf: *mut u8, size: isize, encoding: u32) -> u8;
}

fn cache() -> &'static Mutex<HashMap<String, Arc<LayoutMap>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<LayoutMap>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The active keyboard layout, then the current ASCII-capable layout when
/// it is another one. `None` when no layout could be read.
pub fn current() -> Option<Vec<Arc<LayoutMap>>> {
    let mut out: Vec<Arc<LayoutMap>> = Vec::new();
    // SAFETY: plain copy functions with no arguments; each result is owned
    // (+1) or null, and `Owned` releases it.
    let sources = unsafe {
        [
            ffi::Owned::from_create(TISCopyCurrentKeyboardLayoutInputSource()),
            ffi::Owned::from_create(TISCopyCurrentASCIICapableKeyboardLayoutInputSource()),
        ]
    };
    for source in sources.into_iter().flatten() {
        if let Some(map) = map_of(&source) {
            if !out.iter().any(|m| m.id == map.id) {
                out.push(map);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The cached map of an input source, built on first sight of its id.
fn map_of(source: &ffi::Owned) -> Option<Arc<LayoutMap>> {
    // SAFETY: `source` is a valid input source; the property is a CFString
    // the source owns ("Get" rule), read while `source` lives.
    let id = unsafe {
        let s = TISGetInputSourceProperty(source.get(), kTISPropertyInputSourceID);
        string(s)?
    };
    let mut cached = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = cached.get(&id) {
        return Some(m.clone());
    }
    // SAFETY: as above; the property is a CFData the source owns, or null.
    let data = unsafe { TISGetInputSourceProperty(source.get(), kTISPropertyUnicodeKeyLayoutData) };
    if data.is_null() {
        return None;
    }
    // SAFETY: `data` is a valid CFData alive while `source` lives (this
    // function holds it); its bytes are a `UCKeyboardLayout`.
    let layout = unsafe { CFDataGetBytePtr(data) }.cast::<c_void>();
    if layout.is_null() {
        return None;
    }
    // SAFETY: a plain query with no arguments.
    let kbd = u32::from(unsafe { LMGetKbdType() });
    let map = Arc::new(LayoutMap::build(&id, |code, layer| {
        let mods = match layer {
            Layer::Plain => 0,
            Layer::Shift => SHIFT,
            Layer::Command => CMD,
        };
        let mut dead = 0u32;
        let mut len = 0usize;
        let mut buf = [0u16; 4];
        // SAFETY: `layout` points to the layout data kept alive by
        // `source`; the out-pointers are live locals and `buf` holds 4
        // units, the length passed.
        let status = unsafe {
            UCKeyTranslate(
                layout,
                code,
                KEY_ACTION_DISPLAY,
                mods,
                kbd,
                NO_DEAD_KEYS,
                &mut dead,
                buf.len(),
                &mut len,
                buf.as_mut_ptr(),
            )
        };
        if status != 0 || len == 0 {
            return None;
        }
        let mut chars = char::decode_utf16(buf[..len.min(buf.len())].iter().copied());
        match (chars.next(), chars.next()) {
            (Some(Ok(c)), None) => Some(c),
            _ => None,
        }
    }));
    cached.insert(id, map.clone());
    Some(map)
}

/// The text of a CFString, `None` for null or unconvertible.
///
/// # Safety
/// `s` must be null or a valid CFString.
unsafe fn string(s: CFStringRef) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let mut buf = [0u8; 256];
    // SAFETY: `s` is a valid CFString per the contract; `buf` is writable
    // for its full length, which is passed.
    let ok = unsafe {
        CFStringGetCString(
            s,
            buf.as_mut_ptr(),
            buf.len() as isize,
            ffi::kCFStringEncodingUTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}
