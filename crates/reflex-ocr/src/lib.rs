//! On-device text locator: the fallback for "draw around …" when the
//! element has no accessibility node (a canvas, an image, some web content).
//!
//! The flow a caller runs:
//!
//! 1. Get an [`Image`] of one display or one window region from a
//!    [`ScreenSource`] (a [`Capture`] also says which screen area, in global
//!    points, the image shows). The real source, `MacScreenSource`, sits
//!    behind the `capture` cargo feature, which is off: see the README.
//! 2. [`recognize`] the text in it with Apple's Vision framework
//!    (`VNRecognizeTextRequest`, English and French, accurate or fast).
//!    Everything runs on this machine: no network, no model download.
//! 3. [`find_text`] the description words among the recognised lines:
//!    [`TextMatch::Found`], [`TextMatch::Ambiguous`] (at most
//!    [`MAX_CANDIDATES`]) or [`TextMatch::NotFound`].
//! 4. Map the pixel box to global screen points with [`rect_to_screen`]
//!    (Freefall's calibration, see [`pixel_to_screen`]), or do 2 to 4 at
//!    once with [`locate_in_capture`].
//!
//! Never: captured pixels are never written to disk or logged ([`Image`]'s
//! `Debug` leaves them out), and nothing is stored. Recognised text is
//! returned to the caller only.

mod find;
mod map;
mod source;

#[cfg(target_os = "macos")]
mod vision;

#[cfg(all(target_os = "macos", feature = "capture"))]
mod capture;

pub use find::{find_text, Candidate, TextMatch, MAX_CANDIDATES};
pub use map::{pixel_to_screen, rect_to_screen, PointRect};
pub use source::{Capture, DisplayInfo, FakeScreenSource, ScreenSource};

#[cfg(all(target_os = "macos", feature = "capture"))]
pub use capture::MacScreenSource;

use std::fmt;

/// Errors of this crate.
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    /// The image buffer does not match its size and format.
    #[error("invalid image: {0}")]
    InvalidImage(String),
    /// Text recognition is not available here (not macOS, or Vision has no
    /// text recognition).
    #[error("text recognition is unavailable: {0}")]
    Unavailable(String),
    /// Vision returned an error.
    #[error("vision failed: {0}")]
    Vision(String),
    /// A screen source could not capture.
    #[error("capture failed: {0}")]
    Capture(String),
}

/// Byte order of the pixels of an [`Image`]. Alpha is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Bytes R, G, B, A.
    Rgba,
    /// Bytes B, G, R, A (the usual screen capture layout).
    Bgra,
}

/// An in-memory 8-bit, 4-channel image. Its pixels are never printed: the
/// `Debug` output shows the size only.
#[derive(Clone)]
pub struct Image {
    width: usize,
    height: usize,
    bytes_per_row: usize,
    format: PixelFormat,
    scale: f64,
    pixels: Vec<u8>,
}

impl Image {
    /// An image with tightly packed rows (`bytes_per_row = width * 4`).
    /// `scale` is image pixels per screen point (2 on Retina, less for a
    /// downscaled capture); it is informational, [`pixel_to_screen`] uses
    /// the capture's area instead.
    pub fn new(
        width: usize,
        height: usize,
        format: PixelFormat,
        scale: f64,
        pixels: Vec<u8>,
    ) -> Result<Self, OcrError> {
        Self::with_stride(width, height, width * 4, format, scale, pixels)
    }

