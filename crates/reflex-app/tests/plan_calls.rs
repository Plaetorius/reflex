//! The calls a plan may use in any allowed app (`reflex_plan::GLOBAL_CALLS`)
//! run through the executor for planned steps: a context menu opened by
//! accessibility (`element.show_menu`), then its item pressed as an
//! ordinary `ax_press`; a window call on the plan's app. On the scripted
//! provider against the headless fixture world, with a sink and a source
//! that stand in for the menu and the window: no network, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::fallback::{planner_config, stats_of, step_loop_planner_with};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, UiEvent};
use reflex_plan::{ScriptedProvider, Turn};
use reflex_types::{
    ActError, AppId, AxError, AxEvent, AxNode, AxSource, AxTree, Confirmer, ExecMode, GateDecision,
    InputSink, RequestRecord, StepAction,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

const FIXTURE: &str = fixture_app::BUNDLE_ID;
const UNMATCHED: &str = "rearrange the zebra sock drawer";

/// What the fake menu and window have done.
#[derive(Default)]
struct Desk {
    menu_open: AtomicBool,
    copied: AtomicBool,
    maximized: AtomicBool,
    /// Every call and press delivered, with its target app.
    log: Mutex<Vec<String>>,
}

/// The app in front of the fixture world: the plan's app.
fn front() -> String {
    FixtureWorld::new().frontmost().unwrap().as_str().to_owned()
}

fn titled(role: &str, title: &str) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = Some(title.to_owned());
    n
}

/// The fixture world's tree, plus a row, an open context menu and the
/// marks of what was done.
struct Source {
    world: Arc<FixtureWorld>,
    desk: Arc<Desk>,
}

impl AxSource for Source {
    fn trusted(&self) -> bool {
        self.world.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        self.world.frontmost()
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let mut tree = self.world.snapshot(app)?;
        // The row the context menu opens on: the executor resolves it in
        // the tree, as a press target.
        tree.root.children.push(titled("Row", "Maria Garcia"));
        if self.desk.menu_open.load(Ordering::SeqCst) {
            let mut menu = AxNode::new("Menu");
            menu.children.push(titled("MenuItem", "Copy Link"));
            tree.root.children.push(menu);
        }
        for (flag, mark) in [
            (&self.desk.copied, "Link copied"),
            (&self.desk.maximized, "Window filled"),
        ] {
            if flag.load(Ordering::SeqCst) {
                tree.root.children.push(titled("StaticText", mark));
            }
        }
        Ok(tree)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
}

/// Carries out the two calls and the menu item press; anything else goes
/// to the fixture world.
struct Sink {
    world: Arc<FixtureWorld>,
    desk: Arc<Desk>,
}

impl InputSink for Sink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let target = app.map(|a| a.as_str().to_owned()).unwrap_or_default();
        match action {
            StepAction::Call { name, args } if name == reflex_act::system::ELEMENT_SHOW_MENU => {
                let sel = reflex_act::system::show_menu_selector(args)?;
                self.desk.log.lock().unwrap().push(format!(
                    "{target}: show menu of {}",
                    sel.title.unwrap_or_default()
                ));
                self.desk.menu_open.store(true, Ordering::SeqCst);
                Ok(())
            }
            StepAction::Call { name, .. } if name == reflex_act::system::WINDOW_MAXIMIZE => {
                self.desk
                    .log
                    .lock()
                    .unwrap()
                    .push(format!("{target}: {name}"));
                self.desk.maximized.store(true, Ordering::SeqCst);
                Ok(())
            }
            StepAction::AxPress(sel) if sel.title.as_deref() == Some("Copy Link") => {
                self.desk
                    .log
                    .lock()
                    .unwrap()
                    .push(format!("{target}: press Copy Link"));
                self.desk.menu_open.store(false, Ordering::SeqCst);
                self.desk.copied.store(true, Ordering::SeqCst);
                Ok(())
            }
            other => self.world.perform(app, other, background),
        }
    }
}

struct Asked(AtomicUsize);

impl Confirmer for Asked {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        false
    }
}

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    Turn::chunked(&t, 7)
}

struct H {
    session: Session,
    recorder: Arc<MemoryRecorder>,
    desk: Arc<Desk>,
    asked: Arc<Asked>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(provider: &ScriptedProvider) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let asked = Arc::new(Asked(AtomicUsize::new(0)));
    let desk = Arc::new(Desk::default());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        asked.clone(),
        recorder.clone(),
    )
    .unwrap();
    let source = Arc::new(Source {
        world: world.clone(),
        desk: desk.clone(),
    });
    parts.checker = Arc::new(reflex_ax::EventChecker::new(source.clone()));
    parts.source = source;
    parts.sink = Arc::new(Sink {
        world,
        desk: desk.clone(),
    });
    parts.kill = Arc::new(ManualKillSwitch::new());
    // The planner as the fallback builds it, with the planning list.
    let cfg = reflex_app::config::Fallback {
        plan_apps: vec![FIXTURE.to_owned()],
        ..Default::default()
    };
    let planner = step_loop_planner_with(
        Arc::new(provider.clone()),
        parts.loader.store(),
        planner_config(&cfg, false),
    );
    parts.plan_stats = Some(stats_of(&planner));
    parts.planner = Some(planner);
    parts.plan_apps = cfg.plan_apps.clone();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        recorder,
        desk,
        asked,
        events,
    }
}

impl H {
    fn typed(&mut self, text: &str) -> RequestRecord {
        self.session.handle(Input::Typed(text.into()));
        self.recorder.requests().last().cloned().unwrap()
    }
    fn log(&self) -> Vec<String> {
        self.desk.log.lock().unwrap().clone()
    }
}

#[test]
fn a_planned_context_menu_opens_by_accessibility_then_its_item_is_pressed() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[
        r#"{"goal": "exists(role=StaticText, title=\"Link copied\")"}"#,
        r#"{"action": {"call": {"name": "element.show_menu", "args": {"role": "Row", "title": "Maria Garcia"}}}, "expect": "exists(role=MenuItem, title=\"Copy Link\")"}"#,
        r#"{"action": {"ax_press": {"role": "MenuItem", "title": "Copy Link"}}, "expect": "exists(role=StaticText, title=\"Link copied\")"}"#,
        r#"{"done": true}"#,
    ]));
    let mut h = harness(&p);
    let r = h.typed(UNMATCHED);
    assert!(r.ok, "{r:?} {:?}", h.events.lock().unwrap());
    assert_eq!(
        h.log(),
        vec![
            format!("{}: show menu of Maria Garcia", front()),
            format!("{}: press Copy Link", front()),
        ]
    );
    assert_eq!(h.asked.0.load(Ordering::SeqCst), 0, "nothing asked");
}

#[test]
fn a_planned_window_call_acts_on_the_plans_app() {
    let p = ScriptedProvider::new();
    p.push_turn(turn(&[
        r#"{"goal": "exists(role=StaticText, title=\"Window filled\")"}"#,
        r#"{"action": {"call": {"name": "window.maximize"}}, "expect": "exists(role=StaticText, title=\"Window filled\")"}"#,
        r#"{"done": true}"#,
    ]));
    let mut h = harness(&p);
    let r = h.typed(UNMATCHED);
    assert!(r.ok, "{r:?} {:?}", h.events.lock().unwrap());
    assert_eq!(h.log(), vec![format!("{}: window.maximize", front())]);
}
