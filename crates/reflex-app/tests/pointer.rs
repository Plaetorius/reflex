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
    world: Arc<FixtureWorld>,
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
    let mut parts = fixture_parts(world.clone(), mode, Arc::new(Yes), recorder.clone()).unwrap();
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
        world,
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
fn a_step_that_sets_a_value_shows_no_pointer() {
    // Only presses and clicks are shown; "mute fixture" sets a value.
    let mut h = harness(ExecMode::Background, true, true);
    h.session.handle(Input::Typed("mute fixture".into()));
    let seen = h.pointers();
    assert!(
        seen.iter().all(|e| !matches!(e, UiEvent::Pointer(_))),
        "{seen:?}"
    );
    // No coordinate in any record.
    let all = format!("{:?}{:?}", h.recorder.records(), h.recorder.requests());
    assert!(!all.contains("7123") && !all.contains("8231"), "{all}");
}

#[test]
fn only_a_press_or_click_of_a_control_on_screen_is_shown() {
    let hint = |action: TargetAction, frame: Option<Frame>| TargetHint {
        frame,
        role: Some("Button".into()),
        title: Some("Send".into()),
        action,
        secure: false,
    };
    let press = PointerTarget::of(&hint(TargetAction::Press, Some(FRAME))).unwrap();
    assert_eq!(
        (press.x, press.y, press.w, press.h),
        (FRAME.x, FRAME.y, FRAME.w, FRAME.h)
    );
    assert_eq!(press.action, PointerAction::Press);
    assert!(matches!(
        Out::from(UiEvent::Pointer(press)),
        Out::Pointer {
            action: PointerAction::Press,
            ..
        }
    ));
    assert!(PointerTarget::of(&hint(TargetAction::Click, Some(FRAME))).is_some());
    assert!(PointerTarget::of(&hint(TargetAction::Type, Some(FRAME))).is_none());
    assert!(PointerTarget::of(&hint(TargetAction::Focus, Some(FRAME))).is_none());
    // An item of a closed menu has no size: it is not on screen.
    let flat = Frame {
        w: 0.0,
        h: 0.0,
        ..FRAME
    };
    assert!(PointerTarget::of(&hint(TargetAction::Press, Some(flat))).is_none());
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
        action: TargetAction::Press,
        secure,
    };
    let open = PointerTarget::of(&hint(false, Some(FRAME))).unwrap();
    assert_eq!(open.label.as_deref(), Some("Password"));
    let secure = PointerTarget::of(&hint(true, Some(FRAME))).unwrap();
    assert_eq!(secure.label, None);
    assert!(PointerTarget::of(&hint(false, None)).is_none());
}

#[test]
fn a_live_press_sends_one_pointer_then_the_end_hides_it() {
    let mut h = harness(ExecMode::Background, true, false);
    h.session.handle(Input::Typed(
        "open the fixture conversation with maria garcia".into(),
    ));
    assert!(h.pointers().is_empty(), "a link has no pointer");
    let path = h
        .world
        .snapshot(&AppId::from(APP_ID))
        .unwrap()
        .root
        .find_path(&Selector::id(ids::CANCEL))
        .unwrap();
    h.frames.set_path(&path, FRAME);
    h.session
        .handle(Input::Typed("close the fixture conversation".into()));
    let seen = h.pointers();
    assert_eq!(seen.len(), 2, "{seen:?}");
    match &seen[0] {
        UiEvent::Pointer(p) => {
            assert_eq!((p.x, p.y, p.w, p.h), (FRAME.x, FRAME.y, FRAME.w, FRAME.h));
            assert_eq!(p.action, PointerAction::Press);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen[1], UiEvent::PointerHide);
    let all = format!("{:?}{:?}", h.recorder.records(), h.recorder.requests());
    assert!(!all.contains("7123") && !all.contains("8231"), "{all}");
}
