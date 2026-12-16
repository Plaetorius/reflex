//! Where images come from. [`ScreenSource`] captures one display or one
//! region (a window's frame) of the screen. Only [`FakeScreenSource`] is
//! built by default; the real `MacScreenSource` needs the `capture` cargo
//! feature, which stays off until the human has granted Screen Recording
//! and given the go-ahead.
//!
//! Rules for every implementation and caller:
//!
//! - Captured pixels are never written to disk or logged ([`Image`]'s
//!   `Debug` leaves them out) and are dropped after recognition.
//! - The caller refuses to capture a window that holds a secure (password)
//!   field; a source never decides that on its own.

use std::cell::Cell;

use crate::{Image, OcrError, PixelRect, PointRect};

/// A display, in global points (Quartz: origin at the main display's
/// top-left, y down; may be negative).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    /// The display's id (`CGDirectDisplayID` on macOS).
    pub id: u32,
    /// Its frame in global points.
    pub frame: PointRect,
    /// Backing pixels per point (2 on Retina).
    pub scale: f64,
}

/// An image and the screen area it shows.
#[derive(Debug, Clone)]
pub struct Capture {
    /// The pixels.
    pub image: Image,
    /// The area of the screen the image shows, in global points.
    pub area: PointRect,
}

/// Captures images of the screen.
pub trait ScreenSource {
    /// The displays, main display first.
    fn displays(&self) -> Result<Vec<DisplayInfo>, OcrError>;

    /// The whole of one display.
    fn capture_display(&self, id: u32) -> Result<Capture, OcrError>;

    /// One area in global points, such as a window's frame. The area must
    /// lie inside one display.
    fn capture_area(&self, area: PointRect) -> Result<Capture, OcrError>;
}

/// A screen made of given images, for tests. Never touches the real screen.
#[derive(Debug, Default)]
pub struct FakeScreenSource {
    screens: Vec<(DisplayInfo, Image)>,
    captures: Cell<usize>,
}

impl FakeScreenSource {
    /// An empty screen.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a display showing `image` (which should be the display's size
    /// times its scale, or a downscaled copy).
    pub fn with_display(mut self, display: DisplayInfo, image: Image) -> Self {
        self.screens.push((display, image));
        self
    }

    /// How many captures were taken.
    pub fn capture_count(&self) -> usize {
        self.captures.get()
    }
}

impl ScreenSource for FakeScreenSource {
    fn displays(&self) -> Result<Vec<DisplayInfo>, OcrError> {
        Ok(self.screens.iter().map(|(d, _)| *d).collect())
    }

    fn capture_display(&self, id: u32) -> Result<Capture, OcrError> {
        let (d, img) = self
            .screens
            .iter()
            .find(|(d, _)| d.id == id)
            .ok_or_else(|| OcrError::Capture(format!("no display {id}")))?;
        self.captures.set(self.captures.get() + 1);
        Ok(Capture {
            image: img.clone(),
            area: d.frame,
        })
    }

    fn capture_area(&self, area: PointRect) -> Result<Capture, OcrError> {
        let (d, img) = self
            .screens
            .iter()
            .find(|(d, _)| d.frame.contains(&area))
            .ok_or_else(|| OcrError::Capture("area is not inside one display".into()))?;
        let sx = img.width() as f64 / d.frame.width;
        let sy = img.height() as f64 / d.frame.height;
        let px = PixelRect::new(
            ((area.x - d.frame.x) * sx).round(),
            ((area.y - d.frame.y) * sy).round(),
            (area.width * sx).round(),
            (area.height * sy).round(),
        );
        let image = img
            .crop(px)
            .ok_or_else(|| OcrError::Capture("empty area".into()))?;
        self.captures.set(self.captures.get() + 1);
        Ok(Capture { image, area })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PixelFormat;

    fn display(id: u32, frame: PointRect, scale: f64) -> (DisplayInfo, Image) {
        let (w, h) = (
            (frame.width * scale) as usize,
            (frame.height * scale) as usize,
        );
        let img = Image::new(w, h, PixelFormat::Bgra, scale, vec![0; w * h * 4]).unwrap();
        (DisplayInfo { id, frame, scale }, img)
    }

    #[test]
    fn fake_captures_a_display_and_an_area() {
        let (d1, i1) = display(1, PointRect::new(0.0, 0.0, 100.0, 50.0), 2.0);
        let (d2, i2) = display(2, PointRect::new(-80.0, -10.0, 80.0, 40.0), 1.0);
        let src = FakeScreenSource::new()
            .with_display(d1, i1)
            .with_display(d2, i2);
        assert_eq!(src.displays().unwrap().len(), 2);

        let c = src.capture_display(1).unwrap();
        assert_eq!((c.image.width(), c.image.height()), (200, 100));

        let c = src
            .capture_area(PointRect::new(10.0, 5.0, 30.0, 20.0))
            .unwrap();
        assert_eq!((c.image.width(), c.image.height()), (60, 40));
        assert_eq!(c.area, PointRect::new(10.0, 5.0, 30.0, 20.0));

        let c = src
            .capture_area(PointRect::new(-70.0, 0.0, 20.0, 10.0))
            .unwrap();
        assert_eq!((c.image.width(), c.image.height()), (20, 10));

        assert!(src.capture_display(9).is_err());
        assert!(src
            .capture_area(PointRect::new(90.0, 0.0, 30.0, 10.0))
            .is_err());
        assert_eq!(src.capture_count(), 3);
    }
}
