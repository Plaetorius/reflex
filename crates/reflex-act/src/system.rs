//! System commands carried out by `call` steps: volume, mute, media keys,
//! brightness, lock, sleep, appearance, Mission Control, Spotlight, the
//! desktop, screenshots, the trash, and direct window and app actions.
//!
//! A key press goes to one app's process ([`crate::mac::MacInput`] posts
//! keys with `CGEventPostToPid`), so it cannot change the system volume or
//! reach the app that plays music. These commands are `call` actions
//! instead, named in [`SYSTEM_CALL_NAMES`] and [`WINDOW_CALL_NAMES`]. They
//! go through the executor like any other step: a dry run never reaches
//! them, the gate judges each one, and a call that can lose work or cannot
//! be undone ([`call_risk`]) is always confirmed.
//!
//! [`SystemCalls`] holds the logic (which call does what, the volume step,
//! the read-back checks, the user's shortcut bindings) over a
//! [`SystemControl`], the platform's means. [`WindowCalls`] does the same
//! for window and app actions over [`WindowRoutes`] (accessibility window
//! actions, `reflex_ax::WindowControl`). The macOS means are
//! `mac::MacSystem` and `reflex_ax::MacAx`; tests use fakes.
//!
//! Plan v2, 9.4: direct routes first. A window action whose direct route
//! does not exist or did not work here (the error's
//! [`reflex_ax::WindowError::keys_may_help`]) fails as
//! [`ActError::Unsupported`] with nothing done, so the routine's next route
//! (its keyboard shortcut) is tried. An action that was made but whose
//! effect was not seen in time never falls through: it is not made twice.

use reflex_ax::{FakeWindows, Performed, WindowAction, WindowError, WindowState};
use reflex_types::{ActError, AppId, AxError, StepAction};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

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
/// Lock the screen. Not undoable by voice: always confirmed
/// ([`call_risk`]).
pub const LOCK_SCREEN: &str = "system.lock_screen";
/// Open the system screenshot toolbar. Nothing is captured by Reflex.
pub const SCREENSHOT: &str = "system.screenshot";
/// Put the Mac to sleep. Disruptive: always confirmed ([`call_risk`]).
pub const SLEEP: &str = "system.sleep";
/// Switch between light and dark appearance. Checked by reading the
/// appearance back.
pub const DARK_MODE_TOGGLE: &str = "system.dark_mode_toggle";
/// Show Mission Control.
pub const MISSION_CONTROL: &str = "system.mission_control";
/// Show the desktop, through the user's "Show Desktop" shortcut.
pub const SHOW_DESKTOP: &str = "system.show_desktop";
/// Open the Spotlight search field, through the user's Spotlight shortcut.
pub const SPOTLIGHT: &str = "system.spotlight";
/// The brightness-up key, system-wide.
pub const BRIGHTNESS_UP: &str = "system.brightness_up";
/// The brightness-down key, system-wide.
pub const BRIGHTNESS_DOWN: &str = "system.brightness_down";
/// Start a screenshot of a selected area, through the user's shortcut for
/// it; the system saves it where the user's settings say. Nothing is
/// captured by Reflex.
pub const SCREENSHOT_SELECTION: &str = "system.screenshot_selection";
/// Capture the whole screen to the user's default screenshot location,
/// through the system's own "Save picture of screen as a file" shortcut
/// (the user's binding). Reflex reads no pixels. Captures what is on
/// screen: always confirmed ([`call_risk`]).
pub const SCREENSHOT_FULL: &str = "system.screenshot_full";
/// Empty the Finder's trash. Irreversible: always confirmed
/// ([`call_risk`]).
pub const EMPTY_TRASH: &str = "finder.empty_trash";
/// Log out of the user session. Irreversible: always confirmed
/// ([`call_risk`]).
pub const LOG_OUT: &str = "system.log_out";
/// Restart the Mac. Irreversible: always confirmed ([`call_risk`]).
pub const RESTART: &str = "system.restart";
/// Shut down the Mac. Irreversible: always confirmed ([`call_risk`]).
pub const SHUT_DOWN: &str = "system.shut_down";
/// Open the user's Downloads folder in the Finder. The folder is resolved
/// when the call runs ([`KnownFolder`]), never stored. Checked: the folder
/// exists, the open succeeded and the Finder came forward.
pub const FINDER_OPEN_DOWNLOADS: &str = "finder.open_downloads";
/// Open the user's Documents folder in the Finder.
pub const FINDER_OPEN_DOCUMENTS: &str = "finder.open_documents";
/// Open the user's Desktop folder in the Finder.
pub const FINDER_OPEN_DESKTOP: &str = "finder.open_desktop";
/// Open the user's home folder in the Finder.
pub const FINDER_OPEN_HOME: &str = "finder.open_home";
/// Show the frontmost app's document (its focused window's
/// `AXDocument`) selected in a Finder window. Fails, with nothing done,
/// when the app exposes no document or the file is not there; checked by
/// the Finder coming forward.
pub const FINDER_REVEAL_DOCUMENT: &str = "finder.reveal_document";

/// Every call [`SystemCalls`] carries out.
///
/// `system.do_not_disturb_toggle` is not here: no public macOS API or
/// documented mechanism switches a Focus, and its shortcut has no fixed,
/// documented binding to read. A routine naming it gets `Unsupported`.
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
    SLEEP,
    DARK_MODE_TOGGLE,
    MISSION_CONTROL,
    SHOW_DESKTOP,
    SPOTLIGHT,
    BRIGHTNESS_UP,
    BRIGHTNESS_DOWN,
    SCREENSHOT_SELECTION,
    SCREENSHOT_FULL,
    EMPTY_TRASH,
    LOG_OUT,
    RESTART,
    SHUT_DOWN,
    FINDER_OPEN_DOWNLOADS,
    FINDER_OPEN_DOCUMENTS,
    FINDER_OPEN_DESKTOP,
    FINDER_OPEN_HOME,
    FINDER_REVEAL_DOCUMENT,
];

/// Minimize the target app's focused (else main) window.
pub const WINDOW_MINIMIZE: &str = "window.minimize";
/// Bring back the target app's first minimized window.
pub const WINDOW_RESTORE: &str = "window.restore";
/// Put the target app's focused window in full screen.
pub const WINDOW_FULL_SCREEN: &str = "window.full_screen";
/// Take the target app's focused window out of full screen.
pub const WINDOW_EXIT_FULL_SCREEN: &str = "window.exit_full_screen";
/// Close the target app's focused window (its close button). Can lose
/// unsaved work: always confirmed ([`call_risk`]).
pub const WINDOW_CLOSE: &str = "window.close";
/// Bring the target app's focused window to the front of the app.
pub const WINDOW_RAISE: &str = "window.raise";
/// Hide the target app.
pub const APP_HIDE: &str = "app.hide";
/// Open a new window of the target app: its "New Window" menu item through
/// accessibility when the menu bar has one, else `cmd+n` translated
/// through the active keyboard layout. Always confirmed ([`call_risk`]).
pub const WINDOW_NEW: &str = "window.new";
/// Open a new window of the target app by its "New Window" menu item
/// through accessibility, and only that: never a key, so no other meaning
/// of `cmd+n` (a new message, a new document) can run. `NotFound` when the
/// menu bar has no such item; nothing is done then.
pub const WINDOW_NEW_BY_MENU: &str = "window.new_by_menu";
/// Move and size the target app's focused (else main) window to the left
/// half of its display's usable area ([`Placement::LeftHalf`]).
pub const WINDOW_LEFT_HALF: &str = "window.left_half";
/// The right half ([`Placement::RightHalf`]).
pub const WINDOW_RIGHT_HALF: &str = "window.right_half";
/// The top half ([`Placement::TopHalf`]).
pub const WINDOW_TOP_HALF: &str = "window.top_half";
/// The bottom half ([`Placement::BottomHalf`]).
pub const WINDOW_BOTTOM_HALF: &str = "window.bottom_half";
/// The whole usable area ([`Placement::Maximize`]): not full screen.
pub const WINDOW_MAXIMIZE: &str = "window.maximize";
/// The same size, centred on its display ([`Placement::Center`]).
pub const WINDOW_CENTER: &str = "window.center";
/// Copy the target app's selection: its `cmd+c` (translated through the
/// active keyboard layout), checked by the pasteboard's change count. The
/// clipboard's contents are never read.
pub const CLIPBOARD_COPY: &str = "clipboard.copy";
/// Cut the target app's selection: its `cmd+x`, checked like
/// [`CLIPBOARD_COPY`].
pub const CLIPBOARD_CUT: &str = "clipboard.cut";

/// Every call [`WindowCalls`] carries out. Each acts on the step's target
/// app.
pub const WINDOW_CALL_NAMES: &[&str] = &[
    CLIPBOARD_COPY,
    CLIPBOARD_CUT,
    WINDOW_MINIMIZE,
    WINDOW_RESTORE,
    WINDOW_FULL_SCREEN,
    WINDOW_EXIT_FULL_SCREEN,
    WINDOW_CLOSE,
    WINDOW_RAISE,
    APP_HIDE,
    WINDOW_NEW,
    WINDOW_NEW_BY_MENU,
    WINDOW_LEFT_HALF,
    WINDOW_RIGHT_HALF,
    WINDOW_TOP_HALF,
    WINDOW_BOTTOM_HALF,
    WINDOW_MAXIMIZE,
    WINDOW_CENTER,
];

