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
