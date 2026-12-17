//! Window placement calls (`window.left_half`, `window.maximize`, ...) and
//! `window.new_by_menu`, over fakes: no real window is moved.

use reflex_act::system::{
    place_window, placed, Placement, WindowCalls, WindowFrames, WindowRoutes, WINDOW_CALL_NAMES,
};
use reflex_ax::{Frame, Performed, WindowAction, WindowError, WindowState};
use reflex_types::{ActError, AppId};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// One display of 1440 x 900 points with a 30 point menu bar; one window.
struct Desk {
    window: Mutex<Option<Frame>>,
    /// The app keeps the window at least this wide.
    min_w: f64,
    /// The app takes the position and size calls but nothing moves.
    stuck: bool,
    sets: Mutex<Vec<String>>,
}

const AREA: Frame = Frame {
    x: 0.0,
    y: 30.0,
    w: 1440.0,
    h: 870.0,
};

fn desk(window: Option<Frame>) -> Desk {
    Desk {
        window: Mutex::new(window),
        min_w: 0.0,
        stuck: false,
        sets: Mutex::new(Vec::new()),
    }
}

impl WindowFrames for Desk {
    type Window = ();
    fn frame_window(&self, _: &AppId) -> Result<(), WindowError> {
        self.window
            .lock()
            .unwrap()
            .map(|_| ())
            .ok_or(WindowError::NoWindow)
    }
    fn read_frame(&self, _: &()) -> Result<Option<Frame>, WindowError> {
        Ok(*self.window.lock().unwrap())
    }
    fn usable_area(&self, _: &AppId, _: Frame) -> Option<Frame> {
        Some(AREA)
    }
    fn set_position(&self, _: &(), x: f64, y: f64) -> Result<(), WindowError> {
        self.sets.lock().unwrap().push(format!("position {x} {y}"));
        if !self.stuck {
            let mut w = self.window.lock().unwrap();
            let f = w.as_mut().unwrap();
            // The system keeps a window below the menu bar.
            (f.x, f.y) = (x, y.max(AREA.y));
        }
        Ok(())
    }
    fn set_size(&self, _: &(), w: f64, h: f64) -> Result<(), WindowError> {
        self.sets.lock().unwrap().push(format!("size {w} {h}"));
        if !self.stuck {
            let mut win = self.window.lock().unwrap();
            let f = win.as_mut().unwrap();
            (f.w, f.h) = (w.max(self.min_w), h);
        }
        Ok(())
    }
}

const APP: &str = "com.example.notes";
const SMALL: Frame = Frame {
    x: 300.0,
    y: 200.0,
    w: 600.0,
    h: 400.0,
};

fn place(d: &Desk, p: Placement) -> Result<Frame, WindowError> {
    place_window(d, &AppId::from(APP), p, Duration::from_millis(500))
}

#[test]
fn each_placement_puts_the_window_where_it_says() {
    for (p, want) in [
        (
            Placement::LeftHalf,
            Frame {
                x: 0.0,
                y: 30.0,
                w: 720.0,
                h: 870.0,
            },
        ),
        (
            Placement::RightHalf,
            Frame {
                x: 720.0,
                y: 30.0,
                w: 720.0,
                h: 870.0,
            },
        ),
        (
            Placement::TopHalf,
            Frame {
                x: 0.0,
                y: 30.0,
                w: 1440.0,
                h: 435.0,
            },
        ),
        (
            Placement::BottomHalf,
            Frame {
                x: 0.0,
                y: 465.0,
                w: 1440.0,
                h: 435.0,
            },
        ),
        (Placement::Maximize, AREA),
        (
            Placement::Center,
            Frame {
                x: 420.0,
                y: 265.0,
                w: 600.0,
                h: 400.0,
            },
        ),
    ] {
        let d = desk(Some(SMALL));
        let got = place(&d, p).unwrap_or_else(|e| panic!("{p:?}: {e}"));
        assert_eq!(got, want, "{p:?}");
        // Position, size, position again.
        assert_eq!(d.sets.lock().unwrap().len(), 3, "{p:?}");
    }
}

#[test]
fn a_window_already_in_place_is_left_alone() {
    let d = desk(Some(Frame {
        x: 0.0,
        y: 30.0,
        w: 720.0,
        h: 870.0,
    }));
    place(&d, Placement::LeftHalf).unwrap();
    assert!(d.sets.lock().unwrap().is_empty());
}

#[test]
fn no_window_or_no_effect_is_an_error_and_nothing_is_tried_twice() {
    assert_eq!(
        place(&desk(None), Placement::Maximize),
        Err(WindowError::NoWindow)
    );
    let mut d = desk(Some(SMALL));
    d.stuck = true;
    assert!(matches!(
        place(&d, Placement::RightHalf),
        Err(WindowError::NotReached { .. })
    ));
    assert_eq!(d.sets.lock().unwrap().len(), 3, "set once, never again");
    // An app that keeps a minimum width far over half the screen.
    let mut d = desk(Some(SMALL));
    d.min_w = 1000.0;
    assert!(place(&d, Placement::LeftHalf).is_err());
}

