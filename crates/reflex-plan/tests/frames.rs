//! Tests frame change detection, capture permission, and fingerprints.
use reflex_plan::{fingerprint, ChangeGate, DEFAULT_MAX_SIDE};
use reflex_types::{AppId, AxError, Frame, FrameSource};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

struct Source {
    frames: Mutex<VecDeque<Result<Frame, AxError>>>,
    allowed: bool,
    sides: Arc<Mutex<Vec<u32>>>,
}
impl FrameSource for Source {
    fn permitted(&self) -> bool {
        self.allowed
    }
    fn capture(&self, _: Option<&AppId>, side: u32) -> Result<Frame, AxError> {
        self.sides.lock().unwrap().push(side);
        self.frames
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(AxError::Platform("empty".into())))
    }
}
fn frame(byte: u8, ts: u64) -> Frame {
    Frame {
        captured_unix_ms: ts,
        width: 1,
        height: 1,
        data: vec![byte],
        format: "png".into(),
    }
}
fn source(frames: Vec<Result<Frame, AxError>>, allowed: bool) -> (Source, Arc<Mutex<Vec<u32>>>) {
    let sides = Arc::new(Mutex::new(vec![]));
    (
        Source {
            frames: Mutex::new(frames.into()),
            allowed,
            sides: sides.clone(),
        },
        sides,
    )
}

#[test]
fn change_gate_returns_only_changed_permitted_frames_and_resets() {
    let (s, sides) = source(
        vec![
            Ok(frame(1, 10)),
            Ok(frame(1, 11)),
            Ok(frame(2, 12)),
            Ok(frame(2, 13)),
        ],
        true,
    );
    let gate = ChangeGate::new(s, None);
    assert_eq!(gate.changed_frame().unwrap().captured_unix_ms, 10);
    assert!(gate.changed_frame().is_none());
    assert_eq!(gate.changed_frame().unwrap().data, vec![2]);
    gate.reset();
    assert_eq!(gate.changed_frame().unwrap().captured_unix_ms, 13);
    assert!(sides.lock().unwrap().iter().all(|s| *s == DEFAULT_MAX_SIDE));
    let (s, sides) = source(vec![Ok(frame(3, 1))], true);
    let gate = ChangeGate::new(s, None).with_max_side(420);
    assert_eq!(gate.changed_frame().unwrap().data, vec![3]);
    assert_eq!(*sides.lock().unwrap(), vec![420]);
}

#[test]
fn change_gate_suppresses_denied_and_failed_capture_and_fingerprint_tracks_data() {
    let (s, _) = source(vec![Ok(frame(1, 1))], false);
    assert!(ChangeGate::new(s, None).changed_frame().is_none());
    let (s, _) = source(vec![Err(AxError::NotTrusted)], true);
    assert!(ChangeGate::new(s, None).changed_frame().is_none());
    assert_ne!(fingerprint(&frame(1, 0)), fingerprint(&frame(2, 0)));
    assert_eq!(fingerprint(&frame(1, 0)), fingerprint(&frame(1, 9)));
}

// ----- Zoom: crop a frame to a region and rescale under the cap -----

use reflex_plan::{zoom_frame, zoom_rect, zoomed_size, PixelRect, ZoomError, ZoomRegion};

/// A `w` × `h` gray frame whose pixel (x, y) is `x + 10 * y`.
fn gray(w: u32, h: u32) -> Frame {
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            data.push((x + 10 * y) as u8);
        }
    }
    Frame {
        captured_unix_ms: 42,
        width: w,
        height: h,
        data,
        format: "gray".into(),
    }
}

fn region(x: f64, y: f64, w: f64, h: f64) -> ZoomRegion {
    ZoomRegion {
        x,
        y,
        width: w,
        height: h,
    }
}

#[test]
fn zoom_crops_the_region_exactly_when_it_fits_the_cap() {
    let f = gray(10, 10);
    let z = zoom_frame(&f, region(0.2, 0.3, 0.3, 0.2), 1024).unwrap();
    assert_eq!((z.width, z.height), (3, 2));
    assert_eq!(z.data, vec![32, 33, 34, 42, 43, 44]);
    assert_eq!(z.captured_unix_ms, 42);
    assert_eq!(z.format, "gray");
}

#[test]
fn zoom_scales_down_under_the_cap_by_averaging_and_never_up() {
    let f = gray(8, 4);
    let z = zoom_frame(&f, region(0.0, 0.0, 1.0, 1.0), 4).unwrap();
    assert_eq!((z.width, z.height), (4, 2));
    // Top-left 2x2 block: 0, 1, 10, 11 -> 5.5, rounded to 6.
    assert_eq!(z.data[0], 6);
    assert_eq!(zoomed_size(100, 50, 1024), (100, 50));
    assert_eq!(zoomed_size(4000, 1000, 1024), (1024, 256));
    assert_eq!(zoomed_size(10, 4000, 0), (1, 1));
}

#[test]
fn zoom_rect_rounds_outwards_and_keeps_at_least_one_pixel() {
    assert_eq!(
        zoom_rect(100, 100, region(0.105, 0.0, 0.001, 0.001)).unwrap(),
        PixelRect {
            x: 10,
            y: 0,
            width: 1,
            height: 1
        }
    );
    assert_eq!(
        zoom_rect(3, 3, region(0.0, 0.0, 1.0, 1.0)).unwrap(),
        PixelRect {
            x: 0,
            y: 0,
            width: 3,
            height: 3
        }
    );
    for bad in [
        region(-0.1, 0.0, 0.5, 0.5),
        region(0.6, 0.0, 0.5, 0.5),
        region(0.0, 0.0, 0.0, 0.5),
        region(f64::NAN, 0.0, 0.5, 0.5),
        region(0.0, 0.0, f64::INFINITY, 0.5),
    ] {
        assert_eq!(zoom_rect(10, 10, bad), Err(ZoomError::BadRegion), "{bad:?}");
    }
    assert_eq!(
        zoom_rect(0, 10, region(0.0, 0.0, 1.0, 1.0)),
        Err(ZoomError::EmptyFrame)
    );
}

#[test]
fn zoom_refuses_encoded_and_inconsistent_frames() {
    let png = frame(1, 1);
    assert_eq!(
        zoom_frame(&png, region(0.0, 0.0, 1.0, 1.0), 1024),
        Err(ZoomError::Encoded("png".into()))
    );
    let mut short = gray(4, 4);
    short.data.pop();
    assert_eq!(
        zoom_frame(&short, region(0.0, 0.0, 1.0, 1.0), 1024),
        Err(ZoomError::BadData)
    );
    // Four bytes a pixel: channels averaged separately.
    let rgba = Frame {
        captured_unix_ms: 1,
        width: 2,
        height: 1,
        data: vec![0, 100, 200, 255, 10, 110, 210, 255],
        format: "rgba".into(),
    };
    let z = zoom_frame(&rgba, region(0.0, 0.0, 1.0, 1.0), 1).unwrap();
    assert_eq!((z.width, z.height), (1, 1));
    assert_eq!(z.data, vec![5, 105, 205, 255]);
}
