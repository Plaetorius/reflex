//! A Finder-like list names its files by value, not by title: the name
//! field is a `TextField` with no title whose value is the file name. The
//! planner reads `TextField ="name.txt"` and names it `title="name.txt"`.
//! The executor finds such a node by its value, the gate judges it on that
//! name, a context menu opened on it is read again when the read after the
//! step left it out, its item is found in the open menu before the menu
//! bar's, and a drag between two such rows goes out through the pixel route
//! with the frames the tree read. Scripted trees and fakes only.

use reflex_act::{
    AutoConfirmer, ExecConfig, Executor, FakePointer, HitElement, ManualKillSwitch, PointerEvent,
    RunContext, StepStatus,
};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: &str = "com.example.files";
const PID: i32 = 4343;

fn named(role: &str, title: &str) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = Some(title.into());
    n
}

/// A list row: Row > Cell > TextField with the name as its value.
fn row(name: &str, frame: NodeFrame) -> AxNode {
    let mut field = AxNode::new("TextField");
    field.value = Some(name.into());
    field.frame = Some(frame);
    let mut cell = AxNode::new("Cell");
    cell.children.push(field);
    let mut row = AxNode::new("Row");
    row.children.push(cell);
    row
}

const FILE_FRAME: NodeFrame = NodeFrame {
    x: 6100,
    y: 7100,
    w: 300,
    h: 20,
};
const FOLDER_FRAME: NodeFrame = NodeFrame {
    x: 6100,
    y: 7180,
    w: 300,
    h: 20,
};

/// The app's state: whether the context menu is open.
#[derive(Default)]
struct World {
    menu_open: Mutex<bool>,
    sent: Mutex<Vec<StepAction>>,
}

impl World {
    /// MenuBar (File > Rename) first, then the window with two rows, then
    /// the open context menu when there is one (an app lists it as its own
    /// child). `cut_menu`: a read that leaves the open menu out, partial.
    fn tree(&self, cut_menu: bool) -> AxTree {
        let mut file_menu = AxNode::new("Menu");
        file_menu.children.push(named("MenuItem", "Rename"));
        let mut file = named("MenuBarItem", "File");
        file.children.push(file_menu);
        let mut bar = AxNode::new("MenuBar");
        bar.children.push(file);
        let mut outline = AxNode::new("Outline");
        outline.children.push(row("Bench old.txt", FILE_FRAME));
        outline.children.push(row("Bench box", FOLDER_FRAME));
        let mut window = named("Window", "Reflex Bench");
        window.subrole = Some("AXStandardWindow".into());
        window.children.push(outline);
        let mut root = AxNode::new("Application");
        root.children.push(bar);
        root.children.push(window);
        let open = *self.menu_open.lock().unwrap();
        let mut partial = false;
        if open && !cut_menu {
            let mut menu = AxNode::new("Menu");
            menu.children.push(named("MenuItem", "Duplicate"));
            menu.children.push(named("MenuItem", "Rename"));
            root.children.push(menu);
        } else if open {
            partial = true;
        }
        AxTree {
            app: APP.into(),
            captured_unix_ms: 0,
            partial,
            cuts: if partial { vec![vec![]] } else { vec![] },
            pid: Some(PID),
            frontmost: true,
            window_title: Some("Reflex Bench".into()),
            root,
        }
    }
}

/// The usual reader (`cut_menu`: it leaves an open menu out) or the deeper
/// one.
struct Reader(Arc<World>, bool);

impl AxSource for Reader {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(APP.into())
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Ok(self.0.tree(self.1))
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events".into()))
    }
}

struct Sink(Arc<World>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        if matches!(action, StepAction::Call { name, .. } if name == reflex_act::system::ELEMENT_SHOW_MENU)
        {
            *self.0.menu_open.lock().unwrap() = true;
        }
        self.0.sent.lock().unwrap().push(action.clone());
        Ok(())
    }
}

/// Keeps every input the gate was asked about.
struct Spy(Mutex<Vec<GateInput>>);

impl SafetyGate for Spy {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.0.lock().unwrap().push(input.clone());
        WordGate::new().assess(input)
    }
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        self.0.lock().unwrap().push(input.clone());
        WordGate::new().assess_in(input, context)
    }
}

