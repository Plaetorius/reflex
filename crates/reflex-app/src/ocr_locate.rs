//! Text on screen as the last resort of a locate request (`ocr_locate`,
//! off by default): when the accessibility tree of the front window holds
//! nothing that fits the description, the window is captured once, its
//! text is recognised on this machine ([`reflex_ocr`], Apple Vision), and
//! the best text match is drawn round.
//!
//! Rules, all kept here or by the one caller in the session:
//!
//! - Only when `ocr_locate` is on, only at the keyboard (never for a socket
//!   request), only live (a dry run reads nothing), only after the
//!   accessibility search found nothing.
//! - Never for a window that shows a secure (password) field, nor for one
//!   whose tree was read only in part (a secure field may be in the part
//!   not read). The tree is read again right after the capture: when that
//!   read is partial in the window or shows a secure field anywhere, the
//!   image is dropped unread.
//! - The capture is one still image of the front window (clipped to the
//!   display it is on), kept in memory, dropped right after recognition.
//!   Neither the image nor the recognised text is sent, logged or stored:
//!   the overlay's label is the user's own words.
//! - Without the Screen Recording permission nothing is captured and the
//!   user is told so plainly.
//! - The real screen source exists only in a build with the `ocr` cargo
//!   feature ([`AVAILABLE`]); tests use [`reflex_ocr::FakeScreenSource`]
//!   and a fake [`TextFinder`].

use std::sync::{Arc, Mutex};

use reflex_ax::Frame;
use reflex_ocr::{Capture, OcrError, PointRect, ScreenSource, TextMatch};
use reflex_types::{AxNode, AxTree};

/// True when this build can capture the screen (the `ocr` cargo feature,
/// on macOS): only then is `ocr_locate` offered.
pub const AVAILABLE: bool = cfg!(all(feature = "ocr", target_os = "macos"));

/// Recognises text in a capture and finds the description in it.
pub trait TextFinder: Send + Sync {
    /// Loads the recogniser so the first real request is not slow (Vision
    /// loads its models on first use). Reads no screen.
    fn warm(&self);

    /// The description `words` among the text of `capture`, boxes in
    /// global points.
    fn find(&self, capture: &Capture, words: &[String]) -> Result<TextMatch<PointRect>, OcrError>;
}

/// Apple Vision on this machine ([`reflex_ocr::locate_in_capture`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct VisionText;

impl TextFinder for VisionText {
    fn warm(&self) {
        // A small blank image: no screen is read.
        let (w, h) = (64, 32);
        if let Ok(img) = reflex_ocr::Image::new(
            w,
            h,
            reflex_ocr::PixelFormat::Rgba,
            1.0,
            vec![255; w * h * 4],
        ) {
            let _ = reflex_ocr::recognize(&img, &reflex_ocr::RecognizeOptions::default());
        }
    }

    fn find(&self, capture: &Capture, words: &[String]) -> Result<TextMatch<PointRect>, OcrError> {
        reflex_ocr::locate_in_capture(capture, words, &reflex_ocr::RecognizeOptions::default())
    }
}

/// A screen source the session can hold.
pub type SharedScreen = Arc<Mutex<dyn ScreenSource + Send>>;

/// Whether this process may capture the screen (Screen Recording).
pub type Permitted = Arc<dyn Fn() -> bool + Send + Sync>;

/// What the session needs to read text on screen.
#[derive(Clone)]
pub struct OcrParts {
    /// Captures the front window. `None`: this build cannot capture, so
    /// the fallback never runs.
    pub screen: Option<SharedScreen>,
    /// Recognises and finds text.
    pub text: Arc<dyn TextFinder>,
    /// Asks for the Screen Recording permission's state (never prompts).
    pub permitted: Permitted,
}

impl Default for OcrParts {
    fn default() -> Self {
        OcrParts {
            screen: None,
            text: Arc::new(VisionText),
            permitted: Arc::new(|| false),
        }
    }
}

impl OcrParts {
    /// This Mac's screen through ScreenCaptureKit, in a build with the
    /// `ocr` feature; otherwise no screen (the fallback never runs).
    pub fn system() -> Self {
        #[cfg(all(feature = "ocr", target_os = "macos"))]
        {
            OcrParts {
                screen: Some(Arc::new(Mutex::new(reflex_ocr::MacScreenSource::new()))),
                text: Arc::new(VisionText),
                permitted: Arc::new(mac::screen_recording_granted),
            }
        }
        #[cfg(not(all(feature = "ocr", target_os = "macos")))]
        {
            OcrParts::default()
        }
    }

    /// Warms the recogniser on another thread, once per call; nothing
    /// happens when there is no screen to read.
    pub fn warm_in_background(&self) {
        if self.screen.is_none() {
            return;
        }
        let text = self.text.clone();
        let _ = std::thread::Builder::new()
            .name("reflex-ocr-warm".into())
            .spawn(move || text.warm());
    }
}