/// Opens the context menu of one element of the target app through
/// accessibility (`AXShowMenu`), with no pointer: the route to a
/// right-click menu while the pixel route is off. The element is named by
/// the call's arguments, as a selector ([`show_menu_selector`]). Opening a
/// menu commits nothing; the item chosen next is an ordinary `ax_press`,
/// judged by the gate on its label ("Duplicate", "Move to Trash").
pub const ELEMENT_SHOW_MENU: &str = "element.show_menu";

/// The selector of an [`ELEMENT_SHOW_MENU`] call: the arguments `role`,
/// `title`, `title_contains`, `identifier` and `index`, as in a selector.
/// At least one of `role`, `title`, `title_contains` or `identifier` is
/// needed; any other argument is refused. A role alone names the first
/// element with it (`index` the next ones): the one text area of a
/// TextEdit window, or the element the gate judged, pinned by its role and
/// position when it has no title (a Finder list's name field, whose name
/// is its value).
pub fn show_menu_selector(
    args: &BTreeMap<String, String>,
) -> Result<reflex_types::Selector, ActError> {
    let mut sel = reflex_types::Selector::default();
    for (k, v) in args {
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k.as_str() {
            "role" => sel.role = Some(v.to_owned()),
            "title" => sel.title = Some(v.to_owned()),
            "title_contains" => sel.title_contains = Some(v.to_owned()),
            "identifier" | "id" => sel.identifier = Some(v.to_owned()),
            "index" => {
                sel.index = Some(v.parse().map_err(|_| {
                    ActError::Invalid(format!("{ELEMENT_SHOW_MENU}: index {v:?} is not a number"))
                })?)
            }
            other => {
                return Err(ActError::Invalid(format!(
                    "{ELEMENT_SHOW_MENU} takes no argument {other:?}"
                )))
            }
        }
    }
    if sel.role.is_none()
        && sel.title.is_none()
        && sel.title_contains.is_none()
        && sel.identifier.is_none()
    {
        return Err(ActError::Invalid(format!(
            "{ELEMENT_SHOW_MENU} needs a role, title, title_contains or identifier"
        )));
    }
    Ok(sel)
}

/// The arguments of an [`ELEMENT_SHOW_MENU`] call naming the element
/// `sel` names: the inverse of [`show_menu_selector`].
pub fn show_menu_args(sel: &reflex_types::Selector) -> BTreeMap<String, String> {
    let mut args = BTreeMap::new();
    let mut put = |k: &str, v: Option<String>| {
        if let Some(v) = v {
            args.insert(k.to_owned(), v);
        }
    };
    put("role", sel.role.clone());
    put("title", sel.title.clone());
    put("title_contains", sel.title_contains.clone());
    put("identifier", sel.identifier.clone());
    put("index", sel.index.map(|i| i.to_string()));
    args
}

/// Where a placement call puts a window: `AXPosition` and `AXSize` set
/// through accessibility, on the display that holds the window's centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The left half of the usable area.
    LeftHalf,
    /// The right half.
    RightHalf,
    /// The top half.
    TopHalf,
    /// The bottom half.
    BottomHalf,
    /// The whole usable area.
    Maximize,
    /// The window's own size, centred in the usable area (shrunk to fit).
    Center,
}

/// How far a placed window may be from its target and still count as
/// placed, in points, on the left edge and the width. Apps round sizes to
/// their own steps (a terminal to whole character cells).
pub const PLACE_TOLERANCE: f64 = 24.0;
/// The same for the top edge and the height: the system keeps a window
/// below the menu bar, and an app may keep a minimum height.
pub const PLACE_TOLERANCE_VERTICAL: f64 = 64.0;

impl Placement {
    /// The placement a call name stands for.
    pub fn of(name: &str) -> Option<Placement> {
        Some(match name {
            WINDOW_LEFT_HALF => Placement::LeftHalf,
            WINDOW_RIGHT_HALF => Placement::RightHalf,
            WINDOW_TOP_HALF => Placement::TopHalf,
            WINDOW_BOTTOM_HALF => Placement::BottomHalf,
            WINDOW_MAXIMIZE => Placement::Maximize,
            WINDOW_CENTER => Placement::Center,
            _ => return None,
        })
    }

    /// The frame the window should have: `area` is the usable area of its
    /// display (global points, origin at the top left), `window` its frame
    /// now.
    pub fn frame(self, area: reflex_ax::Frame, window: reflex_ax::Frame) -> reflex_ax::Frame {
        use reflex_ax::Frame;
        let (hw, hh) = ((area.w / 2.0).floor(), (area.h / 2.0).floor());
        match self {
            Placement::LeftHalf => Frame { w: hw, ..area },
            Placement::RightHalf => Frame {
                x: area.x + area.w - hw,
                w: hw,
                ..area
            },
            Placement::TopHalf => Frame { h: hh, ..area },
            Placement::BottomHalf => Frame {
                y: area.y + area.h - hh,
                h: hh,
                ..area
            },
            Placement::Maximize => area,
            Placement::Center => {
                let w = window.w.min(area.w);
                let h = window.h.min(area.h);
                Frame {
                    x: (area.x + (area.w - w) / 2.0).round(),
                    y: (area.y + (area.h - h) / 2.0).round(),
                    w,
                    h,
                }
            }
        }
    }
}

/// True when `got` is `target` within [`PLACE_TOLERANCE`] (left edge,
/// width) and [`PLACE_TOLERANCE_VERTICAL`] (top edge, height).
pub fn placed(target: reflex_ax::Frame, got: reflex_ax::Frame) -> bool {
    (got.x - target.x).abs() <= PLACE_TOLERANCE
        && (got.w - target.w).abs() <= PLACE_TOLERANCE
        && (got.y - target.y).abs() <= PLACE_TOLERANCE_VERTICAL
        && (got.h - target.h).abs() <= PLACE_TOLERANCE_VERTICAL
}

/// The platform's means of moving and sizing one window, for
/// [`place_window`].
pub trait WindowFrames {
    /// A live handle to one window.
    type Window;
    /// The app's focused window, else its main window.
    fn frame_window(&self, app: &AppId) -> Result<Self::Window, WindowError>;
    /// The window's frame now (`AXPosition`, `AXSize`). `Ok(None)`: it has
    /// none to read.
    fn read_frame(&self, window: &Self::Window) -> Result<Option<reflex_ax::Frame>, WindowError>;
    /// The usable area of the display that holds `frame`'s centre (the
    /// display nearest to it when none does), global points.
    fn usable_area(&self, app: &AppId, frame: reflex_ax::Frame) -> Option<reflex_ax::Frame>;
    /// Sets `AXPosition`.
    fn set_position(&self, window: &Self::Window, x: f64, y: f64) -> Result<(), WindowError>;
    /// Sets `AXSize`.
    fn set_size(&self, window: &Self::Window, w: f64, h: f64) -> Result<(), WindowError>;
}

/// When the frame is read again after a placement, from the first set.
const PLACE_REREADS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(150),
    Duration::from_millis(400),
    Duration::from_millis(1000),
];

/// Moves and sizes `app`'s focused (else main) window to `placement`:
/// nothing is done when it is already there. Position first (so the new
/// size fits on the display), then size, then the position again (an app
/// may move a window it resized). Then the frame is read at fixed marks up
/// to `timeout`; a frame that never comes within the tolerance is
/// `NotReached`, never a second try. Returns the frame read.
pub fn place_window<F: WindowFrames>(
    control: &F,
    app: &AppId,
    placement: Placement,
    timeout: Duration,
) -> Result<reflex_ax::Frame, WindowError> {
    let window = control.frame_window(app)?;
    let now = control
        .read_frame(&window)?
        .ok_or(WindowError::Unsupported("AXPosition"))?;
    let area = control
        .usable_area(app, now)
        .ok_or(WindowError::Unsupported("the display's usable area"))?;
    let target = placement.frame(area, now);
    if placed(target, now) {
        return Ok(now);
    }
    control.set_position(&window, target.x, target.y)?;
    control.set_size(&window, target.w, target.h)?;
    control.set_position(&window, target.x, target.y)?;
    let start = Instant::now();
    for mark in PLACE_REREADS.iter().filter(|m| **m <= timeout) {
        std::thread::sleep(mark.saturating_sub(start.elapsed()));
        if let Ok(Some(f)) = control.read_frame(&window) {
            if placed(target, f) {
                return Ok(f);
            }
        }
    }
    Err(WindowError::NotReached { last: None })
}