struct Rig {
    world: Arc<World>,
    spy: Arc<Spy>,
    pointer: Arc<FakePointer>,
    recorder: Arc<reflex_act::MemoryRecorder>,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            world: Arc::default(),
            spy: Arc::new(Spy(Mutex::default())),
            pointer: Arc::new(FakePointer::over(PID)),
            recorder: Arc::new(reflex_act::MemoryRecorder::new()),
        }
    }

    fn exec(&self, mode: ExecMode, pixel: bool) -> Executor {
        let source: Arc<dyn AxSource> = Arc::new(Reader(self.world.clone(), true));
        Executor::builder(
            Arc::new(Sink(self.world.clone())),
            source.clone(),
            Arc::new(EventChecker::new(source)),
            self.spy.clone(),
            Arc::new(AutoConfirmer::no()),
            Arc::new(ManualKillSwitch::new()),
        )
        .mode(mode)
        .speed(SpeedMode::Fast)
        .deep_source(Arc::new(Reader(self.world.clone(), false)))
        .pixel_route(pixel)
        .pointer(self.pointer.clone())
        .recorder(self.recorder.clone())
        .config(ExecConfig {
            check_timeout: Duration::from_millis(200),
            allow_click: true,
            ..ExecConfig::default()
        })
        .build()
    }

    fn sent(&self) -> Vec<StepAction> {
        self.world.sent.lock().unwrap().clone()
    }
}

fn step(action: StepAction) -> PlanStep {
    PlanStep {
        action,
        slots: Default::default(),
        expect: None,
        risk: None,
        via: None,
        check: None,
    }
}

fn run(exec: &Executor, action: StepAction, index: usize) -> reflex_act::StepOutcome {
    let ctx = RunContext::new("p1", "finder names", Tier::Plan).with_app(APP);
    exec.run_plan_step(&step(action), &ctx, index, &CancelToken::new())
        .0
}

fn by_name(name: &str) -> Selector {
    Selector::role("TextField").with_title(name)
}

#[test]
fn a_name_shown_as_a_value_is_found_judged_by_it_and_pinned_by_position() {
    let rig = Rig::new();
    let exec = rig.exec(ExecMode::Background, false);
    let out = run(&exec, StepAction::AxPress(by_name("bench box")), 0);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    // The sink gets the node the gate judged: the second name field.
    assert_eq!(
        rig.sent(),
        vec![StepAction::AxPress(Selector {
            role: Some("TextField".into()),
            index: Some(1),
            ..Selector::default()
        })]
    );
    // The gate read the name as the element's label.
    let seen = rig.spy.0.lock().unwrap().clone();
    assert!(
        seen.iter()
            .all(|i| i.target_label.as_deref() == Some("Bench box")),
        "{seen:?}"
    );
    // A name no field holds is still not found.
    let out = run(&exec, StepAction::AxPress(by_name("Bench gone.txt")), 1);
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
}

#[test]
fn a_context_menu_left_out_of_the_read_after_the_step_is_read_again() {
    let rig = Rig::new();
    let exec = rig.exec(ExecMode::Background, false);
    let show = StepAction::Call {
        name: reflex_act::system::ELEMENT_SHOW_MENU.into(),
        args: [
            ("role".to_owned(), "TextField".to_owned()),
            ("title".to_owned(), "Bench old.txt".to_owned()),
        ]
        .into(),
    };
    let out = run(&exec, show, 0);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    // Pinned to the field by role and position: no title to pin it by.
    assert!(
        matches!(&rig.sent()[0], StepAction::Call { args, .. }
            if args.get("role").map(String::as_str) == Some("TextField")
                && !args.contains_key("title")),
        "{:?}",
        rig.sent()
    );
    let after = out.after.expect("a tree after the step");
    assert!(reflex_act::has_open_menu(&after.root));
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("open context menu was read again")),
        "{:?}",
        out.notes
    );

    // The next press of "Rename" lands in the open menu, not in the menu
    // bar's File menu, which comes first in the tree.
    let out = run(
        &exec,
        StepAction::AxPress(Selector::role("MenuItem").with_title("Rename")),
        1,
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(
        rig.sent()[1],
        StepAction::AxPress(Selector {
            role: Some("MenuItem".into()),
            title: Some("Rename".into()),
            index: Some(1),
            ..Selector::default()
        })
    );
}

#[test]
fn with_no_menu_open_the_menu_bar_item_is_found_as_before() {
    let rig = Rig::new();
    let exec = rig.exec(ExecMode::Background, false);
    let out = run(
        &exec,
        StepAction::AxPress(Selector::role("MenuItem").with_title("Rename")),
        0,
    );
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(
        rig.sent(),
        vec![StepAction::AxPress(
            Selector::role("MenuItem").with_title("Rename")
        )]
    );
}

/// Answers the hit test as the list would: the name field under a point
/// in a row's frame, with `names` (file row, folder row) as their values,
/// then its cell and row.
fn list_under_points(rig: &Rig, names: (&'static str, &'static str)) {
    rig.pointer
        .set_elements_at(Some(Arc::new(move |p: reflex_act::ScreenPoint| {
            let inside = |f: NodeFrame| {
                p.x > f64::from(f.x)
                    && p.x < f64::from(f.x + f.w)
                    && p.y > f64::from(f.y)
                    && p.y < f64::from(f.y + f.h)
            };
            let name = if inside(FILE_FRAME) {
                names.0
            } else if inside(FOLDER_FRAME) {
                names.1
            } else {
                return None;
            };
            let el = |role: &str, value: Option<&str>| HitElement {
                role: format!("AX{role}"),
                value: value.map(str::to_owned),
                ..HitElement::default()
            };
            Some(vec![
                el("TextField", Some(name)),
                el("Cell", None),
                el("Row", None),
            ])
        })));
}

