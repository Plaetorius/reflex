//! Image pixels to global screen points, copied in behaviour from
//! Freefall's calibration (docs/CAPABILITIES.md, "Calibration"):
//!
//! `gx = area.x + (px + 0.5) * area.width / image_width`, and the same for
//! y. The result is in points, never backing pixels, in Quartz global
//! coordinates: origin at the main display's top-left, y down, so a display
//! left of or above the main one has a negative origin. The image may be a
//! Retina capture (2 pixels per point), a downscaled one, or a window
//! region: only the image size and the area it shows matter.

use crate::PixelRect;

/// A rectangle in global screen points (Quartz: top-left origin, y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointRect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl PointRect {
    /// A rectangle from its top-left corner and size.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether `other` lies entirely inside this rectangle.
    pub fn contains(&self, other: &PointRect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.x + other.width <= self.x + self.width
            && other.y + other.height <= self.y + self.height
    }
}

/// The global point at the centre of image pixel (`px`, `py`), for an image
/// of `image_w` x `image_h` pixels that shows `area` of the screen.
pub fn pixel_to_screen(
    px: f64,
    py: f64,
    image_w: usize,
    image_h: usize,
    area: &PointRect,
) -> (f64, f64) {
    (
        area.x + (px + 0.5) * area.width / image_w as f64,
        area.y + (py + 0.5) * area.height / image_h as f64,
    )
}

/// A pixel box in global points. Box edges are continuous coordinates (a
/// box from pixel 10 to 20 covers pixels 10..=19), so the edges map without
/// the half-pixel shift and the box's centre lands where
/// [`pixel_to_screen`] puts its centre pixel.
pub fn rect_to_screen(
    rect: &PixelRect,
    image_w: usize,
    image_h: usize,
    area: &PointRect,
) -> PointRect {
    let sx = area.width / image_w as f64;
    let sy = area.height / image_h as f64;
    PointRect::new(
        area.x + rect.x * sx,
        area.y + rect.y * sy,
        rect.width * sx,
        rect.height * sy,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn retina_display_halves_pixels() {
        // Main display 1512x982 pt, captured at scale 2: 3024x1964 px.
        let area = PointRect::new(0.0, 0.0, 1512.0, 982.0);
        let (x, y) = pixel_to_screen(0.0, 0.0, 3024, 1964, &area);
        assert!(close(x, 0.25) && close(y, 0.25));
        let (x, y) = pixel_to_screen(2000.0, 1000.0, 3024, 1964, &area);
        assert!(close(x, 1000.25) && close(y, 500.25));
        let (x, y) = pixel_to_screen(3023.0, 1963.0, 3024, 1964, &area);
        assert!(close(x, 1511.75) && close(y, 981.75));
    }

    #[test]
    fn second_display_with_negative_origin() {
        // A 1920x1080 pt display at scale 1, left of and above the main one.
        let area = PointRect::new(-1920.0, -200.0, 1920.0, 1080.0);
        let (x, y) = pixel_to_screen(0.0, 0.0, 1920, 1080, &area);
        assert!(close(x, -1919.5) && close(y, -199.5));
        let (x, y) = pixel_to_screen(1919.0, 1079.0, 1920, 1080, &area);
        assert!(close(x, -0.5) && close(y, 879.5));
        let r = rect_to_screen(&PixelRect::new(100.0, 50.0, 40.0, 20.0), 1920, 1080, &area);
        assert_eq!(r, PointRect::new(-1820.0, -150.0, 40.0, 20.0));
    }

    #[test]
    fn downscaled_capture_scales_up() {
        // 3024x1964 px Retina display downscaled to a long edge of 1280:
        // 1280x831 px for 1512x982 pt.
        let area = PointRect::new(0.0, 0.0, 1512.0, 982.0);
        let (x, y) = pixel_to_screen(640.0, 415.0, 1280, 831, &area);
        assert!(close(x, 640.5 * 1512.0 / 1280.0));
        assert!(close(y, 415.5 * 982.0 / 831.0));
        let r = rect_to_screen(&PixelRect::new(0.0, 0.0, 1280.0, 831.0), 1280, 831, &area);
        assert!(close(r.width, 1512.0) && close(r.height, 982.0));
    }

    #[test]
    fn window_region_on_a_retina_display() {
        // A window at (300, 120) pt, 800x600 pt, captured at scale 2.
        let area = PointRect::new(300.0, 120.0, 800.0, 600.0);
        let r = rect_to_screen(
            &PixelRect::new(200.0, 100.0, 120.0, 40.0),
            1600,
            1200,
            &area,
        );
        assert_eq!(r, PointRect::new(400.0, 170.0, 60.0, 20.0));
    }

    #[test]
    fn box_centre_matches_centre_pixel() {
        let area = PointRect::new(-1440.0, 30.0, 1440.0, 900.0);
        // Pixels 10..=19 by 4..=7 of a 2880x1800 image.
        let r = rect_to_screen(&PixelRect::new(10.0, 4.0, 10.0, 4.0), 2880, 1800, &area);
        let (cx, cy) = pixel_to_screen(14.5, 5.5, 2880, 1800, &area);
        assert!(close(r.x + r.width / 2.0, cx));
        assert!(close(r.y + r.height / 2.0, cy));
    }
}