#[cfg(all(feature = "ocr", target_os = "macos"))]
mod mac {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }

    /// True when Screen Recording is granted. Never shows a prompt.
    pub fn screen_recording_granted() -> bool {
        // SAFETY: no arguments; it only reads the permission's state.
        unsafe { CGPreflightScreenCaptureAccess() }
    }
}

/// The outcome of [`look`].
#[derive(Debug, Clone, PartialEq)]
pub enum Looked {
    /// One clear place, in global points.
    Found(Frame),
    /// The text is in several places with no clear lead.
    Several(usize),
    /// No text on screen fits.
    NotFound,
    /// Screen Recording is not granted: nothing was captured.
    NoPermission,
    /// This build cannot capture the screen.
    Unavailable,
    /// The read right after the capture was partial or showed a secure
    /// field: the image was dropped unread.
    Unsafe,
    /// The capture or the recognition failed.
    Failed,
}

/// Captures `window` (clipped to the display it is on, when `displays`
/// are known), asks `still_safe` (a fresh read of the app) before anything
/// is recognised, finds `words` in its text and drops the capture.
pub fn look(
    parts: &OcrParts,
    window: Frame,
    displays: &[Frame],
    words: &[String],
    still_safe: &mut dyn FnMut() -> bool,
) -> Looked {
    let Some(screen) = &parts.screen else {
        return Looked::Unavailable;
    };
    if !(parts.permitted)() {
        return Looked::NoPermission;
    }
    let Some(area) = capture_area(window, displays) else {
        return Looked::Failed;
    };
    let capture = {
        let Ok(screen) = screen.lock() else {
            return Looked::Failed;
        };
        screen.capture_area(area)
    };
    let found = match capture {
        Ok(capture) => {
            if !still_safe() {
                drop(capture);
                return Looked::Unsafe;
            }
            let found = parts.text.find(&capture, words);
            drop(capture);
            found
        }
        Err(_) => return Looked::Failed,
    };
    match found {
        Ok(TextMatch::Found { bbox, .. }) => Looked::Found(Frame {
            x: bbox.x,
            y: bbox.y,
            w: bbox.width,
            h: bbox.height,
        }),
        Ok(TextMatch::Ambiguous { candidates }) => Looked::Several(candidates.len()),
        Ok(TextMatch::NotFound) => Looked::NotFound,
        Err(_) => Looked::Failed,
    }
}

/// The part of `window` on the display it is mostly on, in global points
/// (a capture must lie inside one display). `None` when nothing of it is
/// on a display.
pub fn capture_area(window: Frame, displays: &[Frame]) -> Option<PointRect> {
    let part = match crate::locate::display_of(window, displays) {
        Some(d) => {
            let x = window.x.max(d.x);
            let y = window.y.max(d.y);
            let r = (window.x + window.w).min(d.x + d.w);
            let b = (window.y + window.h).min(d.y + d.h);
            Frame {
                x,
                y,
                w: r - x,
                h: b - y,
            }
        }
        None if displays.is_empty() => window,
        None => return None,
    };
    (part.w > 0.0 && part.h > 0.0).then(|| PointRect::new(part.x, part.y, part.w, part.h))
}

/// The path of the front window in `tree` (its first window child).
pub fn front_window(tree: &AxTree) -> Option<usize> {
    tree.root.children.iter().position(|c| {
        c.role
            .trim_start_matches("AX")
            .eq_ignore_ascii_case("Window")
    })
}

/// True when the screen must not be captured for `tree`: it shows a secure
/// (password) field anywhere, or its front window may have been read only
/// in part ([`AxTree::cut_inside`]), or it has no window.
pub fn unsafe_to_capture(tree: &AxTree) -> bool {
    fn any(node: &AxNode) -> bool {
        crate::locate::is_secure(node) || node.children.iter().any(any)
    }
    match front_window(tree) {
        Some(index) => tree.cut_inside(&[index]) || any(&tree.root),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Frame = Frame {
        x: 0.0,
        y: 0.0,
        w: 1440.0,
        h: 900.0,
    };
    const LEFT: Frame = Frame {
        x: -1920.0,
        y: -180.0,
        w: 1920.0,
        h: 1080.0,
    };

    #[test]
    fn a_window_is_captured_on_the_display_it_is_mostly_on() {
        let window = Frame {
            x: -600.0,
            y: 100.0,
            w: 800.0,
            h: 500.0,
        };
        let a = capture_area(window, &[MAIN, LEFT]).unwrap();
        assert_eq!((a.x, a.y, a.width, a.height), (-600.0, 100.0, 600.0, 500.0));
        let off = Frame {
            x: 5000.0,
            ..window
        };
        assert_eq!(capture_area(off, &[MAIN, LEFT]), None);
        let a = capture_area(window, &[]).unwrap();
        assert_eq!(a.width, 800.0, "displays unknown: the whole window");
    }
}