fn drag_file_to_folder() -> StepAction {
    StepAction::Drag {
        from: by_name("Bench old.txt"),
        to: by_name("Bench box"),
        from_at: None,
        to_at: None,
        hold_ms: 0,
    }
}

#[test]
fn a_drag_from_tree_frames_is_refused_when_another_name_is_under_the_point() {
    let rig = Rig::new();
    // The folder row now shows another name than the one the gate judged.
    list_under_points(&rig, ("Bench old.txt", "Bench other"));
    let exec = rig.exec(ExecMode::Drive, true);
    let out = run(&exec, drag_file_to_folder(), 0);
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("not the one the gate judged") && n.contains("nothing posted")),
        "{:?}",
        out.notes
    );
    assert!(rig.pointer.posted().is_empty());
    assert!(rig.pointer.hit_reads() >= 2);
}

#[test]
fn a_drag_from_tree_frames_is_refused_when_nothing_answers_the_hit_test() {
    let rig = Rig::new();
    let exec = rig.exec(ExecMode::Drive, true);
    let out = run(&exec, drag_file_to_folder(), 0);
    assert!(
        matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("the element under the point could not be read")),
        "{:?}",
        out.notes
    );
    assert!(rig.pointer.posted().is_empty());
}

#[test]
fn a_drag_between_two_named_rows_uses_the_frames_the_tree_read() {
    let rig = Rig::new();
    list_under_points(&rig, ("Bench old.txt", "Bench box"));
    // No frame reader is set: the frames come from the tree, and each
    // point is hit-tested first.
    let exec = rig.exec(ExecMode::Drive, true);
    let out = run(&exec, drag_file_to_folder(), 0);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    assert_eq!(rig.pointer.hit_reads(), 2, "the start and the drop");
    assert!(
        out.notes.iter().any(|n| n.contains("pixel route")),
        "{:?}",
        out.notes
    );
    let events = rig.pointer.posted();
    let down = events
        .iter()
        .find_map(|e| match e {
            PointerEvent::Down { at, .. } => Some(*at),
            _ => None,
        })
        .expect("a button went down");
    let up = events
        .iter()
        .find_map(|e| match e {
            PointerEvent::Up { at, .. } => Some(*at),
            _ => None,
        })
        .expect("a button went up");
    // Inside the file's row, then inside the folder's row.
    let inside = |p: reflex_act::ScreenPoint, f: NodeFrame| {
        p.x > f64::from(f.x)
            && p.x < f64::from(f.x + f.w)
            && p.y > f64::from(f.y)
            && p.y < f64::from(f.y + f.h)
    };
    assert!(inside(down, FILE_FRAME), "{down:?}");
    assert!(inside(up, FOLDER_FRAME), "{up:?}");
    // The drop was judged on the folder's name.
    let seen = rig.spy.0.lock().unwrap().clone();
    assert!(
        seen.iter().any(|i| matches!(&i.action,
            StepAction::Drag { to, .. } if to.title.as_deref() == Some("Bench box"))),
        "{seen:?}"
    );
    // Nothing reached the sink: a gesture goes through the pointer only.
    assert!(rig.sent().is_empty());
}

#[test]
fn a_name_found_by_value_never_reaches_a_record() {
    let rig = Rig::new();
    let exec = rig.exec(ExecMode::Background, false);
    let out = run(&exec, StepAction::AxPress(by_name("Bench old.txt")), 0);
    assert_eq!(out.status, StepStatus::Done, "{:?}", out.notes);
    let show = StepAction::Call {
        name: reflex_act::system::ELEMENT_SHOW_MENU.into(),
        args: [
            ("role".to_owned(), "TextField".to_owned()),
            ("title".to_owned(), "Bench box".to_owned()),
        ]
        .into(),
    };
    run(&exec, show, 1);
    // A titled element keeps its title in the record.
    run(
        &exec,
        StepAction::AxPress(Selector::role("MenuItem").with_title("Rename")),
        2,
    );
    let records = rig.recorder.records();
    assert_eq!(records.len(), 3);
    let text = serde_json::to_string(&records).unwrap();
    assert!(!text.contains("Bench old"), "{text}");
    assert!(!text.contains("Bench box"), "{text}");
    assert!(text.contains("Rename"), "{text}");
}
