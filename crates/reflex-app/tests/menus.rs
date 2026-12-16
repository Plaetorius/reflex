//! Routines read from an app's menu bar, through the session, against the
//! headless fixture world with a fake source that returns synthetic menus.
//! No real app is read or touched.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::menus::{MenuParts, VersionOf};
use reflex_app::pick::RoutinePicker;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, StoreLoader, UiEvent};
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick};
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, CancelToken, Confirmer, ExecMode, GateDecision,
    MenuItem, StepAction, Tier,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn item(path: &[&str], shortcut: Option<&str>) -> MenuItem {
    MenuItem {
        path: path.iter().map(|s| s.to_string()).collect(),
        shortcut: shortcut.map(str::to_owned),
        enabled: true,
    }
}

/// The fixture's synthetic menu bar.
fn fixture_menus() -> Vec<MenuItem> {
    vec![
        // cmd+k focuses the fixture's search field.
        item(&["Edit", "Focus Search Field"], Some("cmd+k")),
        item(&["Edit", "Delete Contact"], Some("cmd+backspace")),
        item(&["Edit", "Erase Everything"], Some("cmd+e")),
        item(&["View", "Zoom In"], Some("cmd+=")),
        // No shortcut: pressed by title, which the fixture cannot resolve.
        item(&["View", "Toggle Hidden Panel"], None),
    ]
}

/// The fixture world, with menus and a frontmost app the test sets.
struct Menus {
    world: Arc<FixtureWorld>,
    items: Mutex<Vec<MenuItem>>,
    reads: AtomicUsize,
    front: Mutex<Option<AppId>>,
    delay: Mutex<Duration>,
    /// Menus cannot be read while set.
    unreadable: std::sync::atomic::AtomicBool,
}

impl AxSource for Menus {
    fn trusted(&self) -> bool {
        self.world.trusted()
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        match self.front.lock().unwrap().clone() {
            Some(a) => Ok(a),
            None => self.world.frontmost(),
        }
    }
    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        self.world.snapshot(app)
    }
    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        self.world.subscribe(app)
    }
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        self.world.running(app)
    }
    fn menus(&self, _app: &AppId) -> Result<Vec<MenuItem>, AxError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(AxError::Platform("menus".into()));
        }
        std::thread::sleep(*self.delay.lock().unwrap());
        Ok(self.items.lock().unwrap().clone())
    }
}

/// Answers every prompt the same way and keeps what it was asked.
struct Yes {
    yes: bool,
    asked: Mutex<Vec<(String, Vec<String>)>>,
}

impl Confirmer for Yes {
    fn confirm(&self, d: &str, g: &GateDecision) -> bool {
        self.asked
            .lock()
            .unwrap()
            .push((d.to_owned(), g.reasons.clone()));
        self.yes
    }
}

/// Picks nothing and keeps the options it was given.
#[derive(Default)]
struct Seen(Mutex<Vec<Vec<RoutineOption>>>);

impl RoutinePicker for Seen {
    fn pick(
        &self,
        _request: &str,
        options: &[RoutineOption],
        _cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        self.0.lock().unwrap().push(options.to_vec());
        Ok(RoutinePick::default())
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    source: Arc<Menus>,
    loader: Arc<FixtureLoader>,
    version: Arc<Mutex<String>>,
    seen: Arc<Seen>,
    prompt: Arc<Yes>,
}

fn harness(tweak: impl FnOnce(&mut reflex_app::Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let confirmer = Arc::new(Yes {
        yes: true,
        asked: Mutex::new(Vec::new()),
    });
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        confirmer.clone(),
        recorder.clone(),
    )
    .unwrap();
    let source = Arc::new(Menus {
        world: world.clone(),
        items: Mutex::new(fixture_menus()),
        reads: AtomicUsize::new(0),
        front: Mutex::new(None),
        delay: Mutex::new(Duration::ZERO),
        unreadable: std::sync::atomic::AtomicBool::new(false),
    });
    let loader = Arc::new(FixtureLoader::new().unwrap());
    let version = Arc::new(Mutex::new("1.0".to_string()));
    let v = version.clone();
    let version_of: VersionOf = Arc::new(move |_| Some(v.lock().unwrap().clone()));
    let seen = Arc::new(Seen::default());
    parts.loader = loader.clone();
    parts.source = source.clone();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.picker = Some(seen.clone());
    parts.menus = MenuParts {
        enabled: true,
        background: false,
        version: Some(version_of),
    };
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        events,
        world,
        recorder,
        source,
        loader,
        version,
        seen,
        prompt: confirmer,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.session.handle(Input::Typed(text.into()));
    }
    fn asked(&self) -> Vec<(String, Vec<String>)> {
        self.prompt.asked.lock().unwrap().clone()
    }
    fn reads(&self) -> usize {
        self.source.reads.load(Ordering::SeqCst)
    }
    fn pressed(&self) -> Vec<String> {
        self.world
            .action_log()
            .into_iter()
            .filter_map(|e| match e.action {
                StepAction::Press(c) => Some(c),
                _ => None,
            })
            .collect()
    }
    fn last_request(&self) -> reflex_types::RequestRecord {
        self.recorder.requests().last().cloned().expect("a record")
    }
    fn offered(&self) -> Vec<String> {
        self.seen
            .0
            .lock()
            .unwrap()
            .last()
            .map(|o| o.iter().map(|x| x.id.as_str().to_owned()).collect())
            .unwrap_or_default()
    }
}