/// The risk a call carries whatever its routine declares, or `None`.
///
/// The executor gives a step this risk when the step declares none, so the
/// gate asks every time (a declared risk always confirms), the step is
/// never skipped because its check already holds, never retried, and no
/// step before it in its route is skipped. The labels match the store's
/// own: `lock`, `sleep`, `erase` (emptying the trash), `close` (a
/// window's unsaved work), `system` (log out, restart, shut down),
/// `capture` (a full-screen screenshot saved to disk) and `new_window`.
pub fn call_risk(name: &str) -> Option<&'static str> {
    match name {
        LOCK_SCREEN => Some("lock"),
        SLEEP => Some("sleep"),
        EMPTY_TRASH => Some("erase"),
        WINDOW_CLOSE => Some("close"),
        LOG_OUT | RESTART | SHUT_DOWN => Some("system"),
        SCREENSHOT_FULL => Some("capture"),
        WINDOW_NEW => Some("new_window"),
        _ => None,
    }
}

/// [`call_risk`] of an action: the risk of a `call`, `None` for any other
/// action.
pub fn action_risk(action: &StepAction) -> Option<&'static str> {
    match action {
        StepAction::Call { name, .. } => call_risk(name),
        _ => None,
    }
}

/// One volume step: a sixteenth of the range, as the keyboard's volume keys.
pub const VOLUME_STEP: f32 = 1.0 / 16.0;

/// How far the volume read back may be from the one set.
const VOLUME_TOLERANCE: f32 = 0.01;

/// When the appearance is read back after a switch, from the switch: the
/// system may apply it a moment later. Fixed reads, not a poll.
const APPEARANCE_REREADS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(250),
    Duration::from_millis(1000),
];

/// The bundle id of Mission Control.app, the direct route to Mission
/// Control.
pub const MISSION_CONTROL_BUNDLE: &str = "com.apple.exposelauncher";

/// A media key, or a brightness key (both are system-defined key events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    /// Play or pause.
    PlayPause,
    /// Next track.
    Next,
    /// Previous track.
    Previous,
    /// Display brightness up.
    BrightnessUp,
    /// Display brightness down.
    BrightnessDown,
}

/// A folder of the user's account that a Finder call opens. Resolved by
/// the platform when the call runs; no path is stored or logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    /// Downloads.
    Downloads,
    /// Documents.
    Documents,
    /// Desktop.
    Desktop,
    /// The home folder.
    Home,
}

impl KnownFolder {
    /// The folder a call name opens, if it opens one.
    pub fn of_call(name: &str) -> Option<KnownFolder> {
        Some(match name {
            FINDER_OPEN_DOWNLOADS => KnownFolder::Downloads,
            FINDER_OPEN_DOCUMENTS => KnownFolder::Documents,
            FINDER_OPEN_DESKTOP => KnownFolder::Desktop,
            FINDER_OPEN_HOME => KnownFolder::Home,
            _ => return None,
        })
    }
}

/// Ending the user's session or the machine's run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// Log out.
    LogOut,
    /// Restart.
    Restart,
    /// Shut down.
    ShutDown,
}

/// A system shortcut the user can rebind or turn off (System Settings >
/// Keyboard > Keyboard Shortcuts), read from the symbolic hotkeys
/// preference before a call posts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemShortcut {
    /// "Mission Control" (id 32; default control-up arrow).
    MissionControl,
    /// "Show Desktop" (id 36; default F11).
    ShowDesktop,
    /// "Show Spotlight search" (id 64; default command-space).
    Spotlight,
    /// "Save picture of selected area as a file" (id 30; default
    /// shift-command-4).
    ScreenshotSelection,
    /// "Save picture of screen as a file" (id 28; default
    /// shift-command-3).
    ScreenshotFull,
}

/// Modifier bits a binding may hold, as the preference stores them (the
/// `NSEventModifierFlags` bits, which equal the Quartz event flag masks):
/// shift, control, option, command, numeric pad and function. Caps lock is
/// dropped.
pub const HOTKEY_MODIFIER_MASK: u64 = 0x0002_0000 // shift
    | 0x0004_0000 // control
    | 0x0008_0000 // option
    | 0x0010_0000 // command
    | 0x0020_0000 // numeric pad
    | 0x0080_0000; // function

impl SystemShortcut {
    /// The id of the shortcut in the symbolic hotkeys preference
    /// (`com.apple.symbolichotkeys`, `AppleSymbolicHotKeys`).
    pub fn id(self) -> u32 {
        match self {
            SystemShortcut::MissionControl => 32,
            SystemShortcut::ShowDesktop => 36,
            SystemShortcut::Spotlight => 64,
            SystemShortcut::ScreenshotSelection => 30,
            SystemShortcut::ScreenshotFull => 28,
        }
    }

    /// The system's default binding, used only when the preference was
    /// read and holds no entry for this shortcut (the user never changed
    /// it). Apple's documented defaults: control-up arrow, F11,
    /// command-space, shift-command-4.
    pub fn default_binding(self) -> Hotkey {
        let (keycode, flags) = match self {
            // kVK_UpArrow; control, with the function and numeric pad bits
            // an arrow key's own events carry.
            SystemShortcut::MissionControl => (126, 0x0004_0000 | 0x0080_0000 | 0x0020_0000),
            // kVK_F11; function.
            SystemShortcut::ShowDesktop => (103, 0x0080_0000),
            // kVK_Space; command.
            SystemShortcut::Spotlight => (49, 0x0010_0000),
            // kVK_ANSI_4; shift and command.
            SystemShortcut::ScreenshotSelection => (21, 0x0002_0000 | 0x0010_0000),
            // kVK_ANSI_3; shift and command.
            SystemShortcut::ScreenshotFull => (20, 0x0002_0000 | 0x0010_0000),
        };
        Hotkey { keycode, flags }
    }

    /// A short name for messages.
    pub fn name(self) -> &'static str {
        match self {
            SystemShortcut::MissionControl => "Mission Control",
            SystemShortcut::ShowDesktop => "Show Desktop",
            SystemShortcut::Spotlight => "Show Spotlight search",
            SystemShortcut::ScreenshotSelection => "Save picture of selected area as a file",
            SystemShortcut::ScreenshotFull => "Save picture of screen as a file",
        }
    }
}

/// A key binding: a virtual key code and the modifier flags held with it
/// (bits of [`HOTKEY_MODIFIER_MASK`]). The key code is the one the binding
/// was recorded with, so it is posted as is, whatever the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    /// Virtual key code.
    pub keycode: u16,
    /// Modifier flags.
    pub flags: u64,
}

/// One entry of the symbolic hotkeys preference, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyEntry {
    /// The entry's `enabled` flag; `None` when the entry has none.
    pub enabled: Option<bool>,
    /// The entry's `value.parameters`: character, key code, modifier
    /// flags. `None` when the entry has no value.
    pub parameters: Option<Vec<i64>>,
}

/// Why a system shortcut was not posted. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutError {
    /// The user turned the shortcut off, or cleared its keys.
    Disabled(SystemShortcut),
    /// The preference could not be read, so whether the shortcut is on is
    /// unknown.
    Unreadable(String),
    /// The entry does not have the expected shape.
    Malformed(SystemShortcut),
}

impl std::fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShortcutError::Disabled(s) => write!(
                f,
                "the \"{}\" keyboard shortcut is turned off in System Settings",
                s.name()
            ),
            ShortcutError::Unreadable(why) => {
                write!(f, "the keyboard shortcut settings could not be read: {why}")
            }
            ShortcutError::Malformed(s) => write!(
                f,
                "the \"{}\" keyboard shortcut setting has an unknown form",
                s.name()
            ),
        }
    }
}

impl std::error::Error for ShortcutError {}

impl From<ShortcutError> for ActError {
    /// A turned-off shortcut is `Unsupported`: the route does not exist on
    /// this Mac, and a later route may. The others are `Platform`.
    fn from(e: ShortcutError) -> ActError {
        match e {
            ShortcutError::Disabled(_) => ActError::Unsupported(e.to_string()),
            _ => ActError::Platform(e.to_string()),
        }
    }
}

/// The user's binding of `shortcut`, from its preference entry (`None`:
/// the preference was read and has no entry, so the system default
/// applies).
///
/// - `enabled` false: [`ShortcutError::Disabled`];
/// - a key code of 65535 (the keys were cleared): `Disabled`;
/// - no value: the default binding (only `enabled` was stored);
/// - parameters other than three integers with a key code below 65535:
///   [`ShortcutError::Malformed`].
pub fn binding(
    shortcut: SystemShortcut,
    entry: Option<&HotkeyEntry>,
) -> Result<Hotkey, ShortcutError> {
    let Some(entry) = entry else {
        return Ok(shortcut.default_binding());
    };
    if entry.enabled == Some(false) {
        return Err(ShortcutError::Disabled(shortcut));
    }
    let Some(params) = &entry.parameters else {
        return Ok(shortcut.default_binding());
    };
    let [_, keycode, mods] = params.as_slice() else {
        return Err(ShortcutError::Malformed(shortcut));
    };
    if *keycode == 0xFFFF {
        return Err(ShortcutError::Disabled(shortcut));
    }
    let keycode = u16::try_from(*keycode).map_err(|_| ShortcutError::Malformed(shortcut))?;
    let mods = u64::try_from(*mods).map_err(|_| ShortcutError::Malformed(shortcut))?;
    Ok(Hotkey {
        keycode,
        flags: mods & HOTKEY_MODIFIER_MASK,
    })
}

