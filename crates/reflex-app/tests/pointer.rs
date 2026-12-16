//! The shell's drawn cursor: the session turns the executor's target hints
//! into `pointer` events and ends each request that showed one with
//! `pointer_hide`. Against the headless fixture world with `FakeFrames`;
//! nothing here touches a real app or reads a real screen.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{Frame, MemoryRecorder, TargetAction, TargetHint};
use reflex_app::events::PointerTarget;
use reflex_app::protocol::{Out, PointerAction};
use reflex_app::session::PointerParts;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_ax::FakeFrames;
use reflex_types::{AppId, AxSource, Confirmer, ExecMode, GateDecision, Selector};
use std::sync::{Arc, Mutex};

/// Coordinates no fixture text or clock would hold by chance.
const FRAME: Frame = Frame {
    x: 7123.5,
    y: 8231.25,
    w: 9347.75,
    h: 6451.125,
};

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    frames: Arc<FakeFrames>,
    recorder: Arc<MemoryRecorder>,
}

fn harness(mode: ExecMode, enabled: bool, with_frame: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    let frames = Arc::new(FakeFrames::new());
    if with_frame {
        let path = world
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find_path(&Selector::id(ids::MUTE))
            .unwrap();
        frames.set_path(&path, FRAME);
    }
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(world, mode, Arc::new(Yes), recorder.clone()).unwrap();
    parts.pointer = PointerParts {
        enabled,
        frames: Some(frames.clone()),
    };
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        events,
        frames,
        recorder,
    }
}

impl H {
    fn pointers(&self) -> Vec<UiEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, UiEvent::Pointer(_) | UiEvent::PointerHide))
            .cloned()
            .collect()
    }
}

#[test]
fn a_live_step_sends_one_pointer_then_the_end_hides_it() {
    let mut h = harness(ExecMode::Background, true, true);
    h.session.handle(Input::Typed("mute fixture".into()));
    let seen = h.pointers();
    assert_eq!(seen.len(), 2, "{seen:?}");
    match &seen[0] {
        UiEvent::Pointer(p) => {
            assert_eq!((p.x, p.y, p.w, p.h), (FRAME.x, FRAME.y, FRAME.w, FRAME.h));
            assert_eq!(p.action, PointerAction::Type);
            // Never the value set.
            assert_ne!(p.label.as_deref(), Some("1"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen[1], UiEvent::PointerHide);
    // The protocol message the shell gets.
    let out = Out::from(seen[0].clone());
    assert!(matches!(
        out,
        Out::Pointer {
            action: PointerAction::Type,
            ..
        }
    ));
    // No coordinate in any record.
    let all = format!("{:?}{:?}", h.recorder.records(), h.recorder.requests());
    assert!(!all.contains("7123") && !all.contains("8231"), "{all}");
}

#[test]
fn a_dry_run_sends_nothing_and_reads_no_frame() {
    let mut h = harness(ExecMode::DryRun, true, true);
    h.session.handle(Input::Typed("mute fixture".into()));
    assert!(h.pointers().is_empty(), "{:?}", h.pointers());
    assert_eq!(h.frames.reads(), 0);
}

#[test]
fn with_the_setting_off_no_frame_is_read() {
    let mut h = harness(ExecMode::Background, false, true);
    h.session.handle(Input::Typed("mute fixture".into()));
    assert!(h.pointers().is_empty());
    assert_eq!(h.frames.reads(), 0);
}

#[test]
fn a_hint_without_a_frame_sends_nothing() {
    let mut h = harness(ExecMode::Background, true, false);
    h.session.handle(Input::Typed("mute fixture".into()));
    assert!(h.pointers().is_empty(), "{:?}", h.pointers());
}

#[test]
fn a_secure_target_has_no_label_and_no_frame_means_no_pointer() {
    let hint = |secure: bool, frame: Option<Frame>| TargetHint {
        frame,
        role: Some("TextField".into()),
        title: Some("Password".into()),
        action: TargetAction::Focus,
        secure,
    };
    let open = PointerTarget::of(&hint(false, Some(FRAME))).unwrap();
    assert_eq!(open.label.as_deref(), Some("Password"));
    assert_eq!(open.action, PointerAction::Focus);
    let secure = PointerTarget::of(&hint(true, Some(FRAME))).unwrap();
    assert_eq!(secure.label, None);
    assert!(PointerTarget::of(&hint(false, None)).is_none());
}
