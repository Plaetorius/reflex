//! System commands carried out by `call` steps: volume, mute, media keys,
//! lock screen and the screenshot toolbar.
//!
//! A key press goes to one app's process ([`crate::mac::MacInput`] posts
//! keys with `CGEventPostToPid`), so it cannot change the system volume or
//! reach the app that plays music. These commands are `call` actions
//! instead, named in [`SYSTEM_CALL_NAMES`]. They go through the executor
//! like any other step: a dry run never reaches them, the gate judges each
//! one, and a routine that declares a risk asks before it.
//!
//! [`SystemCalls`] holds the logic (which call does what, the volume step,
//! the read-back check) over a [`SystemControl`], the platform's means. The
//! macOS control is `mac::MacSystem` (CoreAudio, system-defined media key
//! events, LaunchServices); tests use a fake.

use reflex_types::ActError;
use std::collections::BTreeMap;

/// Raise the output volume by one step ([`VOLUME_STEP`]); unmutes first.
pub const VOLUME_UP: &str = "system.volume_up";
/// Lower the output volume by one step.
pub const VOLUME_DOWN: &str = "system.volume_down";
/// Mute the default output device.
pub const MUTE: &str = "system.mute";
/// Unmute the default output device.
pub const UNMUTE: &str = "system.unmute";
/// The play/pause media key.
pub const PLAY_PAUSE: &str = "media.play_pause";
/// The next-track media key.
pub const NEXT_TRACK: &str = "media.next";
/// The previous-track media key.
pub const PREVIOUS_TRACK: &str = "media.previous";
/// Lock the screen. Not undoable by voice: routines declare a risk on it.
pub const LOCK_SCREEN: &str = "system.lock_screen";
/// Open the system screenshot toolbar. Nothing is captured by Reflex.
pub const SCREENSHOT: &str = "system.screenshot";

/// Every call [`SystemCalls`] carries out.
pub const SYSTEM_CALL_NAMES: &[&str] = &[
    VOLUME_UP,
    VOLUME_DOWN,
    MUTE,
    UNMUTE,
    PLAY_PAUSE,
    NEXT_TRACK,
    PREVIOUS_TRACK,
    LOCK_SCREEN,
    SCREENSHOT,
];

/// One volume step: a sixteenth of the range, as the keyboard's volume keys.
pub const VOLUME_STEP: f32 = 1.0 / 16.0;

/// How far the volume read back may be from the one set.
const VOLUME_TOLERANCE: f32 = 0.01;

/// A media key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    /// Play or pause.
    PlayPause,
    /// Next track.
    Next,
    /// Previous track.
    Previous,
}

/// The platform's means for the system commands. Every method acts on the
/// whole system (the default output device, the media key handler), never
/// on one app.
pub trait SystemControl: Send + Sync {
    /// The default output device's volume, 0.0 to 1.0.
    fn volume(&self) -> Result<f32, ActError>;
    /// Sets the default output device's volume, 0.0 to 1.0.
    fn set_volume(&self, volume: f32) -> Result<(), ActError>;
    /// Whether the default output device is muted.
    fn muted(&self) -> Result<bool, ActError>;
    /// Mutes or unmutes the default output device.
    fn set_muted(&self, muted: bool) -> Result<(), ActError>;
    /// Presses and releases a media key, system-wide.
    fn media_key(&self, key: MediaKey) -> Result<(), ActError>;
    /// Locks the screen.
    fn lock_screen(&self) -> Result<(), ActError>;
    /// Opens the system screenshot toolbar.
    fn screenshot_toolbar(&self) -> Result<(), ActError>;
}

/// Carries out the calls of [`SYSTEM_CALL_NAMES`] through a
/// [`SystemControl`].
///
/// Volume and mute are checked by reading the device back: a device whose
/// volume cannot be set (some HDMI and AirPlay outputs) fails the step
/// instead of reporting success. Media keys, the lock and the toolbar have
/// no state to read back.
#[derive(Debug)]
pub struct SystemCalls<C> {
    control: C,
}

