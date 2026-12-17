//! Pointer gestures: the mouse button of a click and a point inside an
//! element's frame. A point is always a fraction of the element's frame,
//! read at run time; a screen position is never stored.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// The primary button.
    #[default]
    Left,
    /// The secondary button: opens a context menu.
    Right,
    /// The middle button (the wheel).
    Middle,
}

impl MouseButton {
    /// True for the default (left) button, so it is left out when saved.
    pub fn is_left(&self) -> bool {
        *self == MouseButton::Left
    }
}

/// Steps of a fraction: a fraction is held in ten-thousandths, so an action
/// that carries one stays `Eq` and `Hash`.
const STEPS: u16 = 10_000;

/// A point inside an element's frame, as fractions of its width and height:
/// `(0, 0)` is the top-left corner, `(1, 1)` the bottom-right, `(0.5, 0.5)`
/// the centre. Written as a two-number list, as in `[0.25, 0.5]`.
///
/// Held to four decimals. Only values from 0 to 1 are accepted: a point is
/// never outside the element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FramePoint {
    x: u16,
    y: u16,
}

impl FramePoint {
    /// The centre of the frame.
    pub const CENTRE: FramePoint = FramePoint {
        x: STEPS / 2,
        y: STEPS / 2,
    };

    /// The point at fractions `x` and `y`, rounded to four decimals.
    /// `None` when either is not a finite number from 0 to 1.
    pub fn new(x: f64, y: f64) -> Option<FramePoint> {
        Some(FramePoint {
            x: steps(x)?,
            y: steps(y)?,
        })
    }

    /// The horizontal fraction, 0 to 1.
    pub fn x(&self) -> f64 {
        f64::from(self.x) / f64::from(STEPS)
    }

    /// The vertical fraction, 0 to 1.
    pub fn y(&self) -> f64 {
        f64::from(self.y) / f64::from(STEPS)
    }
}

fn steps(f: f64) -> Option<u16> {
    if !f.is_finite() || !(0.0..=1.0).contains(&f) {
        return None;
    }
    // In range by the check above.
    Some((f * f64::from(STEPS)).round() as u16)
}

impl fmt::Display for FramePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, {}]", self.x(), self.y())
    }
}

impl Serialize for FramePoint {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        [self.x(), self.y()].serialize(s)
    }
}

impl<'de> Deserialize<'de> for FramePoint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let [x, y] = <[f64; 2]>::deserialize(d)?;
        FramePoint::new(x, y).ok_or_else(|| {
            serde::de::Error::custom("a frame point is two fractions from 0 to 1, as [0.5, 0.5]")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_point_round_trips_as_two_fractions() {
        let p = FramePoint::new(0.25, 1.0).unwrap();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, "[0.25,1.0]");
        assert_eq!(serde_json::from_str::<FramePoint>(&json).unwrap(), p);
        assert_eq!(FramePoint::CENTRE.x(), 0.5);
    }

    #[test]
    fn a_frame_point_outside_the_frame_is_refused() {
        for bad in [
            "[1.01,0.5]",
            "[-0.1,0.5]",
            "[0.5]",
            "[0.5,0.5,0.5]",
            "[200,300]",
        ] {
            assert!(serde_json::from_str::<FramePoint>(bad).is_err(), "{bad}");
        }
        assert!(FramePoint::new(f64::NAN, 0.5).is_none());
        assert!(FramePoint::new(0.5, f64::INFINITY).is_none());
    }
}
