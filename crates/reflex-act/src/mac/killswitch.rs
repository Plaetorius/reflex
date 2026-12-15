//! [`MacKillSwitch`]: Esc twice stops everything, and real input counts as
//! user activity.

use super::ffi;
use super::input::REFLEX_EVENT_TAG;
use reflex_types::KillSwitch;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Default longest gap between the two Esc presses: 600 ms.
pub const DEFAULT_ESC_INTERVAL: Duration = Duration::from_millis(600);

/// Key code of Esc (`kVK_Escape`).
const ESC: i64 = 53;

/// How long `start` waits for the tap thread to report.
const START_WAIT: Duration = Duration::from_secs(2);

/// The tap's run loop and mach port, as addresses. Held under a mutex so
/// another thread never touches them after the tap thread released them.
struct Loop {
    run_loop: usize,
    tap: usize,
}

struct Shared {
    stop: AtomicBool,
    shutdown: AtomicBool,
    base: Instant,
    /// Milliseconds since `base` plus one of the last Esc press; 0 = none.
    last_esc: AtomicU64,
    /// Milliseconds since `base` plus one of the last user input; 0 = none.
    last_active: AtomicU64,
    interval_ms: u64,
    live: Mutex<Option<Loop>>,
}

impl Shared {
    fn now(&self) -> u64 {
        u64::try_from(self.base.elapsed().as_millis())
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1)
    }

    fn live(&self) -> MutexGuard<'_, Option<Loop>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A [`KillSwitch`] over a listen-only Quartz event tap on its own thread
/// and run loop.
///
/// The tap observes keyboard and pointer events and never consumes or
/// alters them. Esc pressed twice within the interval sets the stop flag.
/// Any other real input updates the "user last active" time. Events Reflex
/// posted itself carry [`REFLEX_EVENT_TAG`] and are ignored.
///
/// The tap needs the Input Monitoring permission. It is checked with
/// `CGPreflightListenEventAccess`, which never prompts; without it no tap
/// is created and [`KillSwitch::can_monitor`] is false, so live modes
/// refuse to start.
pub struct MacKillSwitch {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for MacKillSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacKillSwitch")
            .field("can_monitor", &self.can_monitor())
            .field("stop_requested", &self.stop_requested())
            .finish()
    }
}

/// True when this process may listen to keyboard events (Input
/// Monitoring). Never prompts.
pub fn input_monitoring_permitted() -> bool {
    // SAFETY: a plain query with no arguments.
    unsafe { ffi::CGPreflightListenEventAccess() }
}

impl MacKillSwitch {
    /// Starts the tap with [`DEFAULT_ESC_INTERVAL`].
    pub fn start() -> Self {
        Self::start_with(DEFAULT_ESC_INTERVAL)
    }

    /// Starts the tap. Returns at once if the permission is missing (the
    /// switch then cannot monitor), or once the tap thread reports, waiting
    /// at most two seconds.
    pub fn start_with(esc_interval: Duration) -> Self {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            base: Instant::now(),
            last_esc: AtomicU64::new(0),
            last_active: AtomicU64::new(0),
            interval_ms: u64::try_from(esc_interval.as_millis()).unwrap_or(u64::MAX),
            live: Mutex::new(None),
        });
        if !input_monitoring_permitted() {
            return MacKillSwitch { shared };
        }
        let (tx, rx) = mpsc::channel();
        let for_thread = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("reflex-kill-switch".into())
            .spawn(move || tap_thread(for_thread, tx));
        if spawned.is_ok() {
            let _ = rx.recv_timeout(START_WAIT);
        }
        MacKillSwitch { shared }
    }
}