const FOCUS: &str = "focus search field";
const FOCUS_ID: &str = "menu.fixture.edit.focus_search_field";

#[test]
fn no_match_reads_the_menus_matches_again_and_runs_the_shortcut() {
    let mut h = harness(|_| {});
    h.typed(FOCUS);
    assert_eq!(h.reads(), 1, "{:?}", h.events.lock().unwrap());
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
    let r = h.last_request();
    assert!(r.ok, "{r:?}");
    assert_eq!(r.tier, Tier::Reflex, "matched at tier 1 the second time");
    assert_eq!(r.routine.as_ref().map(|x| x.as_str()), Some(FOCUS_ID));
    assert_eq!(r.route.as_deref(), Some("ui#0"), "the shortcut route");
    assert!(h.seen.0.lock().unwrap().is_empty(), "no model pick");
    // A quick scan says nothing.
    assert!(!h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Notice(n) if n.contains("menus"))));
}

#[test]
fn a_slow_read_says_so() {
    let mut h = harness(|_| {});
    *h.source.delay.lock().unwrap() = Duration::from_millis(450);
    h.typed(FOCUS);
    assert!(h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Notice(n) if n == "Reading Fixture's menus\u{2026}")));
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
}

#[test]
fn the_second_request_reads_nothing() {
    let mut h = harness(|_| {});
    h.typed(FOCUS);
    h.typed(FOCUS);
    h.typed("do a barrel roll");
    assert_eq!(h.reads(), 1);
    assert_eq!(h.pressed().len(), 2);
}

#[test]
fn a_new_version_is_read_again() {
    let mut h = harness(|_| {});
    h.typed(FOCUS);
    assert_eq!(h.reads(), 1);
    *h.version.lock().unwrap() = "2.0".into();
    // The app's menus changed with the update.
    h.source
        .items
        .lock()
        .unwrap()
        .push(item(&["View", "Show Ruler"], Some("cmd+r")));
    h.typed("show ruler");
    assert_eq!(h.reads(), 2, "rescanned");
    assert_eq!(h.pressed().last().map(String::as_str), Some("cmd+r"));
    assert_eq!(
        h.loader.menu_scan_state("fixture").unwrap().unwrap().0,
        "2.0"
    );
}

#[test]
fn unsafe_items_never_run_and_are_never_offered() {
    let mut h = harness(|_| {});
    h.typed("delete contact");
    h.typed("erase everything");
    assert_eq!(h.reads(), 1);
    assert!(h.pressed().is_empty(), "{:?}", h.pressed());
    let store = h.loader.load().unwrap().store;
    let all = store.all_routines(None).unwrap();
    assert!(all.iter().any(|r| r.id.as_str() == FOCUS_ID));
    for r in all.iter().filter(|r| r.id.as_str().starts_with("menu.")) {
        assert!(
            !r.id.as_str().contains("delete") && !r.id.as_str().contains("erase"),
            "{}",
            r.id
        );
    }
    let offered = h.offered();
    assert!(!offered.is_empty());
    assert!(
        offered
            .iter()
            .filter(|id| id.starts_with("menu."))
            .all(|id| !id.contains("delete") && !id.contains("erase")),
        "{offered:?}"
    );
}