/// The platform's means for the system commands. Every method acts on the
/// whole system (the default output device, the media key handler, the
/// window server, the Finder), never on one app.
pub trait SystemControl: Send + Sync {
    /// The default output device's volume, 0.0 to 1.0.
    fn volume(&self) -> Result<f32, ActError>;
    /// Sets the default output device's volume, 0.0 to 1.0.
    fn set_volume(&self, volume: f32) -> Result<(), ActError>;
    /// Whether the default output device is muted.
    fn muted(&self) -> Result<bool, ActError>;
    /// Mutes or unmutes the default output device.
    fn set_muted(&self, muted: bool) -> Result<(), ActError>;
    /// Presses and releases a media or brightness key, system-wide.
    fn media_key(&self, key: MediaKey) -> Result<(), ActError>;
    /// Locks the screen.
    fn lock_screen(&self) -> Result<(), ActError>;
    /// Opens the system screenshot toolbar.
    fn screenshot_toolbar(&self) -> Result<(), ActError>;
    /// Puts the Mac to sleep now.
    fn sleep_now(&self) -> Result<(), ActError>;
    /// Switches the appearance between light and dark and returns whether
    /// it was dark before and whether it reads dark right after.
    fn toggle_dark_mode(&self) -> Result<(bool, bool), ActError>;
    /// Whether the appearance is dark, read now.
    fn dark_mode(&self) -> Result<bool, ActError>;
    /// Opens a system app by bundle id (Mission Control.app).
    /// `Unsupported` when it is not installed.
    fn open_system_app(&self, bundle_id: &str) -> Result<(), ActError>;
    /// The entry of the symbolic hotkeys preference with this id, read
    /// now: `Ok(None)` when the preference was read and has no such entry.
    fn symbolic_hotkey(&self, id: u32) -> Result<Option<HotkeyEntry>, ActError>;
    /// Presses and releases `key` with its modifiers, system-wide.
    fn post_hotkey(&self, key: Hotkey) -> Result<(), ActError>;
    /// Empties the Finder's trash.
    fn empty_trash(&self) -> Result<(), ActError>;
    /// Logs out, restarts or shuts down.
    fn end_session(&self, how: SessionEnd) -> Result<(), ActError>;
    /// Opens `folder`, resolved now, in a Finder window. The default
    /// cannot (`Unsupported`, nothing done).
    fn open_folder(&self, folder: KnownFolder) -> Result<(), ActError> {
        Err(ActError::Unsupported(format!(
            "no Finder route to open {folder:?}"
        )))
    }
    /// Shows the frontmost app's document selected in the Finder. The
    /// default cannot (`Unsupported`, nothing done).
    fn reveal_front_document(&self) -> Result<(), ActError> {
        Err(ActError::Unsupported(
            "no route to show a document in the Finder".into(),
        ))
    }
}

/// Carries out the calls of [`SYSTEM_CALL_NAMES`] through a
/// [`SystemControl`].
///
/// Volume, mute and the appearance are checked by reading them back: a
/// device whose volume cannot be set (some HDMI and AirPlay outputs) fails
/// the step instead of reporting success. Media and brightness keys, the
/// lock, sleep, the toolbar, shortcuts and the trash have no state this
/// reads back.
///
/// Mission Control opens Mission Control.app (a direct route); only when it
/// is not installed is the user's Mission Control shortcut posted. Show
/// Desktop, Spotlight and the selection screenshot have no direct public
/// route: their shortcut is read from the user's settings first, and one
/// the user turned off is refused ([`ShortcutError::Disabled`], as
/// `Unsupported`), never replaced by the default keys.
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
            BRIGHTNESS_UP => c.media_key(MediaKey::BrightnessUp),
            BRIGHTNESS_DOWN => c.media_key(MediaKey::BrightnessDown),
            LOCK_SCREEN => c.lock_screen(),
            SCREENSHOT => c.screenshot_toolbar(),
            SLEEP => c.sleep_now(),
            DARK_MODE_TOGGLE => self.toggle_dark_checked(),
            MISSION_CONTROL => match c.open_system_app(MISSION_CONTROL_BUNDLE) {
                Err(ActError::Unsupported(_)) => self.shortcut(SystemShortcut::MissionControl),
                other => other,
            },
            SHOW_DESKTOP => self.shortcut(SystemShortcut::ShowDesktop),
            SPOTLIGHT => self.shortcut(SystemShortcut::Spotlight),
            SCREENSHOT_SELECTION => self.shortcut(SystemShortcut::ScreenshotSelection),
            SCREENSHOT_FULL => self.shortcut(SystemShortcut::ScreenshotFull),
            EMPTY_TRASH => c.empty_trash(),
            LOG_OUT => c.end_session(SessionEnd::LogOut),
            RESTART => c.end_session(SessionEnd::Restart),
            SHUT_DOWN => c.end_session(SessionEnd::ShutDown),
            FINDER_REVEAL_DOCUMENT => c.reveal_front_document(),
            _ => match KnownFolder::of_call(name) {
                Some(folder) => c.open_folder(folder),
                None => Err(ActError::Unsupported(format!("no system call {name}"))),
            },
        }
    }

    /// Posts the user's binding of `shortcut`, read now; refuses one that
    /// is turned off or that cannot be read.
    fn shortcut(&self, shortcut: SystemShortcut) -> Result<(), ActError> {
        let entry = self.control.symbolic_hotkey(shortcut.id())?;
        let key = binding(shortcut, entry.as_ref())?;
        self.control.post_hotkey(key)
    }

    fn toggle_dark_checked(&self) -> Result<(), ActError> {
        let start = Instant::now();
        let (before, mut now) = self.control.toggle_dark_mode()?;
        for mark in APPEARANCE_REREADS {
            if now != before {
                return Ok(());
            }
            std::thread::sleep(mark.saturating_sub(start.elapsed()));
            now = self.control.dark_mode()?;
        }
        if now != before {
            return Ok(());
        }
        Err(ActError::Platform(format!(
            "the appearance stayed {}",
            if now { "dark" } else { "light" }
        )))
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

/// Whether this process may send Apple Events to an app (macOS
/// Automation permission, System Settings > Privacy & Security >
/// Automation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationConsent {
    /// Allowed.
    Granted,
    /// The user refused it.
    Denied,
    /// Never asked yet: sending would show the system's prompt.
    NotAsked,
    /// The target app is not running, so the system cannot say.
    NotRunning,
}

/// `AEDeterminePermissionToAutomateTarget`'s answers.
const AE_GRANTED: i32 = 0;
const AE_NOT_PERMITTED: i32 = -1743;
const AE_NEEDS_CONSENT: i32 = -1744;
const PROC_NOT_FOUND: i32 = -600;

/// The consent an `AEDeterminePermissionToAutomateTarget` status means;
/// any other status is an error.
pub fn consent_of_status(status: i32) -> Result<AutomationConsent, ActError> {
    match status {
        AE_GRANTED => Ok(AutomationConsent::Granted),
        AE_NOT_PERMITTED => Ok(AutomationConsent::Denied),
        AE_NEEDS_CONSENT => Ok(AutomationConsent::NotAsked),
        PROC_NOT_FOUND => Ok(AutomationConsent::NotRunning),
        other => Err(ActError::Platform(format!(
            "the Automation permission could not be read (status {other})"
        ))),
    }
}

/// The platform's means to read and ask the Automation permission:
/// `mac::MacAutomation` on macOS, a fake in tests.
pub trait AutomationProbe {
    /// `AEDeterminePermissionToAutomateTarget` for `bundle_id`, with
    /// `ask` as `askUserIfNeeded`: with `ask` false it never shows a
    /// prompt; with `ask` true it may, and blocks until the user answers.
    fn permission(&self, bundle_id: &str, ask: bool) -> Result<i32, ActError>;
    /// Starts the app hidden, without activating it, and returns at once.
    fn start_hidden(&self, bundle_id: &str) -> Result<(), ActError>;
}

/// How often a started target is asked again while it comes up.
const AUTOMATION_POLL: Duration = Duration::from_millis(100);

/// The Automation permission for `bundle_id`, read without a prompt and
/// without starting anything: a target that is not running is
/// [`AutomationConsent::NotRunning`].
pub fn automation_consent(
    probe: &impl AutomationProbe,
    bundle_id: &str,
) -> Result<AutomationConsent, ActError> {
    consent_of_status(probe.permission(bundle_id, false)?)
}

/// The status once the target runs: starts it hidden when it does not,
/// and asks again (without a prompt) every 100 ms for up to `wait`.
fn status_running(
    probe: &impl AutomationProbe,
    bundle_id: &str,
    wait: Duration,
) -> Result<AutomationConsent, ActError> {
    let mut consent = automation_consent(probe, bundle_id)?;
    if consent == AutomationConsent::NotRunning {
        probe.start_hidden(bundle_id)?;
        let start = Instant::now();
        while consent == AutomationConsent::NotRunning && start.elapsed() < wait {
            std::thread::sleep(AUTOMATION_POLL.min(wait));
            consent = automation_consent(probe, bundle_id)?;
        }
    }
    Ok(consent)
}