    /// An image whose rows are `bytes_per_row` bytes apart (padded rows, as
    /// a capture often has).
    pub fn with_stride(
        width: usize,
        height: usize,
        bytes_per_row: usize,
        format: PixelFormat,
        scale: f64,
        pixels: Vec<u8>,
    ) -> Result<Self, OcrError> {
        if width == 0 || height == 0 {
            return Err(OcrError::InvalidImage("empty image".into()));
        }
        if bytes_per_row < width * 4 {
            return Err(OcrError::InvalidImage(
                "bytes_per_row is shorter than a row".into(),
            ));
        }
        let need = bytes_per_row * (height - 1) + width * 4;
        if pixels.len() < need {
            return Err(OcrError::InvalidImage(format!(
                "buffer has {} bytes, {width}x{height} needs {need}",
                pixels.len()
            )));
        }
        if !(scale.is_finite() && scale > 0.0) {
            return Err(OcrError::InvalidImage("scale must be positive".into()));
        }
        Ok(Self {
            width,
            height,
            bytes_per_row,
            format,
            scale,
            pixels,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Bytes from one row to the next.
    pub fn bytes_per_row(&self) -> usize {
        self.bytes_per_row
    }

    /// Byte order of the pixels.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Image pixels per screen point.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The raw pixel bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The part of the image inside `rect` (clamped to the image), as a new
    /// tightly packed image. `None` when nothing is left.
    pub fn crop(&self, rect: PixelRect) -> Option<Image> {
        let x0 = rect.x.max(0.0).floor() as usize;
        let y0 = rect.y.max(0.0).floor() as usize;
        let x1 = (rect.right().min(self.width as f64)).ceil().max(0.0) as usize;
        let y1 = (rect.bottom().min(self.height as f64)).ceil().max(0.0) as usize;
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut out = Vec::with_capacity(w * h * 4);
        for row in y0..y1 {
            let start = row * self.bytes_per_row + x0 * 4;
            out.extend_from_slice(&self.pixels[start..start + w * 4]);
        }
        Image::new(w, h, self.format, self.scale, out).ok()
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("scale", &self.scale)
            .finish_non_exhaustive()
    }
}

/// A rectangle in image pixels, origin at the image's top-left, y down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelRect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl PixelRect {
    /// A rectangle from its top-left corner and size.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge.
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    /// Bottom edge.
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// The smallest rectangle holding both.
    pub fn union(&self, other: &PixelRect) -> PixelRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        PixelRect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

/// One whitespace-separated word of a [`TextLine`], with its own box.
#[derive(Debug, Clone, PartialEq)]
pub struct TextWord {
    /// The word as recognised.
    pub text: String,
    /// Its box in image pixels (Vision's boxes are meant for display, not
    /// an exact fit).
    pub bbox: PixelRect,
}

/// One line of recognised text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// The text, Vision's top candidate.
    pub text: String,
    /// The line's box in image pixels, top-left origin.
    pub bbox: PixelRect,
    /// Vision's confidence, 0 to 1.
    pub confidence: f32,
    /// The words with their own boxes; empty when word boxes were not asked
    /// for ([`RecognizeOptions::word_boxes`]).
    pub words: Vec<TextWord>,
}

/// Vision's recognition level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Slower, better on small or stylised text. The default.
    Accurate,
    /// Faster, line by line, weaker on small text and accents.
    Fast,
}

/// Options for [`recognize`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecognizeOptions {
    /// Recognition level.
    pub level: Level,
    /// BCP 47 languages, in priority order. Default `en-US`, `fr-FR`.
    pub languages: Vec<String>,
    /// Vision's language correction. Default on.
    pub language_correction: bool,
    /// Lines below this confidence are dropped. Default 0.3.
    pub min_confidence: f32,
    /// Ask Vision for each word's box too, so a match inside a long line
    /// gets a tight box. Default on.
    pub word_boxes: bool,
}

impl Default for RecognizeOptions {
    fn default() -> Self {
        Self {
            level: Level::Accurate,
            languages: vec!["en-US".into(), "fr-FR".into()],
            language_correction: true,
            min_confidence: 0.3,
            word_boxes: true,
        }
    }
}

impl RecognizeOptions {
    /// The default options with the fast level.
    pub fn fast() -> Self {
        Self {
            level: Level::Fast,
            ..Self::default()
        }
    }
}

/// Whether Vision text recognition can run here: on macOS with a Vision
/// that supports English. Tests use it to skip, not fail, elsewhere.
pub fn is_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        vision::is_available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// The text lines in `image`, in Vision's order (top to bottom, roughly),
/// with boxes in image pixels, top-left origin. Runs on this machine only.
pub fn recognize(image: &Image, opts: &RecognizeOptions) -> Result<Vec<TextLine>, OcrError> {
    #[cfg(target_os = "macos")]
    {
        vision::recognize(image, opts)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (image, opts);
        Err(OcrError::Unavailable("Vision needs macOS".into()))
    }
}

/// [`recognize`] the capture, [`find_text`] the words, and map the result
/// to global screen points.
pub fn locate_in_capture(
    capture: &Capture,
    description_words: &[String],
    opts: &RecognizeOptions,
) -> Result<TextMatch<PointRect>, OcrError> {
    let lines = recognize(&capture.image, opts)?;
    let (w, h) = (capture.image.width(), capture.image.height());
    let area = capture.area;
    Ok(find_text(&lines, description_words).map(|r| rect_to_screen(&r, w, h, &area)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_checks_its_buffer() {
        assert!(Image::new(2, 2, PixelFormat::Rgba, 1.0, vec![0; 16]).is_ok());
        assert!(Image::new(2, 2, PixelFormat::Rgba, 1.0, vec![0; 15]).is_err());
        assert!(Image::new(0, 2, PixelFormat::Rgba, 1.0, vec![]).is_err());
        assert!(Image::with_stride(2, 2, 7, PixelFormat::Bgra, 1.0, vec![0; 16]).is_err());
        assert!(Image::with_stride(2, 2, 12, PixelFormat::Bgra, 1.0, vec![0; 20]).is_ok());
        assert!(Image::new(1, 1, PixelFormat::Rgba, 0.0, vec![0; 4]).is_err());
    }

    #[test]
    fn debug_never_prints_pixels() {
        let img = Image::new(1, 1, PixelFormat::Rgba, 2.0, vec![7, 8, 9, 10]).unwrap();
        let s = format!("{img:?}");
        assert!(s.contains("width: 1"));
        assert!(!s.contains("pixels"));
        assert!(!s.contains('7'));
    }

    #[test]
    fn crop_takes_the_right_rows() {
        // 3x2 image whose red byte is the pixel index.
        let px: Vec<u8> = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let img = Image::new(3, 2, PixelFormat::Rgba, 1.0, px).unwrap();
        let c = img.crop(PixelRect::new(1.0, 1.0, 5.0, 5.0)).unwrap();
        assert_eq!((c.width(), c.height()), (2, 1));
        assert_eq!(c.pixels()[0], 4);
        assert_eq!(c.pixels()[4], 5);
        assert!(img.crop(PixelRect::new(5.0, 0.0, 1.0, 1.0)).is_none());
    }
}