#[test]
fn the_pick_list_holds_this_apps_menu_routines_only() {
    let mut h = harness(|_| {});
    // Another app's menu routines are in the store too.
    let other = reflex_store::InstalledApp {
        name: "Other".into(),
        bundle_id: "com.example.other".into(),
        path: Default::default(),
    };
    let made = reflex_store::menu_routines_with_skipped(
        &other,
        &[item(&["View", "Zoom Out"], Some("cmd+-"))],
    );
    h.loader
        .add_menu_scan("com.example.other", "1", &made)
        .unwrap();
    h.typed("make the text bigger");
    assert_eq!(h.reads(), 1);
    let offered = h.offered();
    assert!(offered.len() <= reflex_app::pick::MAX_ROUTINE_OPTIONS);
    assert!(
        offered.iter().any(|id| id == "menu.fixture.view.zoom_in"),
        "{offered:?}"
    );
    assert!(
        !offered
            .iter()
            .any(|id| id.starts_with("menu.com.example.other")),
        "{offered:?}"
    );
    // Hand-written routines that share a word come first.
    let first_menu = offered.iter().position(|id| id.starts_with("menu."));
    assert!(first_menu.is_some());
}

#[test]
fn nothing_is_read_when_the_request_matched_directly() {
    let mut h = harness(|_| {});
    h.typed("mute fixture");
    assert!(h.last_request().ok);
    assert_eq!(h.reads(), 0);
}

#[test]
fn reflex_itself_is_never_read() {
    let mut h = harness(|_| {});
    *h.source.front.lock().unwrap() = Some(AppId::from("dev.reflex.app"));
    h.typed(FOCUS);
    assert_eq!(h.reads(), 0);
    assert!(h.pressed().is_empty());
}

#[test]
fn a_dry_run_reads_and_shows_but_sends_nothing() {
    let mut h = harness(|p| p.mode = ExecMode::DryRun);
    h.typed(FOCUS);
    assert_eq!(h.reads(), 1);
    assert!(h.world.action_log().is_empty());
    assert_eq!(
        h.last_request().routine.as_ref().map(|x| x.as_str()),
        Some(FOCUS_ID)
    );
}

#[test]
fn the_frontmost_app_is_read_in_the_background_at_start() {
    let mut h = harness(|p| p.menus.background = true);
    let until = Instant::now() + Duration::from_secs(5);
    while h.loader.menu_scan_state("fixture").unwrap().is_none() {
        assert!(Instant::now() < until, "no background scan");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.reads(), 1);
    h.typed(FOCUS);
    assert_eq!(h.reads(), 1, "already read: nothing on the request path");
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
}

#[test]
fn a_menu_records_names_its_item_by_the_routine_id_only() {
    let mut h = harness(|_| {});
    h.typed("toggle hidden panel");
    let r = h.last_request();
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some("menu.fixture.view.toggle_hidden_panel")
    );
    let actions = h.recorder.records();
    assert!(!actions.is_empty());
    for a in &actions {
        let json = serde_json::to_string(a).unwrap();
        assert!(!json.contains("Toggle Hidden Panel"), "{json}");
    }
    assert!(actions.iter().any(|a| matches!(
        &a.action,
        StepAction::AxPress(s) if s.title.as_deref() == Some(reflex_app::record::MENU_ITEM_MARK)
    )));
}

#[test]
fn the_menus_command_reads_and_forgets() {
    let world = Arc::new(FixtureWorld::new());
    let source = Arc::new(Menus {
        world,
        items: Mutex::new(fixture_menus()),
        reads: AtomicUsize::new(0),
        front: Mutex::new(None),
        delay: Mutex::new(Duration::ZERO),
        unreadable: std::sync::atomic::AtomicBool::new(false),
    });
    let loader = Arc::new(FixtureLoader::new().unwrap());
    loader.load().unwrap();
    let scanner = reflex_app::menus::MenuScanner::new(loader.clone(), source.clone(), None);
    let installed = vec![reflex_store::InstalledApp {
        name: "Fixture".into(),
        bundle_id: "fixture".into(),
        path: Default::default(),
    }];
    let run = |args: &[&str]| {
        let mut out = Vec::new();
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        reflex_app::cli::menus_command(&scanner, &installed, source.as_ref(), &args, &mut out)
            .map(|()| String::from_utf8(out).unwrap())
    };
    let out = run(&["Fixture"]).unwrap();
    assert!(
        out.starts_with("Fixture: 5 menu items read, 3 routines stored (2 with a shortcut) in "),
        "{out}"
    );
    assert!(out.contains("Edit > Delete Contact: "), "{out}");
    assert!(out.contains("unsafe (destroy: erase)"), "{out}");
    let routines = loader.load().unwrap().store.all_routines(None).unwrap();
    // The 3 scanned items, and the 7 standard window commands a scanned
    // app gets (reflex_store::standard_window_routines).
    assert_eq!(
        reflex_app::cli::menu_counts(&routines),
        vec![("fixture".to_string(), 10)]
    );
    assert_eq!(
        run(&["forget", "fixture"]).unwrap(),
        "Forgot the menu routines of Fixture\n"
    );
    assert!(run(&["forget", "fixture"]).is_err());
    assert!(run(&["Nothing Like It"]).is_err());
    assert!(run(&["dev.reflex.app"]).is_err());
    let routines = loader.load().unwrap().store.all_routines(None).unwrap();
    assert!(reflex_app::cli::menu_counts(&routines).is_empty());
}