fn tap_thread(shared: Arc<Shared>, ready: mpsc::Sender<bool>) {
    let mask: ffi::CGEventMask = [
        ffi::kCGEventLeftMouseDown,
        ffi::kCGEventLeftMouseUp,
        ffi::kCGEventRightMouseDown,
        ffi::kCGEventRightMouseUp,
        ffi::kCGEventMouseMoved,
        ffi::kCGEventLeftMouseDragged,
        ffi::kCGEventRightMouseDragged,
        ffi::kCGEventKeyDown,
        ffi::kCGEventKeyUp,
        ffi::kCGEventFlagsChanged,
        ffi::kCGEventScrollWheel,
        ffi::kCGEventOtherMouseDown,
        ffi::kCGEventOtherMouseUp,
        ffi::kCGEventOtherMouseDragged,
    ]
    .iter()
    .fold(0, |m, t| m | (1u64 << t));

    // The callback borrows `Shared` through this pointer. The reference it
    // stands for is released only after the tap is invalidated below.
    let info = Arc::into_raw(Arc::clone(&shared)) as *mut c_void;
    // SAFETY: a listen-only session tap with a valid callback and a
    // user-info pointer that stays valid until it is reclaimed at the end.
    let tap = unsafe {
        ffi::CGEventTapCreate(
            ffi::kCGSessionEventTap,
            ffi::kCGHeadInsertEventTap,
            ffi::kCGEventTapOptionListenOnly,
            mask,
            on_event,
            info,
        )
    };
    if tap.is_null() {
        // SAFETY: `info` came from `Arc::into_raw` above and was never used.
        drop(unsafe { Arc::from_raw(info as *const Shared) });
        let _ = ready.send(false);
        return;
    }
    // SAFETY: `tap` is a valid mach port; the source and the current run
    // loop are valid; kCFRunLoopCommonModes is a process-wide constant.
    let source = unsafe {
        let source = ffi::CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
        if !source.is_null() {
            ffi::CFRunLoopAddSource(
                ffi::CFRunLoopGetCurrent(),
                source,
                ffi::kCFRunLoopCommonModes,
            );
            ffi::CGEventTapEnable(tap, true);
        }
        source
    };
    if !source.is_null() {
        // SAFETY: the current thread's run loop, valid while this thread runs.
        let run_loop = unsafe { ffi::CFRunLoopGetCurrent() };
        *shared.live() = Some(Loop {
            run_loop: run_loop as usize,
            tap: tap as usize,
        });
        let _ = ready.send(true);
        while !shared.shutdown.load(Ordering::SeqCst) {
            // SAFETY: runs this thread's own run loop for a bounded time.
            unsafe { ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, 0.25, 0) };
        }
    } else {
        let _ = ready.send(false);
    }
    // Take the loop out under the lock first, so no other thread can use
    // the run loop or the tap once they are released.
    *shared.live() = None;
    // SAFETY: `tap` and `source` are owned (+1) here and released once.
    // After invalidation the callback cannot run, so `info` can be reclaimed.
    unsafe {
        ffi::CFMachPortInvalidate(tap);
        if !source.is_null() {
            ffi::CFRelease(source.cast_const());
        }
        ffi::CFRelease(tap.cast_const());
        drop(Arc::from_raw(info as *const Shared));
    }
}

/// The tap callback. Listen-only: returns the event unchanged.
unsafe extern "C" fn on_event(
    _proxy: ffi::CGEventTapProxy,
    kind: ffi::CGEventType,
    event: ffi::CGEventRef,
    info: *mut c_void,
) -> ffi::CGEventRef {
    if info.is_null() {
        return event;
    }
    // SAFETY: `info` is the `Arc<Shared>` pointer given to CGEventTapCreate,
    // kept alive until the tap is invalidated.
    let shared = unsafe { &*(info as *const Shared) };
    if kind == ffi::kCGEventTapDisabledByTimeout || kind == ffi::kCGEventTapDisabledByUserInput {
        // The system switched the tap off; switch it back on.
        if let Some(l) = shared.live().as_ref() {
            // SAFETY: the tap is valid while it is stored in `live`.
            unsafe { ffi::CGEventTapEnable(l.tap as ffi::CFMachPortRef, true) };
        }
        return event;
    }
    if event.is_null() {
        return event;
    }
    // SAFETY: `event` is the valid event being delivered to this callback.
    let tag = unsafe { ffi::CGEventGetIntegerValueField(event, ffi::kCGEventSourceUserData) };
    if tag == REFLEX_EVENT_TAG {
        return event;
    }
    let now = shared.now();
    shared.last_active.store(now, Ordering::SeqCst);
    if kind == ffi::kCGEventKeyDown {
        // SAFETY: as above; both are documented integer fields.
        let (code, repeat) = unsafe {
            (
                ffi::CGEventGetIntegerValueField(event, ffi::kCGKeyboardEventKeycode),
                ffi::CGEventGetIntegerValueField(event, ffi::kCGKeyboardEventAutorepeat),
            )
        };
        if code == ESC && repeat == 0 {
            let prev = shared.last_esc.swap(now, Ordering::SeqCst);
            if prev != 0 && now.saturating_sub(prev) <= shared.interval_ms {
                shared.stop.store(true, Ordering::SeqCst);
                shared.last_esc.store(0, Ordering::SeqCst);
            }
        }
    }
    event
}

impl KillSwitch for MacKillSwitch {
    fn can_monitor(&self) -> bool {
        match self.shared.live().as_ref() {
            // SAFETY: the tap is valid while it is stored in `live`, and the
            // lock keeps the tap thread from releasing it during the call.
            Some(l) => unsafe { ffi::CGEventTapIsEnabled(l.tap as ffi::CFMachPortRef) },
            None => false,
        }
    }

    fn stop_requested(&self) -> bool {
        self.shared.stop.load(Ordering::SeqCst)
    }

    fn user_active_within(&self, window: Duration) -> bool {
        let last = self.shared.last_active.load(Ordering::SeqCst);
        let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        last != 0 && self.shared.now().saturating_sub(last) <= window_ms
    }

    fn reset(&self) {
        self.shared.stop.store(false, Ordering::SeqCst);
        self.shared.last_esc.store(0, Ordering::SeqCst);
    }
}

impl Drop for MacKillSwitch {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        if let Some(l) = self.shared.live().as_ref() {
            // SAFETY: the run loop belongs to the tap thread, which cannot
            // exit while this lock is held. CFRunLoopStop may be called from
            // any thread.
            unsafe { ffi::CFRunLoopStop(l.run_loop as ffi::CFRunLoopRef) };
        }
    }
}
