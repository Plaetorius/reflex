//! The real screen source, through ScreenCaptureKit (`SCScreenshotManager`,
//! macOS 14 and later). Built only with the `capture` cargo feature, which
//! is off by default and must stay off until the human has granted Screen
//! Recording to Reflex and given the go-ahead. No test calls it.
//!
//! - One still image per call; no stream, no recording.
//! - The cursor is left out.
//! - Pixels stay in memory, are returned to the caller, and are never
//!   written to disk or logged.
//! - It does not check for secure fields: the caller refuses to capture a
//!   window that holds one.

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};

use crate::{Capture, DisplayInfo, Image, OcrError, PixelFormat, PointRect, ScreenSource};

/// Captures through ScreenCaptureKit. Needs Screen Recording permission.
#[derive(Debug, Clone)]
pub struct MacScreenSource {
    timeout: Duration,
}

impl Default for MacScreenSource {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(3),
        }
    }
}

impl MacScreenSource {
    /// A source that waits at most 3 s for each ScreenCaptureKit answer.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same source with another wait limit.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }

    fn content(&self) -> Result<Retained<SCShareableContent>, OcrError> {
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
            let result = unsafe { Retained::retain(content) }.ok_or_else(|| error_text(err));
            let _ = tx.send(result);
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
        rx.recv_timeout(self.timeout)
            .map_err(|_| OcrError::Capture("no answer from ScreenCaptureKit".into()))?
            .map_err(OcrError::Capture)
    }

    fn shareable_displays(&self) -> Result<Vec<(DisplayInfo, Retained<SCDisplay>)>, OcrError> {
        let content = self.content()?;
        let displays = unsafe { content.displays() };
        let mut out = Vec::new();
        for d in displays.iter() {
            let frame = unsafe { d.frame() };
            let filter = filter_for(&d);
            let scale = unsafe { SCShareableContent::infoForFilter(&filter).pointPixelScale() };
            out.push((
                DisplayInfo {
                    id: unsafe { d.displayID() },
                    frame: PointRect::new(
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height,
                    ),
                    scale: f64::from(scale),
                },
                d,
            ));
        }
        Ok(out)
    }

    fn shoot(
        &self,
        display: &SCDisplay,
        info: &DisplayInfo,
        area: PointRect,
    ) -> Result<Capture, OcrError> {
        let filter = filter_for(display);
        let config = unsafe { SCStreamConfiguration::new() };
        let (w, h) = (
            (area.width * info.scale).round().max(1.0) as usize,
            (area.height * info.scale).round().max(1.0) as usize,
        );
        unsafe {
            config.setWidth(w);
            config.setHeight(h);
            config.setShowsCursor(false);
            config.setSourceRect(CGRect::new(
                CGPoint::new(area.x - info.frame.x, area.y - info.frame.y),
                CGSize::new(area.width, area.height),
            ));
        }
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |image: *mut CGImage, err: *mut NSError| {
            let result = if image.is_null() {
                Err(error_text(err))
            } else {
                // Retained here: the image is only borrowed for the call.
                Ok(unsafe { CFRetained::retain(std::ptr::NonNull::new_unchecked(image)) })
            };
            let _ = tx.send(result);
        });
        unsafe {
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &filter,
                &config,
                Some(&block),
            )
        };
        let cg = rx
            .recv_timeout(self.timeout)
            .map_err(|_| OcrError::Capture("no screenshot from ScreenCaptureKit".into()))?
            .map_err(OcrError::Capture)?;
        let image = read_pixels(&cg, info.scale)?;
        Ok(Capture { image, area })
    }
}

fn filter_for(display: &SCDisplay) -> Retained<SCContentFilter> {
    unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::new(),
        )
    }
}

fn error_text(err: *mut NSError) -> String {
    match unsafe { err.as_ref() } {
        Some(e) => e.localizedDescription().to_string(),
        None => "ScreenCaptureKit returned nothing".into(),
    }
}

/// The CGImage's pixels as a BGRA [`Image`], drawn into memory we own.
fn read_pixels(cg: &CGImage, scale: f64) -> Result<Image, OcrError> {
    let (w, h) = (CGImage::width(Some(cg)), CGImage::height(Some(cg)));
    if w == 0 || h == 0 {
        return Err(OcrError::Capture("empty screenshot".into()));
    }
    let mut buf = vec![0u8; w * h * 4];
    let space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| OcrError::Capture("no RGB colour space".into()))?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let ctx = unsafe {
        CGBitmapContextCreate(
            buf.as_mut_ptr() as *mut c_void,
            w,
            h,
            8,
            w * 4,
            Some(&space),
            info,
        )
    }
    .ok_or_else(|| OcrError::Capture("no bitmap context".into()))?;
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64)),
        Some(cg),
    );
    drop(ctx);
    Image::new(w, h, PixelFormat::Bgra, scale, buf)
}

impl ScreenSource for MacScreenSource {
    fn displays(&self) -> Result<Vec<DisplayInfo>, OcrError> {
        Ok(self
            .shareable_displays()?
            .into_iter()
            .map(|(d, _)| d)
            .collect())
    }

    fn capture_display(&self, id: u32) -> Result<Capture, OcrError> {
        let displays = self.shareable_displays()?;
        let (info, display) = displays
            .iter()
            .find(|(d, _)| d.id == id)
            .ok_or_else(|| OcrError::Capture(format!("no display {id}")))?;
        self.shoot(display, info, info.frame)
    }

    fn capture_area(&self, area: PointRect) -> Result<Capture, OcrError> {
        let displays = self.shareable_displays()?;
        let (info, display) = displays
            .iter()
            .find(|(d, _)| d.frame.contains(&area))
            .ok_or_else(|| OcrError::Capture("area is not inside one display".into()))?;
        self.shoot(display, info, area)
    }
}