#[test]
fn with_menus_off_nothing_is_read_and_a_stored_menu_routine_is_never_used() {
    // Stored by an earlier scan.
    let loader = Arc::new(FixtureLoader::new().unwrap());
    loader.load().unwrap();
    let fixture = reflex_store::InstalledApp {
        name: "Fixture".into(),
        bundle_id: "fixture".into(),
        path: Default::default(),
    };
    let made = reflex_store::menu_routines_with_skipped(&fixture, &fixture_menus());
    assert!(loader.add_menu_scan("fixture", "1.0", &made).unwrap() > 0);
    let l = loader.clone();
    let mut h = harness(move |p| {
        p.loader = l;
        p.menus = MenuParts::default();
    });
    h.typed(FOCUS);
    h.typed("make the text bigger");
    assert_eq!(h.reads(), 0, "nothing read");
    assert!(h.pressed().is_empty());
    assert_ne!(
        h.recorder.requests()[0]
            .routine
            .as_ref()
            .map(|r| r.as_str()),
        Some(FOCUS_ID)
    );
    assert!(
        !h.offered().iter().any(|id| id.starts_with("menu.")),
        "{:?}",
        h.offered()
    );
}

#[test]
fn a_menu_item_asks_on_first_use_and_a_yes_is_remembered() {
    let memory = Arc::new(reflex_app::confirms::ConfirmMemory::in_memory());
    let m = memory.clone();
    let mut h = harness(move |p| p.confirm_memory = Some(m));
    h.typed(FOCUS);
    let asked = h.asked();
    assert_eq!(asked.len(), 1, "{:?}", h.events.lock().unwrap());
    assert_eq!(
        asked[0].0,
        "Run Fixture's menu item \u{201c}Focus Search Field\u{201d}?"
    );
    assert_eq!(asked[0].1, vec!["declared:menu".to_string()]);
    assert_eq!(h.pressed().len(), 1);
    let kept = memory.list();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].routine.as_str(), FOCUS_ID);
    h.typed(FOCUS);
    assert_eq!(h.asked().len(), 1, "remembered: no prompt");
    assert_eq!(h.pressed().len(), 2);
}

#[test]
fn a_no_to_a_menu_item_is_not_remembered() {
    let memory = Arc::new(reflex_app::confirms::ConfirmMemory::in_memory());
    let m = memory.clone();
    let world = Arc::new(FixtureWorld::new());
    let prompt = Arc::new(Yes {
        yes: false,
        asked: Mutex::new(Vec::new()),
    });
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        prompt.clone(),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    parts.source = Arc::new(Menus {
        world: world.clone(),
        items: Mutex::new(fixture_menus()),
        reads: AtomicUsize::new(0),
        front: Mutex::new(None),
        delay: Mutex::new(Duration::ZERO),
        unreadable: std::sync::atomic::AtomicBool::new(false),
    });
    parts.loader = Arc::new(FixtureLoader::new().unwrap());
    parts.confirm_memory = Some(m);
    parts.menus = MenuParts {
        enabled: true,
        background: false,
        version: None,
    };
    let mut session = Session::new(parts, Arc::new(|_| {})).unwrap();
    session.handle(Input::Typed(FOCUS.into()));
    session.handle(Input::Typed(FOCUS.into()));
    assert_eq!(prompt.asked.lock().unwrap().len(), 2, "asked again");
    assert!(memory.list().is_empty());
    assert!(
        !world
            .action_log()
            .iter()
            .any(|e| matches!(e.action, StepAction::Press(_) | StepAction::AxPress(_))),
        "declined: nothing pressed: {:?}",
        world.action_log()
    );
}