impl<C: SystemControl> SystemCalls<C> {
    /// The calls over `control`.
    pub fn new(control: C) -> Self {
        SystemCalls { control }
    }

    /// The control, for inspection.
    pub fn control(&self) -> &C {
        &self.control
    }

    /// True when `name` is one of [`SYSTEM_CALL_NAMES`].
    pub fn handles(name: &str) -> bool {
        SYSTEM_CALL_NAMES.contains(&name)
    }

    /// Performs the call. A name that is not a system call is
    /// `Unsupported`; a system call never takes arguments, so any argument
    /// is `Invalid` and nothing is done.
    pub fn call(&self, name: &str, args: &BTreeMap<String, String>) -> Result<(), ActError> {
        if !Self::handles(name) {
            return Err(ActError::Unsupported(format!("no system call {name}")));
        }
        if !args.is_empty() {
            return Err(ActError::Invalid(format!("{name} takes no arguments")));
        }
        let c = &self.control;
        match name {
            VOLUME_UP => {
                if c.muted()? {
                    self.set_mute_checked(false)?;
                }
                let target = step_volume(c.volume()?, 1);
                self.set_volume_checked(target)
            }
            VOLUME_DOWN => {
                let target = step_volume(c.volume()?, -1);
                self.set_volume_checked(target)
            }
            MUTE => self.set_mute_checked(true),
            UNMUTE => self.set_mute_checked(false),
            PLAY_PAUSE => c.media_key(MediaKey::PlayPause),
            NEXT_TRACK => c.media_key(MediaKey::Next),
            PREVIOUS_TRACK => c.media_key(MediaKey::Previous),
            LOCK_SCREEN => c.lock_screen(),
            SCREENSHOT => c.screenshot_toolbar(),
            _ => Err(ActError::Unsupported(format!("no system call {name}"))),
        }
    }

    fn set_volume_checked(&self, target: f32) -> Result<(), ActError> {
        self.control.set_volume(target)?;
        let now = self.control.volume()?;
        if (now - target).abs() > VOLUME_TOLERANCE {
            return Err(ActError::Platform(format!(
                "the output volume stayed at {now:.2}, not {target:.2}"
            )));
        }
        Ok(())
    }

    fn set_mute_checked(&self, on: bool) -> Result<(), ActError> {
        self.control.set_muted(on)?;
        if self.control.muted()? != on {
            let what = if on { "mute" } else { "unmute" };
            return Err(ActError::Platform(format!(
                "the output device did not {what}"
            )));
        }
        Ok(())
    }
}