/// Shows the system's Automation prompt for `bundle_id` when it was never
/// asked, and returns the answer. A target that is not running is started
/// hidden first (and waited for up to `wait`); one already granted or
/// denied is not asked again (the system shows no prompt then). Blocks
/// while the prompt is up: call it off the main thread, and only on the
/// user's click.
pub fn request_automation(
    probe: &impl AutomationProbe,
    bundle_id: &str,
    wait: Duration,
) -> Result<AutomationConsent, ActError> {
    match status_running(probe, bundle_id, wait)? {
        AutomationConsent::NotAsked => consent_of_status(probe.permission(bundle_id, true)?),
        other => Ok(other),
    }
}

/// `Ok` only when Apple Events to `bundle_id` are already allowed. Starts a
/// target that is not running hidden (System Events starts on demand),
/// never shows a prompt. Otherwise `Unsupported`, nothing sent.
pub fn automation_ready(
    probe: &impl AutomationProbe,
    bundle_id: &str,
    wait: Duration,
) -> Result<(), ActError> {
    match status_running(probe, bundle_id, wait)? {
        AutomationConsent::Granted => Ok(()),
        AutomationConsent::Denied => Err(ActError::Unsupported(format!(
            "Automation of {bundle_id} was refused in System Settings > Privacy & Security > \
             Automation; nothing was sent"
        ))),
        AutomationConsent::NotAsked => Err(ActError::Unsupported(format!(
            "Reflex has not been allowed to control {bundle_id} yet (Automation permission); \
             nothing was sent"
        ))),
        AutomationConsent::NotRunning => Err(ActError::Platform(format!(
            "{bundle_id} did not start, so its Automation permission could not be read"
        ))),
    }
}

/// The platform's direct window and app actions, each one subscribed to
/// the app's notifications before it acts and waited for (see
/// [`reflex_ax::perform`]): `reflex_ax::MacAx` on macOS,
/// [`reflex_ax::FakeWindows`] in tests.
pub trait WindowRoutes {
    /// Performs `action` on `app`'s window (focused, else main; for
    /// restore, the first minimized one) and waits up to `timeout` for its
    /// post-state.
    fn window(
        &self,
        app: &AppId,
        action: WindowAction,
        timeout: Duration,
    ) -> Result<Performed<WindowState>, WindowError>;
    /// Hides `app` and waits up to `timeout` until it reads hidden.
    fn hide(&self, app: &AppId, timeout: Duration) -> Result<Performed<bool>, WindowError>;
    /// Presses the menu-bar item titled `title` of `app` through
    /// accessibility (no pointer, menu not opened). `Ok(false)` when the
    /// menu bar has no such item; nothing was done then. An item that is
    /// there but disabled is an error, not `Ok(false)`. The default has no
    /// menu access.
    fn press_menu_item(&self, app: &AppId, title: &str) -> Result<bool, ActError> {
        let _ = (app, title);
        Ok(false)
    }
    /// Posts the key chord `chord` (`cmd+n`) to `app`'s process, its key
    /// translated through the active keyboard layout. The default cannot.
    fn press_shortcut(&self, app: &AppId, chord: &str) -> Result<(), ActError> {
        let _ = chord;
        Err(ActError::Unsupported(format!("no keyboard route to {app}")))
    }
    /// Moves and sizes `app`'s focused (else main) window
    /// ([`place_window`]). The default cannot: `Unsupported`, nothing done.
    fn place(
        &self,
        app: &AppId,
        placement: Placement,
        timeout: Duration,
    ) -> Result<reflex_ax::Frame, WindowError> {
        let _ = (app, placement, timeout);
        Err(WindowError::Unsupported("AXPosition"))
    }
    /// The system pasteboard's change count, read now: a number that grows
    /// each time anything is put on the clipboard. Never its contents. The
    /// default reads the general pasteboard's count on macOS and cannot
    /// elsewhere; test doubles answer their own.
    fn pasteboard_change_count(&self) -> Result<i64, ActError> {
        #[cfg(target_os = "macos")]
        {
            Ok(crate::mac::pasteboard_change_count())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(ActError::Unsupported(
                "no pasteboard on this platform".into(),
            ))
        }
    }
}

/// The chord a clipboard call presses, for [`CLIPBOARD_COPY`] and
/// [`CLIPBOARD_CUT`] (Apple, "Mac keyboard shortcuts",
/// support.apple.com/en-us/102650).
pub fn clipboard_chord(name: &str) -> Option<&'static str> {
    match name {
        CLIPBOARD_COPY => Some("cmd+c"),
        CLIPBOARD_CUT => Some("cmd+x"),
        _ => None,
    }
}

/// When the pasteboard's change count is read again after a copy or cut,
/// from the key press: the app writes the clipboard a moment later. Fixed
/// reads, not a poll.
const CLIPBOARD_REREADS: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_millis(50),
    Duration::from_millis(150),
    Duration::from_millis(400),
    Duration::from_millis(1000),
];

/// The title of the menu item `window.new` presses.
pub const NEW_WINDOW_ITEM: &str = "New Window";
/// The chord `window.new` posts when the menu bar has no such item.
pub const NEW_WINDOW_CHORD: &str = "cmd+n";

impl WindowRoutes for FakeWindows {
    fn window(
        &self,
        app: &AppId,
        action: WindowAction,
        timeout: Duration,
    ) -> Result<Performed<WindowState>, WindowError> {
        // The fake posts no notifications: only the timed reads are left.
        let closed = std::sync::mpsc::channel().1;
        reflex_ax::perform(self, app, action, &closed, timeout)
    }

    fn hide(&self, app: &AppId, timeout: Duration) -> Result<Performed<bool>, WindowError> {
        let closed = std::sync::mpsc::channel().1;
        reflex_ax::perform_hide(self, app, true, &closed, timeout)
    }

    /// The fake windows have no pasteboard: a test never reads the real one.
    fn pasteboard_change_count(&self) -> Result<i64, ActError> {
        Err(ActError::Unsupported(
            "the fake windows have no pasteboard".into(),
        ))
    }
}

/// How long a window action's post-state is waited for by default: the
/// executor's default check timeout.
pub const DEFAULT_WINDOW_TIMEOUT: Duration = crate::DEFAULT_CHECK_TIMEOUT;

/// Carries out the calls of [`WINDOW_CALL_NAMES`] on the step's target app
/// through [`WindowRoutes`].
#[derive(Debug)]
pub struct WindowCalls<W> {
    routes: W,
    timeout: Duration,
}

impl<W: WindowRoutes> WindowCalls<W> {
    /// The calls over `routes`, waiting [`DEFAULT_WINDOW_TIMEOUT`] for each
    /// post-state.
    pub fn new(routes: W) -> Self {
        WindowCalls {
            routes,
            timeout: DEFAULT_WINDOW_TIMEOUT,
        }
    }

    /// Waits `timeout` for each post-state instead.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The routes, for inspection.
    pub fn routes(&self) -> &W {
        &self.routes
    }

    /// True when `name` is one of [`WINDOW_CALL_NAMES`].
    pub fn handles(name: &str) -> bool {
        WINDOW_CALL_NAMES.contains(&name)
    }

    /// The window action a call name stands for; `None` for `app.hide`,
    /// `window.new`, `window.new_by_menu`, the placements ([`Placement`])
    /// and for names that are not window calls.
    pub fn action_of(name: &str) -> Option<WindowAction> {
        Some(match name {
            WINDOW_MINIMIZE => WindowAction::Minimize,
            WINDOW_RESTORE => WindowAction::Restore,
            WINDOW_FULL_SCREEN => WindowAction::EnterFullScreen,
            WINDOW_EXIT_FULL_SCREEN => WindowAction::ExitFullScreen,
            WINDOW_CLOSE => WindowAction::Close,
            WINDOW_RAISE => WindowAction::Raise,
            _ => return None,
        })
    }

    /// Performs the call on `app`. A goal that already holds (the window
    /// is already minimized, the app already hidden) does nothing and
    /// succeeds. Errors are [`window_failure`]'s: `Unsupported` (fall
    /// through to the next route) only when keys may do what the direct
    /// route could not, before anything was done.
    pub fn call(
        &self,
        name: &str,
        app: Option<&AppId>,
        args: &BTreeMap<String, String>,
    ) -> Result<(), ActError> {
        if !Self::handles(name) {
            return Err(ActError::Unsupported(format!("no window call {name}")));
        }
        if !args.is_empty() {
            return Err(ActError::Invalid(format!("{name} takes no arguments")));
        }
        let app = app.ok_or_else(|| ActError::Invalid(format!("{name} needs a target app")))?;
        if let Some(chord) = clipboard_chord(name) {
            return self.clipboard(app, chord);
        }
        if name == WINDOW_NEW_BY_MENU {
            if self.routes.press_menu_item(app, NEW_WINDOW_ITEM)? {
                return Ok(());
            }
            return Err(ActError::NotFound(format!(
                "{app} has no \"{NEW_WINDOW_ITEM}\" menu item"
            )));
        }
        if let Some(p) = Placement::of(name) {
            return self
                .routes
                .place(app, p, self.timeout)
                .map(|_| ())
                .map_err(|e| window_failure(app, &e));
        }
        if name == WINDOW_NEW {
            // The menu item first (a direct route by accessibility); the
            // shortcut only when the menu bar has none.
            if self.routes.press_menu_item(app, NEW_WINDOW_ITEM)? {
                return Ok(());
            }
            return self.routes.press_shortcut(app, NEW_WINDOW_CHORD);
        }
        let done = match Self::action_of(name) {
            Some(action) => self.routes.window(app, action, self.timeout).map(|_| ()),
            None => self.routes.hide(app, self.timeout).map(|_| ()),
        };
        done.map_err(|e| window_failure(app, &e))
    }

