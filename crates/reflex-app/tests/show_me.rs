//! Show-me: before a live step that presses an element on screen the
//! session sends `annotate` (its frame, label and step), a menu command is
//! named as text only (see tests/menus.rs), and `annotate_clear` ends the
//! request. Against the headless fixture world with `FakeFrames`; nothing
//! here touches a real app or reads a real screen.

use fixture_app::{ids, FixtureWorld, APP_ID};
use reflex_act::{Frame, MemoryRecorder, TargetAction, TargetHint};
use reflex_app::events::PointerTarget;
use reflex_app::protocol::{encode, Out};
use reflex_app::session::PointerParts;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_ax::FakeFrames;
use reflex_types::{AppId, AxSource, Confirmer, ExecMode, GateDecision, Selector};
use std::sync::{Arc, Mutex};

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
    world: Arc<FixtureWorld>,
}

fn harness(mode: ExecMode, show_me: bool, cursor: bool) -> H {
    let world = Arc::new(FixtureWorld::new());
    let frames = Arc::new(FakeFrames::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(world.clone(), mode, Arc::new(Yes), recorder).unwrap();
    parts.pointer = PointerParts {
        enabled: cursor,
        frames: Some(frames.clone()),
    };
    parts.show_me = show_me;
    let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        events,
        frames,
        world,
    }
}

impl H {
    fn shown(&self) -> Vec<UiEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    UiEvent::Annotate { .. }
                        | UiEvent::AnnotateMenu { .. }
                        | UiEvent::AnnotateClear
                        | UiEvent::Pointer(_)
                        | UiEvent::PointerHide
                )
            })
            .cloned()
            .collect()
    }

    /// Opens the fixture conversation (a link: nothing to show), then
    /// gives its Cancel button a frame.
    fn open_conversation(&mut self) {
        self.session.handle(Input::Typed(
            "open the fixture conversation with maria garcia".into(),
        ));
        let path = self
            .world
            .snapshot(&AppId::from(APP_ID))
            .unwrap()
            .root
            .find_path(&Selector::id(ids::CANCEL))
            .unwrap();
        self.frames.set_path(&path, FRAME);
        self.events.lock().unwrap().clear();
    }
}

#[test]
fn a_live_press_is_annotated_then_cleared() {
    let mut h = harness(ExecMode::Background, true, false);
    h.open_conversation();
    h.session
        .handle(Input::Typed("close the fixture conversation".into()));
    let seen = h.shown();
    assert_eq!(seen.len(), 2, "{seen:?}");
    match &seen[0] {
        UiEvent::Annotate {
            target,
            step,
            total,
        } => {
            assert_eq!(
                (target.x, target.y, target.w, target.h),
                (FRAME.x, FRAME.y, FRAME.w, FRAME.h)
            );
            assert_eq!(*step, 1);
            assert!(*total >= 1);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen[1], UiEvent::AnnotateClear);
    // The wire shape the shell decodes.
    let line = encode(&Out::from(seen[0].clone()));
    assert!(
        line.starts_with(r#"{"type":"annotate","x":7123.5,"y":8231.25,"w":9347.75,"h":6451.125"#),
        "{line}"
    );
    assert_eq!(
        encode(&Out::from(UiEvent::AnnotateClear)),
        r#"{"type":"annotate_clear"}"#
    );
}

#[test]
fn show_me_and_the_cursor_together_annotate_then_point() {
    let mut h = harness(ExecMode::Background, true, true);
    h.open_conversation();
    h.session
        .handle(Input::Typed("close the fixture conversation".into()));
    let seen = h.shown();
    let kinds: Vec<&str> = seen
        .iter()
        .map(|e| match e {
            UiEvent::Annotate { .. } => "annotate",
            UiEvent::Pointer(_) => "pointer",
            UiEvent::AnnotateClear => "clear",
            UiEvent::PointerHide => "hide",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["annotate", "pointer", "clear", "hide"]);
}

#[test]
fn off_or_dry_run_annotates_nothing_and_reads_no_frame() {
    for (mode, show_me) in [(ExecMode::Background, false), (ExecMode::DryRun, true)] {
        let mut h = harness(mode, show_me, false);
        h.open_conversation();
        h.session
            .handle(Input::Typed("close the fixture conversation".into()));
        assert!(h.shown().is_empty(), "{:?}", h.shown());
        assert_eq!(h.frames.reads(), 0);
    }
}

#[test]
fn the_setting_switches_show_me_between_requests() {
    let mut h = harness(ExecMode::Background, false, false);
    h.session.handle(Input::Setting(
        reflex_app::settings::SessionSetting::ShowMe(true),
    ));
    h.open_conversation();
    h.session
        .handle(Input::Typed("close the fixture conversation".into()));
    assert!(h
        .shown()
        .iter()
        .any(|e| matches!(e, UiEvent::Annotate { .. })));
}

#[test]
fn nothing_points_into_a_menu() {
    let hint = |role: &str| TargetHint {
        frame: Some(FRAME),
        role: Some(role.into()),
        title: Some("Week".into()),
        action: TargetAction::Press,
        secure: false,
    };
    for role in ["MenuBarItem", "MenuItem", "AXMenuBar", "Menu"] {
        assert!(PointerTarget::of(&hint(role)).is_none(), "{role}");
    }
    assert!(PointerTarget::of(&hint("Button")).is_some());
    let line = encode(&Out::from(UiEvent::AnnotateMenu {
        path: vec!["View".into(), "Week".into()],
        step: 1,
        total: 3,
    }));
    assert_eq!(
        line,
        r#"{"type":"annotate_menu","path":["View","Week"],"step":1,"total":3}"#
    );
    assert!(!line.contains("\"x\""));
}
