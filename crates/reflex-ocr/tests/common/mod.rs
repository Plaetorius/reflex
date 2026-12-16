//! Test images drawn in memory with CoreGraphics and CoreText. They are
//! never the screen, and never written to disk.

#![allow(dead_code)]

use std::ffi::c_void;

use objc2_core_foundation::{CFAttributedString, CFBoolean, CFDictionary, CFString, CFType};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_core_text::{
    kCTFontAttributeName, kCTForegroundColorFromContextAttributeName, CTFont, CTLine,
};
use reflex_ocr::{Image, PixelFormat, PixelRect};

/// One piece of text to draw.
pub struct Text<'a> {
    pub text: &'a str,
    pub font: &'a str,
    /// Font size in pixels.
    pub size: f64,
    /// Left edge, pixels.
    pub x: f64,
    /// Top of the line box (ascent top), pixels from the image top.
    pub top: f64,
}

/// Colours of a test image, 0 to 1 RGB.
#[derive(Clone, Copy)]
pub struct Theme {
    pub background: (f64, f64, f64),
    pub ink: (f64, f64, f64),
}

pub const LIGHT: Theme = Theme {
    background: (1.0, 1.0, 1.0),
    ink: (0.1, 0.1, 0.1),
};

pub const DARK: Theme = Theme {
    background: (0.12, 0.12, 0.14),
    ink: (0.92, 0.92, 0.92),
};

/// Draws `texts` into a `width` x `height` BGRA image and returns it with
/// each text's typographic box (ascent to descent, advance width) in
/// pixels, top-left origin.
pub fn render(
    width: usize,
    height: usize,
    scale: f64,
    theme: Theme,
    texts: &[Text],
) -> (Image, Vec<PixelRect>) {
    let bpr = width * 4;
    let mut buf = vec![0u8; bpr * height];
    let space = CGColorSpace::new_device_rgb().unwrap();
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let ctx = unsafe {
        CGBitmapContextCreate(
            buf.as_mut_ptr() as *mut c_void,
            width,
            height,
            8,
            bpr,
            Some(&space),
            info,
        )
    }
    .expect("bitmap context");
    let (r, g, b) = theme.background;
    CGContext::set_rgb_fill_color(Some(&ctx), r, g, b, 1.0);
    CGContext::fill_rect(
        Some(&ctx),
        CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width as f64, height as f64),
        ),
    );
    let (r, g, b) = theme.ink;
    CGContext::set_rgb_fill_color(Some(&ctx), r, g, b, 1.0);

    let mut boxes = Vec::new();
    for t in texts {
        let font =
            unsafe { CTFont::with_name(&CFString::from_str(t.font), t.size, std::ptr::null()) };
        let keys: [&CFString; 2] = unsafe {
            [
                kCTFontAttributeName,
                kCTForegroundColorFromContextAttributeName,
            ]
        };
        let values: [&CFType; 2] = [&font, CFBoolean::new(true)];
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        let string = CFString::from_str(t.text);
        let attributed =
            unsafe { CFAttributedString::new(None, Some(&string), Some(attrs.as_opaque())) }
                .expect("attributed string");
        let line = unsafe { CTLine::with_attributed_string(&attributed) };
        let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
        let advance = unsafe { line.typographic_bounds(&mut ascent, &mut descent, &mut leading) };
        // CoreGraphics has its origin at the bottom-left.
        let baseline = height as f64 - t.top - ascent;
        CGContext::set_text_position(Some(&ctx), t.x, baseline);
        unsafe { line.draw(&ctx) };
        boxes.push(PixelRect::new(t.x, t.top, advance, ascent + descent));
    }
    drop(ctx);
    let image = Image::new(width, height, PixelFormat::Bgra, scale, buf).unwrap();
    (image, boxes)
}

/// The same pixels as RGBA.
pub fn to_rgba(image: &Image) -> Image {
    let mut px = image.pixels().to_vec();
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Image::new(
        image.width(),
        image.height(),
        PixelFormat::Rgba,
        image.scale(),
        px,
    )
    .unwrap()
}

/// Whether `got` covers `want` within `tol` pixels on every edge.
pub fn near(got: &PixelRect, want: &PixelRect, tol: f64) -> bool {
    (got.x - want.x).abs() <= tol
        && (got.y - want.y).abs() <= tol
        && (got.right() - want.right()).abs() <= tol
        && (got.bottom() - want.bottom()).abs() <= tol
}

/// Skips the calling test, with a message, when Vision cannot run here.
#[macro_export]
macro_rules! require_vision {
    () => {
        if !reflex_ocr::is_available() {
            eprintln!(
                "SKIPPED: Apple Vision text recognition is not available here \
                 (needs macOS with VNRecognizeTextRequest); this test did not run."
            );
            return;
        }
    };
}