#[test]
fn the_pick_never_sees_an_item_without_a_shortcut() {
    let mut h = harness(|_| {});
    h.typed("make the text bigger");
    let offered = h.offered();
    assert!(offered.iter().any(|id| id == "menu.fixture.view.zoom_in"));
    assert!(
        !offered.iter().any(|id| id.contains("toggle_hidden_panel")),
        "{offered:?}"
    );
}

#[test]
fn a_bare_menu_command_does_not_match_with_another_app_in_front() {
    let mut h = harness(|_| {});
    // Read with the fixture in front, and run.
    h.typed(FOCUS);
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
    // Another app in front: the fixture's menu command, said bare, is not
    // run (nor read again).
    *h.source.front.lock().unwrap() = Some(AppId::from("com.example.other"));
    h.typed(FOCUS);
    assert_eq!(
        h.pressed(),
        vec!["cmd+k".to_string()],
        "nothing more pressed"
    );
    let r = h.last_request();
    assert_ne!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some(FOCUS_ID),
        "{r:?}"
    );
}

#[test]
fn a_menu_command_naming_its_app_matches_from_anywhere() {
    // The fixture as an installed app, so the matcher knows its spoken
    // name ("fixture") as it knows every installed app's.
    let loader =
        Arc::new(
            FixtureLoader::new()
                .unwrap()
                .with_installed(vec![reflex_store::InstalledApp {
                    name: "Fixture".into(),
                    bundle_id: "fixture".into(),
                    path: "/Applications/Fixture.app".into(),
                }]),
        );
    let mut h = harness(move |p| p.loader = loader);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1);
    *h.source.front.lock().unwrap() = Some(AppId::from("com.example.other"));
    h.typed(&format!("{FOCUS} in fixture"));
    let r = h.last_request();
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some(FOCUS_ID),
        "{r:?}"
    );
    assert_eq!(h.pressed().len(), 2);
}

#[test]
fn an_updated_app_holds_its_commands_back_until_checked_again() {
    let mut h = harness(|_| {});
    h.typed(FOCUS);
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
    // The app is updated and its menus cannot be read just now: the
    // command scanned on the old version does not run, and says why.
    *h.version.lock().unwrap() = "2.0".into();
    h.source.unreadable.store(true, Ordering::SeqCst);
    h.events.lock().unwrap().clear();
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1, "not run again");
    let failed = h.events.lock().unwrap().iter().rev().find_map(|e| match e {
        UiEvent::Status(reflex_app::Status::Failed(f)) => Some(f.clone()),
        _ => None,
    });
    assert_eq!(
        failed.as_deref(),
        Some("Fixture was updated; checking this command again")
    );
}