    /// Copy or cut: the change count first (nothing is pressed when it
    /// cannot be read), then the chord to the app, then the count read
    /// again at [`CLIPBOARD_REREADS`]. Unchanged: `Platform` (nothing was
    /// selected, or the app has no such command), never `Unsupported`, so
    /// the chord is not pressed twice.
    fn clipboard(&self, app: &AppId, chord: &str) -> Result<(), ActError> {
        let before = self.routes.pasteboard_change_count()?;
        let start = Instant::now();
        self.routes.press_shortcut(app, chord)?;
        for mark in CLIPBOARD_REREADS {
            std::thread::sleep(mark.saturating_sub(start.elapsed()));
            if self.routes.pasteboard_change_count()? != before {
                return Ok(());
            }
        }
        Err(ActError::Platform(format!(
            "nothing reached the clipboard from {app}: is anything selected?"
        )))
    }
}

/// The `ActError` a window or hide failure is delivered as, and the precise
/// error reported to the engine (`crate::report_delivery_failure`) where
/// one exists:
///
/// - [`WindowError::keys_may_help`] (attribute missing or not settable, the
///   app refused): `Unsupported`, nothing reported, so the routine's next
///   route (its keyboard shortcut) is tried;
/// - no window for the action, or the window went away: `NotFound`;
/// - the app unreachable: as an accessibility failure (no permission,
///   not running, several instances), reported precisely;
/// - a disabled close button: `Platform` (its shortcut is disabled too);
/// - the action was made but its effect not seen in time (`NotReached`):
///   `Platform`. Never `Unsupported`: the action must not be made twice.
pub fn window_failure(app: &AppId, e: &WindowError) -> ActError {
    if e.keys_may_help() {
        return ActError::Unsupported(format!("direct route unavailable: {e}"));
    }
    match e {
        WindowError::NoWindow | WindowError::Gone => ActError::NotFound(e.to_string()),
        WindowError::Source(ax) => {
            crate::report_delivery_failure(crate::ExecError::Ax(ax.clone()));
            match ax {
                AxError::AppNotFound(_) => ActError::NotFound(format!("{app} is not running")),
                AxError::Ambiguous { instances, .. } => ActError::Invalid(format!(
                    "ambiguous: {instances} instances of {app} run; pin one process"
                )),
                other => ActError::Platform(other.to_string()),
            }
        }
        _ => ActError::Platform(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_ax::FakeWindow;
    use std::sync::Mutex;

    /// A fake system: volume, mute and appearance in memory, a shortcut
    /// preference, other calls listed.
    #[derive(Debug, Default)]
    struct Fake {
        volume: Mutex<f32>,
        muted: Mutex<bool>,
        dark: Mutex<bool>,
        /// The device ignores volume and appearance changes.
        fixed: bool,
        /// Mission Control.app is not installed.
        no_mission_control_app: bool,
        /// The symbolic hotkeys preference: `None` means it cannot be read.
        hotkeys: Option<BTreeMap<u32, HotkeyEntry>>,
        log: Mutex<Vec<String>>,
    }

    impl Fake {
        fn note(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
    }

    impl SystemControl for Fake {
        fn volume(&self) -> Result<f32, ActError> {
            Ok(*self.volume.lock().unwrap())
        }
        fn set_volume(&self, v: f32) -> Result<(), ActError> {
            self.note(format!("volume {v:.4}"));
            if !self.fixed {
                *self.volume.lock().unwrap() = v;
            }
            Ok(())
        }
        fn muted(&self) -> Result<bool, ActError> {
            Ok(*self.muted.lock().unwrap())
        }
        fn set_muted(&self, m: bool) -> Result<(), ActError> {
            self.note(format!("muted {m}"));
            if !self.fixed {
                *self.muted.lock().unwrap() = m;
            }
            Ok(())
        }
        fn media_key(&self, key: MediaKey) -> Result<(), ActError> {
            self.note(format!("{key:?}"));
            Ok(())
        }
        fn lock_screen(&self) -> Result<(), ActError> {
            self.note("lock".into());
            Ok(())
        }
        fn screenshot_toolbar(&self) -> Result<(), ActError> {
            self.note("screenshot".into());
            Ok(())
        }
        fn sleep_now(&self) -> Result<(), ActError> {
            self.note("sleep".into());
            Ok(())
        }
        fn toggle_dark_mode(&self) -> Result<(bool, bool), ActError> {
            self.note("toggle dark".into());
            let mut d = self.dark.lock().unwrap();
            let before = *d;
            if !self.fixed {
                *d = !before;
            }
            Ok((before, *d))
        }
        fn dark_mode(&self) -> Result<bool, ActError> {
            Ok(*self.dark.lock().unwrap())
        }
        fn open_system_app(&self, bundle_id: &str) -> Result<(), ActError> {
            if self.no_mission_control_app {
                return Err(ActError::Unsupported("not installed".into()));
            }
            self.note(format!("open {bundle_id}"));
            Ok(())
        }
        fn symbolic_hotkey(&self, id: u32) -> Result<Option<HotkeyEntry>, ActError> {
            match &self.hotkeys {
                Some(m) => Ok(m.get(&id).cloned()),
                None => Err(ShortcutError::Unreadable("fake".into()).into()),
            }
        }
        fn post_hotkey(&self, key: Hotkey) -> Result<(), ActError> {
            self.note(format!("hotkey {} {:#x}", key.keycode, key.flags));
            Ok(())
        }
        fn empty_trash(&self) -> Result<(), ActError> {
            self.note("empty trash".into());
            Ok(())
        }
        fn end_session(&self, how: SessionEnd) -> Result<(), ActError> {
            self.note(format!("{how:?}"));
            Ok(())
        }
    }

    fn calls(volume: f32, muted: bool) -> SystemCalls<Fake> {
        let f = Fake {
            hotkeys: Some(BTreeMap::new()),
            ..Fake::default()
        };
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
            BRIGHTNESS_UP,
            BRIGHTNESS_DOWN,
            SLEEP,
            EMPTY_TRASH,
            LOG_OUT,
            RESTART,
            SHUT_DOWN,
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
                "screenshot",
                "BrightnessUp",
                "BrightnessDown",
                "sleep",
                "empty trash",
                "LogOut",
                "Restart",
                "ShutDown"
            ]
        );
    }

    #[test]
    fn unknown_names_and_any_argument_do_nothing() {
        let c = calls(0.5, false);
        for name in ["system.shutdown", "system.do_not_disturb_toggle"] {
            assert!(matches!(
                c.call(name, &none()),
                Err(ActError::Unsupported(_))
            ));
        }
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

    #[test]
    fn dark_mode_toggles_and_is_read_back() {
        let c = calls(0.5, false);
        c.call(DARK_MODE_TOGGLE, &none()).unwrap();
        assert!(c.control().dark_mode().unwrap());
        c.call(DARK_MODE_TOGGLE, &none()).unwrap();
        assert!(!c.control().dark_mode().unwrap());
        let stuck = SystemCalls::new(Fake {
            fixed: true,
            ..Fake::default()
        });
        assert!(matches!(
            stuck.call(DARK_MODE_TOGGLE, &none()),
            Err(ActError::Platform(_))
        ));
    }

    #[test]
    fn mission_control_opens_its_app_and_uses_the_shortcut_only_without_it() {
        let c = calls(0.5, false);
        c.call(MISSION_CONTROL, &none()).unwrap();
        assert_eq!(log(&c), vec![format!("open {MISSION_CONTROL_BUNDLE}")]);
        let c = SystemCalls::new(Fake {
            no_mission_control_app: true,
            hotkeys: Some(BTreeMap::new()),
            ..Fake::default()
        });
        c.call(MISSION_CONTROL, &none()).unwrap();
        assert_eq!(log(&c), vec!["hotkey 126 0xa40000"]);
    }

    fn entry(enabled: bool, params: Option<[i64; 3]>) -> HotkeyEntry {
        HotkeyEntry {
            enabled: Some(enabled),
            parameters: params.map(|p| p.to_vec()),
        }
    }

    #[test]
    fn shortcuts_use_the_users_binding_and_defaults_only_without_an_entry() {
        // The user moved Spotlight to control-space and left the others.
        let mut prefs = BTreeMap::new();
        prefs.insert(64, entry(true, Some([32, 49, 0x40000])));
        let c = SystemCalls::new(Fake {
            hotkeys: Some(prefs),
            ..Fake::default()
        });
        c.call(SPOTLIGHT, &none()).unwrap();
        c.call(SHOW_DESKTOP, &none()).unwrap();
        c.call(SCREENSHOT_SELECTION, &none()).unwrap();
        c.call(SCREENSHOT_FULL, &none()).unwrap();
        assert_eq!(
            log(&c),
            vec![
                "hotkey 49 0x40000",
                "hotkey 103 0x800000",
                "hotkey 21 0x120000",
                "hotkey 20 0x120000"
            ]
        );
    }

    #[test]
    fn a_turned_off_or_unreadable_shortcut_sends_nothing() {
        let mut prefs = BTreeMap::new();
        prefs.insert(36, entry(false, Some([65535, 103, 0x800000])));
        prefs.insert(30, entry(true, Some([65535, 65535, 0])));
        prefs.insert(
            64,
            HotkeyEntry {
                enabled: Some(true),
                parameters: Some(vec![32, 49]),
            },
        );
        let c = SystemCalls::new(Fake {
            hotkeys: Some(prefs),
            ..Fake::default()
        });
        let e = c.call(SHOW_DESKTOP, &none()).unwrap_err();
        assert!(matches!(e, ActError::Unsupported(ref m) if m.contains("turned off")));
        assert!(matches!(
            c.call(SCREENSHOT_SELECTION, &none()),
            Err(ActError::Unsupported(_))
        ));
        assert!(matches!(
            c.call(SPOTLIGHT, &none()),
            Err(ActError::Platform(_))
        ));
        // A preference that cannot be read is not taken for the defaults.
        let mut off = BTreeMap::new();
        off.insert(28, entry(false, Some([51, 20, 0x120000])));
        let c2 = SystemCalls::new(Fake {
            hotkeys: Some(off),
            ..Fake::default()
        });
        assert!(matches!(
            c2.call(SCREENSHOT_FULL, &none()),
            Err(ActError::Unsupported(_))
        ));
        assert!(log(&c2).is_empty());
        let blind = SystemCalls::new(Fake::default());
        assert!(matches!(
            blind.call(SPOTLIGHT, &none()),
            Err(ActError::Platform(_))
        ));
        assert!(log(&c).is_empty() && log(&blind).is_empty());
    }

    #[test]
    fn binding_keeps_modifier_bits_only() {
        let e = entry(true, Some([32, 49, 0x0010_0000 | 0x0001_0000 | 0x1]));
        assert_eq!(
            binding(SystemShortcut::Spotlight, Some(&e)),
            Ok(Hotkey {
                keycode: 49,
                flags: 0x0010_0000
            })
        );
        let only_enabled = HotkeyEntry {
            enabled: Some(true),
            parameters: None,
        };
        assert_eq!(
            binding(SystemShortcut::ShowDesktop, Some(&only_enabled)),
            Ok(SystemShortcut::ShowDesktop.default_binding())
        );
    }

    #[test]
    fn risky_calls_carry_their_risk() {
        for (name, risk) in [
            (LOCK_SCREEN, "lock"),
            (SLEEP, "sleep"),
            (EMPTY_TRASH, "erase"),
            (WINDOW_CLOSE, "close"),
            (LOG_OUT, "system"),
            (RESTART, "system"),
            (SHUT_DOWN, "system"),
            (SCREENSHOT_FULL, "capture"),
            (WINDOW_NEW, "new_window"),
        ] {
            assert_eq!(call_risk(name), Some(risk));
        }
        for name in [VOLUME_UP, WINDOW_MINIMIZE, APP_HIDE, DARK_MODE_TOGGLE] {
            assert_eq!(call_risk(name), None);
        }
    }

    fn windows(w: FakeWindow) -> WindowCalls<FakeWindows> {
        WindowCalls::new(FakeWindows::new().with_app("notes", vec![w]))
            .with_timeout(Duration::from_millis(20))
    }

    fn notes() -> AppId {
        AppId::from("notes")
    }

    #[test]
    fn window_calls_act_on_the_target_apps_window() {
        let c = windows(FakeWindow::default());
        let app = notes();
        for name in [
            WINDOW_MINIMIZE,
            WINDOW_RESTORE,
            WINDOW_FULL_SCREEN,
            WINDOW_EXIT_FULL_SCREEN,
            WINDOW_RAISE,
            APP_HIDE,
            WINDOW_CLOSE,
        ] {
            c.call(name, Some(&app), &none()).unwrap();
        }
        // Raise: the window is already main, so nothing was done for it.
        assert_eq!(
            c.routes().calls(),
            vec![
                "notes Minimize",
                "notes Restore",
                "notes EnterFullScreen",
                "notes ExitFullScreen",
                "notes Hide",
                "notes Close"
            ]
        );
        assert!(matches!(
            c.call(WINDOW_MINIMIZE, None, &none()),
            Err(ActError::Invalid(_))
        ));
    }

    #[test]
    fn a_missing_direct_route_falls_through_and_a_made_action_never_does() {
        let app = notes();
        // No full-screen attribute, minimize not settable: keys may help.
        let c = windows(FakeWindow {
            full_screen: None,
            minimizable: false,
            ..FakeWindow::default()
        });
        for name in [WINDOW_FULL_SCREEN, WINDOW_MINIMIZE] {
            assert!(matches!(
                c.call(name, Some(&app), &none()),
                Err(ActError::Unsupported(_))
            ));
        }
        assert!(c.routes().calls().is_empty());
        // The close was made, a "save changes?" sheet keeps the window.
        let c = windows(FakeWindow {
            asks_to_save: true,
            ..FakeWindow::default()
        });
        let e = c.call(WINDOW_CLOSE, Some(&app), &none()).unwrap_err();
        assert!(matches!(e, ActError::Platform(_)), "{e:?}");
        // A disabled close button, no window: keys would not help either.
        let c = windows(FakeWindow {
            close_button: Some(false),
            ..FakeWindow::default()
        });
        assert!(matches!(
            c.call(WINDOW_CLOSE, Some(&app), &none()),
            Err(ActError::Platform(_))
        ));
        let none_open = WindowCalls::new(FakeWindows::new().with_app("notes", vec![]));
        assert!(matches!(
            none_open.call(WINDOW_MINIMIZE, Some(&app), &none()),
            Err(ActError::NotFound(_))
        ));
        assert!(matches!(
            none_open.call(WINDOW_MINIMIZE, Some(&AppId::from("x")), &none()),
            Err(ActError::NotFound(_))
        ));
    }

    /// Windows plus a menu bar and a keyboard, recorded.
    struct MenuKeys {
        windows: FakeWindows,
        /// Titles in the menu bar, with whether each is enabled.
        menu: Vec<(&'static str, bool)>,
        log: Mutex<Vec<String>>,
    }

    impl WindowRoutes for MenuKeys {
        fn window(
            &self,
            app: &AppId,
            action: WindowAction,
            timeout: Duration,
        ) -> Result<Performed<WindowState>, WindowError> {
            WindowRoutes::window(&self.windows, app, action, timeout)
        }
        fn hide(&self, app: &AppId, timeout: Duration) -> Result<Performed<bool>, WindowError> {
            WindowRoutes::hide(&self.windows, app, timeout)
        }
        fn press_menu_item(&self, app: &AppId, title: &str) -> Result<bool, ActError> {
            match self.menu.iter().find(|(t, _)| *t == title) {
                None => Ok(false),
                Some((_, false)) => Err(ActError::Platform(format!("{title} is disabled"))),
                Some(_) => {
                    self.log.lock().unwrap().push(format!("{app} menu {title}"));
                    Ok(true)
                }
            }
        }
        fn press_shortcut(&self, app: &AppId, chord: &str) -> Result<(), ActError> {
            self.log.lock().unwrap().push(format!("{app} keys {chord}"));
            Ok(())
        }
    }

    fn new_window(
        menu: Vec<(&'static str, bool)>,
    ) -> (WindowCalls<MenuKeys>, Result<(), ActError>) {
        let c = WindowCalls::new(MenuKeys {
            windows: FakeWindows::new(),
            menu,
            log: Mutex::new(Vec::new()),
        });
        let r = c.call(WINDOW_NEW, Some(&notes()), &none());
        (c, r)
    }

    #[test]
    fn new_window_presses_the_menu_item_and_keys_only_without_one() {
        let (c, r) = new_window(vec![("New Note", true), ("New Window", true)]);
        r.unwrap();
        assert_eq!(
            *c.routes().log.lock().unwrap(),
            vec!["notes menu New Window"]
        );
        let (c, r) = new_window(vec![("New Note", true)]);
        r.unwrap();
        assert_eq!(*c.routes().log.lock().unwrap(), vec!["notes keys cmd+n"]);
        // Present but disabled: no window can be made now; the keys are
        // not tried as a way around it.
        let (c, r) = new_window(vec![("New Window", false)]);
        assert!(matches!(r, Err(ActError::Platform(_))));
        assert!(c.routes().log.lock().unwrap().is_empty());
        // Routes with no menu or keys (the fake windows alone): the call
        // does not exist there.
        let plain = WindowCalls::new(FakeWindows::new().with_app("notes", vec![]));
        assert!(matches!(
            plain.call(WINDOW_NEW, Some(&notes()), &none()),
            Err(ActError::Unsupported(_))
        ));
        assert!(matches!(
            plain.call(WINDOW_NEW, None, &none()),
            Err(ActError::Invalid(_))
        ));
    }

    /// A keyboard and a pasteboard counter, in memory: a press of a chord
    /// the "app" handles bumps the count, as an app writing the clipboard
    /// does. No real pasteboard is read.
    struct Clip {
        count: Mutex<i64>,
        /// Whether the app has a selection to copy or cut.
        selection: bool,
        /// Whether the count can be read.
        readable: bool,
        log: Mutex<Vec<String>>,
    }

    impl Clip {
        fn new(selection: bool) -> Self {
            Clip {
                count: Mutex::new(7),
                selection,
                readable: true,
                log: Mutex::new(Vec::new()),
            }
        }
    }

    impl WindowRoutes for Clip {
        fn window(
            &self,
            _: &AppId,
            _: WindowAction,
            _: Duration,
        ) -> Result<Performed<WindowState>, WindowError> {
            unreachable!("no window action here")
        }
        fn hide(&self, _: &AppId, _: Duration) -> Result<Performed<bool>, WindowError> {
            unreachable!("no hide here")
        }
        fn press_shortcut(&self, app: &AppId, chord: &str) -> Result<(), ActError> {
            self.log.lock().unwrap().push(format!("{app} keys {chord}"));
            if self.selection {
                *self.count.lock().unwrap() += 1;
            }
            Ok(())
        }
        fn pasteboard_change_count(&self) -> Result<i64, ActError> {
            if !self.readable {
                return Err(ActError::Unsupported("unreadable".into()));
            }
            Ok(*self.count.lock().unwrap())
        }
    }

    #[test]
    fn copy_and_cut_press_their_chord_and_are_checked_by_the_change_count() {
        let app = notes();
        for (name, chord) in [(CLIPBOARD_COPY, "cmd+c"), (CLIPBOARD_CUT, "cmd+x")] {
            assert!(WindowCalls::<Clip>::handles(name));
            assert_eq!(clipboard_chord(name), Some(chord));
            assert_eq!(call_risk(name), None, "{name}");
            let c = WindowCalls::new(Clip::new(true));
            c.call(name, Some(&app), &none()).unwrap();
            assert_eq!(
                *c.routes().log.lock().unwrap(),
                vec![format!("notes keys {chord}")]
            );
            // Nothing selected: the count stays, the step fails visibly and
            // the chord was pressed once, never again.
            let c = WindowCalls::new(Clip::new(false));
            let e = c.call(name, Some(&app), &none()).unwrap_err();
            assert!(matches!(e, ActError::Platform(_)), "{e:?}");
            assert_eq!(c.routes().log.lock().unwrap().len(), 1);
            // A count that cannot be read: nothing is pressed.
            let c = WindowCalls::new(Clip {
                readable: false,
                ..Clip::new(true)
            });
            assert!(matches!(
                c.call(name, Some(&app), &none()),
                Err(ActError::Unsupported(_))
            ));
            assert!(c.routes().log.lock().unwrap().is_empty());
            // No target app, or an argument: nothing is pressed either.
            assert!(matches!(
                c.call(name, None, &none()),
                Err(ActError::Invalid(_))
            ));
        }
        // The fake windows alone have no pasteboard: nothing read, nothing
        // pressed.
        let plain = WindowCalls::new(FakeWindows::new().with_app("notes", vec![]));
        assert!(matches!(
            plain.call(CLIPBOARD_COPY, Some(&app), &none()),
            Err(ActError::Unsupported(_))
        ));
    }

    #[test]
    fn finder_calls_open_known_folders_and_the_front_document_only_where_supported() {
        let names = [
            (FINDER_OPEN_DOWNLOADS, KnownFolder::Downloads),
            (FINDER_OPEN_DOCUMENTS, KnownFolder::Documents),
            (FINDER_OPEN_DESKTOP, KnownFolder::Desktop),
            (FINDER_OPEN_HOME, KnownFolder::Home),
        ];
        for (name, folder) in names {
            assert_eq!(KnownFolder::of_call(name), Some(folder));
            assert!(SystemCalls::<Fake>::handles(name));
            assert_eq!(call_risk(name), None);
        }
        assert_eq!(KnownFolder::of_call(EMPTY_TRASH), None);
        assert_eq!(call_risk(FINDER_REVEAL_DOCUMENT), None);
        // The fake has no Finder route: the defaults refuse, nothing done.
        let c = calls(0.5, false);
        for name in names
            .iter()
            .map(|(n, _)| *n)
            .chain([FINDER_REVEAL_DOCUMENT])
        {
            assert!(matches!(
                c.call(name, &none()),
                Err(ActError::Unsupported(_))
            ));
            let mut args = none();
            args.insert("path".into(), "/tmp".into());
            assert!(matches!(c.call(name, &args), Err(ActError::Invalid(_))));
        }
        assert!(log(&c).is_empty());
    }

    /// An Automation fake: a status per call, prompts and starts counted.
    #[derive(Default)]
    struct Probe {
        /// Running after this many reads (`None`: already running).
        starts_after: Option<usize>,
        /// The answer while running and not asked.
        stored: i32,
        /// What the user answers at the prompt.
        answer: i32,
        reads: Mutex<usize>,
        prompts: Mutex<usize>,
        started: Mutex<usize>,
    }

    impl AutomationProbe for Probe {
        fn permission(&self, _: &str, ask: bool) -> Result<i32, ActError> {
            let mut reads = self.reads.lock().unwrap();
            *reads += 1;
            let started = *self.started.lock().unwrap() > 0;
            if let Some(n) = self.starts_after {
                if !started || *reads <= n {
                    return Ok(PROC_NOT_FOUND);
                }
            }
            if ask && self.stored == AE_NEEDS_CONSENT {
                *self.prompts.lock().unwrap() += 1;
                return Ok(self.answer);
            }
            Ok(self.stored)
        }
        fn start_hidden(&self, _: &str) -> Result<(), ActError> {
            *self.started.lock().unwrap() += 1;
            Ok(())
        }
    }

    const BUNDLE: &str = "com.apple.systemevents";
    const WAIT: Duration = Duration::from_millis(500);

    #[test]
    fn the_status_read_never_prompts_and_never_starts_the_target() {
        for (stored, want) in [
            (AE_GRANTED, AutomationConsent::Granted),
            (AE_NOT_PERMITTED, AutomationConsent::Denied),
            (AE_NEEDS_CONSENT, AutomationConsent::NotAsked),
        ] {
            let p = Probe {
                stored,
                ..Probe::default()
            };
            assert_eq!(automation_consent(&p, BUNDLE), Ok(want));
            assert_eq!(*p.prompts.lock().unwrap(), 0);
        }
        let off = Probe {
            starts_after: Some(0),
            ..Probe::default()
        };
        assert_eq!(
            automation_consent(&off, BUNDLE),
            Ok(AutomationConsent::NotRunning)
        );
        assert_eq!(*off.started.lock().unwrap(), 0);
        assert!(consent_of_status(-50).is_err());
    }

    #[test]
    fn a_request_starts_the_target_hidden_and_prompts_once() {
        let p = Probe {
            starts_after: Some(2),
            stored: AE_NEEDS_CONSENT,
            answer: AE_GRANTED,
            ..Probe::default()
        };
        assert_eq!(
            request_automation(&p, BUNDLE, WAIT),
            Ok(AutomationConsent::Granted)
        );
        assert_eq!(*p.started.lock().unwrap(), 1);
        assert_eq!(*p.prompts.lock().unwrap(), 1);
        // Already answered: no prompt.
        let denied = Probe {
            stored: AE_NOT_PERMITTED,
            ..Probe::default()
        };
        assert_eq!(
            request_automation(&denied, BUNDLE, WAIT),
            Ok(AutomationConsent::Denied)
        );
        assert_eq!(*denied.prompts.lock().unwrap(), 0);
        // The user says no at the prompt.
        let no = Probe {
            stored: AE_NEEDS_CONSENT,
            answer: AE_NOT_PERMITTED,
            ..Probe::default()
        };
        assert_eq!(
            request_automation(&no, BUNDLE, WAIT),
            Ok(AutomationConsent::Denied)
        );
    }

    #[test]
    fn calls_send_nothing_without_consent_and_never_prompt() {
        let asked_never = Probe {
            stored: AE_NEEDS_CONSENT,
            ..Probe::default()
        };
        assert!(matches!(
            automation_ready(&asked_never, BUNDLE, WAIT),
            Err(ActError::Unsupported(_))
        ));
        assert_eq!(*asked_never.prompts.lock().unwrap(), 0);
        let never_starts = Probe {
            starts_after: Some(usize::MAX),
            stored: AE_GRANTED,
            ..Probe::default()
        };
        assert!(matches!(
            automation_ready(&never_starts, BUNDLE, Duration::from_millis(150)),
            Err(ActError::Platform(_))
        ));
        let ok = Probe {
            stored: AE_GRANTED,
            ..Probe::default()
        };
        assert_eq!(automation_ready(&ok, BUNDLE, WAIT), Ok(()));
    }
}