#[test]
fn the_tolerance_takes_app_rounding_but_not_another_place() {
    let target = Frame {
        x: 0.0,
        y: 30.0,
        w: 720.0,
        h: 870.0,
    };
    assert!(placed(
        target,
        Frame {
            x: 0.0,
            y: 38.0,
            w: 714.0,
            h: 850.0
        }
    ));
    assert!(!placed(target, Frame { x: 720.0, ..target }));
    assert!(!placed(
        target,
        Frame {
            w: 1440.0,
            ..target
        }
    ));
}

/// Window routes with a desk for placements and a menu bar that may hold
/// "New Window"; every other action fails.
struct Routes {
    desk: Desk,
    new_window_item: bool,
    pressed: Mutex<Vec<String>>,
}

impl WindowRoutes for Routes {
    fn window(
        &self,
        _: &AppId,
        _: WindowAction,
        _: Duration,
    ) -> Result<Performed<WindowState>, WindowError> {
        Err(WindowError::NoWindow)
    }
    fn hide(&self, _: &AppId, _: Duration) -> Result<Performed<bool>, WindowError> {
        Err(WindowError::NoWindow)
    }
    fn press_menu_item(&self, _: &AppId, title: &str) -> Result<bool, ActError> {
        if self.new_window_item {
            self.pressed.lock().unwrap().push(title.to_owned());
        }
        Ok(self.new_window_item)
    }
    fn press_shortcut(&self, _: &AppId, chord: &str) -> Result<(), ActError> {
        self.pressed.lock().unwrap().push(chord.to_owned());
        Ok(())
    }
    fn place(&self, app: &AppId, p: Placement, timeout: Duration) -> Result<Frame, WindowError> {
        place_window(&self.desk, app, p, timeout)
    }
}

fn calls(new_window_item: bool) -> WindowCalls<Routes> {
    WindowCalls::new(Routes {
        desk: desk(Some(SMALL)),
        new_window_item,
        pressed: Mutex::new(Vec::new()),
    })
    .with_timeout(Duration::from_millis(500))
}

#[test]
fn the_placement_calls_are_window_calls_on_the_target_app() {
    for name in [
        "window.left_half",
        "window.right_half",
        "window.top_half",
        "window.bottom_half",
        "window.maximize",
        "window.center",
        "window.new_by_menu",
    ] {
        assert!(WINDOW_CALL_NAMES.contains(&name), "{name}");
        assert_eq!(reflex_act::system::call_risk(name), None, "{name}");
    }
    let c = calls(false);
    let app = AppId::from(APP);
    c.call("window.left_half", Some(&app), &BTreeMap::new())
        .unwrap();
    assert_eq!(c.routes().desk.window.lock().unwrap().unwrap().w, 720.0);
    assert!(matches!(
        c.call("window.maximize", None, &BTreeMap::new()),
        Err(ActError::Invalid(_))
    ));
}

#[test]
fn a_new_window_by_menu_presses_only_the_menu_item() {
    let app = AppId::from(APP);
    let c = calls(true);
    c.call("window.new_by_menu", Some(&app), &BTreeMap::new())
        .unwrap();
    assert_eq!(*c.routes().pressed.lock().unwrap(), vec!["New Window"]);
    // No such item: nothing is pressed, not even a key.
    let c = calls(false);
    assert!(matches!(
        c.call("window.new_by_menu", Some(&app), &BTreeMap::new()),
        Err(ActError::NotFound(_))
    ));
    assert!(c.routes().pressed.lock().unwrap().is_empty());
}

#[test]
fn a_context_menu_call_names_one_element_by_a_selector() {
    use reflex_act::system::{show_menu_selector, ELEMENT_SHOW_MENU};
    assert_eq!(ELEMENT_SHOW_MENU, "element.show_menu");
    let args = |kv: &[(&str, &str)]| -> BTreeMap<String, String> {
        kv.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let sel = show_menu_selector(&args(&[("role", "Row"), ("title", "plum jam.txt")])).unwrap();
    assert_eq!(sel.role.as_deref(), Some("Row"));
    assert_eq!(sel.title.as_deref(), Some("plum jam.txt"));
    assert_eq!(
        show_menu_selector(&args(&[("title_contains", "plum"), ("index", "1")]))
            .unwrap()
            .index,
        Some(1)
    );
    // A role alone names the first element with it (a text area, or a
    // node pinned by role and position); nothing at all, or an unknown
    // argument, is refused.
    let role_only = show_menu_selector(&args(&[("role", "TextArea"), ("index", "2")])).unwrap();
    assert_eq!(role_only.role.as_deref(), Some("TextArea"));
    assert_eq!(role_only.index, Some(2));
    for bad in [
        args(&[]),
        args(&[("index", "1")]),
        args(&[("title", "plum"), ("x", "40")]),
        args(&[("title", "plum"), ("index", "first")]),
    ] {
        assert!(
            matches!(show_menu_selector(&bad), Err(ActError::Invalid(_))),
            "{bad:?}"
        );
    }
    // Opening a menu commits nothing: no risk of its own.
    assert_eq!(reflex_act::system::call_risk(ELEMENT_SHOW_MENU), None);
}