/// The fixture store, whose routine list fails while `fail` is set: the
/// matcher cannot be rebuilt.
struct FlakyStore {
    inner: Arc<dyn reflex_types::Store>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

type SR<T> = Result<T, reflex_types::StoreError>;

impl reflex_types::Store for FlakyStore {
    fn put_routine(&self, r: &reflex_types::Routine) -> SR<()> {
        self.inner.put_routine(r)
    }
    fn routine(&self, id: &reflex_types::RoutineId) -> SR<Option<reflex_types::Routine>> {
        self.inner.routine(id)
    }
    fn routines(&self, s: Option<reflex_types::Status>) -> SR<Vec<reflex_types::Routine>> {
        self.inner.routines(s)
    }
    fn delete_routine(&self, id: &reflex_types::RoutineId) -> SR<bool> {
        self.inner.delete_routine(id)
    }
    fn all_routines(&self, s: Option<reflex_types::Status>) -> SR<Vec<reflex_types::Routine>> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(reflex_types::StoreError::Invalid(
                "broken for the test".into(),
            ));
        }
        self.inner.all_routines(s)
    }
    fn set_status(&self, id: &reflex_types::RoutineId, s: reflex_types::Status) -> SR<()> {
        self.inner.set_status(id, s)
    }
    fn set_promotion(&self, id: &reflex_types::RoutineId, p: reflex_types::Promotion) -> SR<()> {
        self.inner.set_promotion(id, p)
    }
    fn record_run(&self, id: &reflex_types::RoutineId, ok: bool, ms: u64) -> SR<()> {
        self.inner.record_run(id, ok, ms)
    }
    fn put_entity(&self, e: &reflex_types::Entity) -> SR<()> {
        self.inner.put_entity(e)
    }
    fn find_entities(
        &self,
        name: &str,
        app: Option<&AppId>,
        kind: Option<reflex_types::SlotType>,
    ) -> SR<Vec<reflex_types::Entity>> {
        self.inner.find_entities(name, app, kind)
    }
    fn entities(&self) -> SR<Vec<reflex_types::Entity>> {
        self.inner.entities()
    }
    fn touch_entity(&self, e: &reflex_types::Entity, when: &str) -> SR<()> {
        self.inner.touch_entity(e, when)
    }
    fn put_app_map(&self, m: &reflex_types::AppMap) -> SR<()> {
        self.inner.put_app_map(m)
    }
    fn app_map(&self, app: &AppId) -> SR<Option<reflex_types::AppMap>> {
        self.inner.app_map(app)
    }
    fn app_maps(&self) -> SR<Vec<reflex_types::AppMap>> {
        self.inner.app_maps()
    }
    fn plan_backend(&self, app: &AppId) -> SR<Option<reflex_types::PlanBackend>> {
        self.inner.plan_backend(app)
    }
    fn set_plan_backend(&self, app: &AppId, b: reflex_types::PlanBackend) -> SR<()> {
        self.inner.set_plan_backend(app, b)
    }
    fn put_url_schemes(&self, bundle_id: &str, schemes: &[String]) -> SR<()> {
        self.inner.put_url_schemes(bundle_id, schemes)
    }
    fn apps_for_scheme(&self, scheme: &str) -> SR<Vec<String>> {
        self.inner.apps_for_scheme(scheme)
    }
}

/// The fixture loader, whose version notes fail while `fail_note` is set,
/// and whose store's routine list fails while `fail_rebuild` is set.
struct Flaky {
    inner: FixtureLoader,
    fail_note: std::sync::atomic::AtomicBool,
    fail_rebuild: Arc<std::sync::atomic::AtomicBool>,
}

impl StoreLoader for Flaky {
    fn load(&self) -> Result<reflex_app::session::Loaded, String> {
        let mut loaded = self.inner.load()?;
        loaded.store = Arc::new(FlakyStore {
            inner: loaded.store,
            fail: self.fail_rebuild.clone(),
        });
        Ok(loaded)
    }
    fn store(&self) -> Option<Arc<dyn reflex_types::Store>> {
        self.inner.store()
    }
    fn menu_scan_state(&self, b: &str) -> Result<Option<(String, u64)>, String> {
        self.inner.menu_scan_state(b)
    }
    fn add_menu_scan(
        &self,
        b: &str,
        v: &str,
        scan: &reflex_store::MenuRoutines,
    ) -> Result<usize, String> {
        self.inner.add_menu_scan(b, v, scan)
    }
    fn forget_menu_routines(&self, b: &str) -> Result<bool, String> {
        self.inner.forget_menu_routines(b)
    }
    fn note_app_version(
        &self,
        b: &str,
        v: &str,
    ) -> Result<Option<reflex_store::VersionChange>, String> {
        if self.fail_note.load(Ordering::SeqCst) {
            return Err("the store refused".into());
        }
        self.inner.note_app_version(b, v)
    }
    fn installed_apps(&self) -> Vec<reflex_store::InstalledApp> {
        self.inner.installed_apps()
    }
}

fn flaky() -> Arc<Flaky> {
    Arc::new(Flaky {
        inner: FixtureLoader::new().unwrap(),
        fail_note: std::sync::atomic::AtomicBool::new(false),
        fail_rebuild: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    })
}

impl H {
    fn failed(&self) -> Option<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                UiEvent::Status(reflex_app::Status::Failed(f)) => Some(f.clone()),
                _ => None,
            })
    }
}

impl H {
    fn ran_on_the_new_scan(&self, loader: &Flaky) {
        assert_eq!(h_pressed(self), 2, "{:?}", self.events.lock().unwrap());
        assert!(self.last_request().ok);
        assert_eq!(loader.menu_scan_state("fixture").unwrap().unwrap().0, "2.0");
    }
}

fn h_pressed(h: &H) -> usize {
    h.pressed().len()
}