/// The volume one step up (`dir` 1) or down (-1) from `now`, on the grid of
/// [`VOLUME_STEP`], within 0.0 to 1.0.
pub fn step_volume(now: f32, dir: i32) -> f32 {
    let steps = 1.0 / VOLUME_STEP;
    let now = if now.is_finite() {
        now.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Off-grid values (set by a slider) move to the next grid point in the
    // asked direction, never back.
    let pos = now * steps;
    let next = if dir >= 0 {
        (pos + 1e-3).floor() + 1.0
    } else {
        (pos - 1e-3).ceil() - 1.0
    };
    (next / steps).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake system: volume and mute in memory, other calls listed.
    #[derive(Debug, Default)]
    struct Fake {
        volume: Mutex<f32>,
        muted: Mutex<bool>,
        /// The device ignores volume changes (an HDMI output).
        fixed: bool,
        log: Mutex<Vec<String>>,
    }

    impl SystemControl for Fake {
        fn volume(&self) -> Result<f32, ActError> {
            Ok(*self.volume.lock().unwrap())
        }
        fn set_volume(&self, v: f32) -> Result<(), ActError> {
            self.log.lock().unwrap().push(format!("volume {v:.4}"));
            if !self.fixed {
                *self.volume.lock().unwrap() = v;
            }
            Ok(())
        }
        fn muted(&self) -> Result<bool, ActError> {
            Ok(*self.muted.lock().unwrap())
        }
        fn set_muted(&self, m: bool) -> Result<(), ActError> {
            self.log.lock().unwrap().push(format!("muted {m}"));
            if !self.fixed {
                *self.muted.lock().unwrap() = m;
            }
            Ok(())
        }
        fn media_key(&self, key: MediaKey) -> Result<(), ActError> {
            self.log.lock().unwrap().push(format!("{key:?}"));
            Ok(())
        }
        fn lock_screen(&self) -> Result<(), ActError> {
            self.log.lock().unwrap().push("lock".into());
            Ok(())
        }
        fn screenshot_toolbar(&self) -> Result<(), ActError> {
            self.log.lock().unwrap().push("screenshot".into());
            Ok(())
        }
    }

    fn calls(volume: f32, muted: bool) -> SystemCalls<Fake> {
        let f = Fake::default();
        *f.volume.lock().unwrap() = volume;
        *f.muted.lock().unwrap() = muted;
        SystemCalls::new(f)
    }

    fn none() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    fn log(c: &SystemCalls<Fake>) -> Vec<String> {
        c.control().log.lock().unwrap().clone()
    }

    #[test]
    fn volume_moves_one_grid_step_and_stays_in_range() {
        assert_eq!(step_volume(0.5, 1), 0.5625);
        assert_eq!(step_volume(0.5, -1), 0.4375);
        assert_eq!(step_volume(1.0, 1), 1.0);
        assert_eq!(step_volume(0.0, -1), 0.0);
        // Off the grid: to the next point in that direction.
        assert_eq!(step_volume(0.52, 1), 0.5625);
        assert_eq!(step_volume(0.52, -1), 0.5);
        assert_eq!(step_volume(f32::NAN, 1), VOLUME_STEP);
    }

    #[test]
    fn volume_up_unmutes_first_and_is_read_back() {
        let c = calls(0.5, true);
        c.call(VOLUME_UP, &none()).unwrap();
        assert_eq!(log(&c), vec!["muted false", "volume 0.5625"]);
        assert!(!c.control().muted().unwrap());
        let c = calls(0.5, false);
        c.call(VOLUME_DOWN, &none()).unwrap();
        assert_eq!(log(&c), vec!["volume 0.4375"]);
    }

    #[test]
    fn a_device_that_ignores_the_change_fails_the_step() {
        let mut f = Fake {
            fixed: true,
            ..Fake::default()
        };
        *f.volume.get_mut().unwrap() = 0.5;
        let c = SystemCalls::new(f);
        assert!(matches!(
            c.call(VOLUME_UP, &none()),
            Err(ActError::Platform(_))
        ));
        assert!(matches!(c.call(MUTE, &none()), Err(ActError::Platform(_))));
    }

    #[test]
    fn mute_unmute_media_lock_and_screenshot_reach_their_means() {
        let c = calls(0.5, false);
        for name in [
            MUTE,
            UNMUTE,
            PLAY_PAUSE,
            NEXT_TRACK,
            PREVIOUS_TRACK,
            LOCK_SCREEN,
            SCREENSHOT,
        ] {
            c.call(name, &none()).unwrap();
        }
        assert_eq!(
            log(&c),
            vec![
                "muted true",
                "muted false",
                "PlayPause",
                "Next",
                "Previous",
                "lock",
                "screenshot"
            ]
        );
    }

    #[test]
    fn unknown_names_and_any_argument_do_nothing() {
        let c = calls(0.5, false);
        assert!(matches!(
            c.call("system.shutdown", &none()),
            Err(ActError::Unsupported(_))
        ));
        let mut args = none();
        args.insert("level".into(), "1.0".into());
        assert!(matches!(
            c.call(VOLUME_UP, &args),
            Err(ActError::Invalid(_))
        ));
        assert!(log(&c).is_empty());
        for n in SYSTEM_CALL_NAMES {
            assert!(SystemCalls::<Fake>::handles(n));
        }
    }
}