const UNCHECKED: &str =
    "Fixture was updated and its commands could not be checked again; nothing sent, try again";

#[test]
fn a_version_the_store_refuses_to_note_holds_the_app_back_and_is_tried_again() {
    let f = flaky();
    let l = f.clone();
    let mut h = harness(move |p| p.loader = l);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1);
    // Updated, and the store refuses the new version: the command checked
    // on the old one is not run.
    *h.version.lock().unwrap() = "2.0".into();
    f.fail_note.store(true, Ordering::SeqCst);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1, "not run");
    assert_eq!(h.failed().as_deref(), Some(UNCHECKED));
    // Refused again while the store refuses: the version is never taken
    // as handled.
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1, "still not run");
    // The store works again: the next request notes it, holds the
    // command back, reads the menus of the new version and runs it.
    f.fail_note.store(false, Ordering::SeqCst);
    h.typed(FOCUS);
    h.ran_on_the_new_scan(&f);
}

#[test]
fn a_rebuild_that_fails_after_the_note_holds_the_app_back_and_is_tried_again() {
    let f = flaky();
    let l = f.clone();
    let mut h = harness(move |p| p.loader = l);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1);
    *h.version.lock().unwrap() = "2.0".into();
    f.fail_rebuild.store(true, Ordering::SeqCst);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1, "not run on the old matcher");
    assert_eq!(h.failed().as_deref(), Some(UNCHECKED));
    // The store already holds the version: the rebuild is still tried at
    // the next request, which then checks the command again and runs it.
    f.fail_rebuild.store(false, Ordering::SeqCst);
    h.typed(FOCUS);
    h.ran_on_the_new_scan(&f);
}

#[test]
fn a_routine_for_an_updated_app_in_the_background_is_held_back() {
    let loader =
        Arc::new(
            FixtureLoader::new()
                .unwrap()
                .with_installed(vec![reflex_store::InstalledApp {
                    name: "Fixture".into(),
                    bundle_id: "fixture".into(),
                    path: "/Applications/Fixture.app".into(),
                }]),
        );
    let mut h = harness(move |p| p.loader = loader);
    h.typed(FOCUS);
    assert_eq!(h.pressed().len(), 1);
    // Another app in front, so the fixture is never noted at the start of
    // a request; the fixture was updated meanwhile.
    *h.source.front.lock().unwrap() = Some(AppId::from("com.example.other"));
    *h.version.lock().unwrap() = "2.0".into();
    h.source.unreadable.store(true, Ordering::SeqCst);
    h.typed(&format!("{FOCUS} in fixture"));
    assert_eq!(h.pressed().len(), 1, "not run");
    assert_eq!(
        h.failed().as_deref(),
        Some("Fixture was updated; checking this command again")
    );
}

#[test]
fn show_me_names_a_menu_command_as_text_and_never_its_position() {
    // The full path stored with the scan ("Edit › Focus Search Field"),
    // even when the shortcut runs.
    let mut h = harness(|p| p.show_me = true);
    h.typed(FOCUS);
    assert_eq!(h.pressed(), vec!["cmd+k".to_string()]);
    let events = h.events.lock().unwrap().clone();
    let menu: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::AnnotateMenu { path, step, total } => Some((path.clone(), *step, *total)),
            _ => None,
        })
        .collect();
    assert_eq!(
        menu,
        vec![(
            vec!["Edit".to_string(), "Focus Search Field".to_string()],
            2,
            2
        )],
        "{events:?}"
    );
    // No position for a menu command, and the annotation is cleared.
    assert!(!events
        .iter()
        .any(|e| matches!(e, UiEvent::Annotate { .. } | UiEvent::Pointer(_))));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, UiEvent::AnnotateClear))
            .count(),
        1
    );
}

#[test]
fn show_me_off_or_a_dry_run_names_no_menu_command() {
    for (show_me, mode) in [(false, ExecMode::Drive), (true, ExecMode::DryRun)] {
        let mut h = harness(|p| {
            p.show_me = show_me;
            p.mode = mode;
        });
        h.typed(FOCUS);
        let events = h.events.lock().unwrap().clone();
        assert!(
            !events.iter().any(|e| matches!(
                e,
                UiEvent::AnnotateMenu { .. } | UiEvent::Annotate { .. } | UiEvent::AnnotateClear
            )),
            "{events:?}"
        );
    }
}
