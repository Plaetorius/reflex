//! Everyday commands not tied to one hand-mapped app: switch back, the
//! standard window commands of the app in front, and the web search. Dry
//! runs through the session against the headless fixture world, with a
//! fake source that says which app is in front and which apps run. No real
//! app is read or touched, and nothing is sent.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::everyday::Activations;
use reflex_app::menus::{MenuParts, VersionOf};
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, StoreLoader, UiEvent};
use reflex_store::InstalledApp;
use reflex_types::{
    AppId, AxError, AxEvent, AxSource, AxTree, Confirmer, ExecMode, GateDecision, MenuItem,
    RequestRecord,
};
use std::collections::HashSet;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

const OTHER: &str = "com.example.other";
const BRAVE: &str = "com.brave.Browser";

fn item(path: &[&str], shortcut: Option<&str>) -> MenuItem {
    MenuItem {
        path: path.iter().map(|s| s.to_string()).collect(),
        shortcut: shortcut.map(str::to_owned),
        enabled: true,
    }
}

/// The fixture world, with a front app and running apps the test sets.
struct Source {
    world: Arc<FixtureWorld>,
    front: Mutex<Option<AppId>>,
    running: Mutex<HashSet<String>>,
    items: Mutex<Vec<MenuItem>>,
}

impl AxSource for Source {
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
        if self
            .running
            .lock()
            .unwrap()
            .contains(&app.as_str().to_lowercase())
        {
            return Ok(true);
        }
        self.world.running(app)
    }
    fn menus(&self, _app: &AppId) -> Result<Vec<MenuItem>, AxError> {
        Ok(self.items.lock().unwrap().clone())
    }
}

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    source: Arc<Source>,
    loader: Arc<FixtureLoader>,
}

fn installed() -> Vec<InstalledApp> {
    [("Other", OTHER), ("Brave Browser", BRAVE)]
        .into_iter()
        .map(|(name, bundle)| InstalledApp {
            name: name.into(),
            bundle_id: bundle.into(),
            path: Default::default(),
        })
        .collect()
}

fn harness() -> H {
    harness_with(None)
}

fn harness_with(activations: Option<Arc<Activations>>) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::DryRun,
        Arc::new(Yes),
        recorder.clone(),
    )
    .unwrap();
    let source = Arc::new(Source {
        world: world.clone(),
        front: Mutex::new(None),
        running: Mutex::new(HashSet::new()),
        items: Mutex::new(vec![item(&["Edit", "Focus Search Field"], Some("cmd+k"))]),
    });
    let loader = Arc::new(FixtureLoader::new().unwrap().with_installed(installed()));
    // Brave's menus were read earlier.
    loader.load().unwrap();
    let brave = &installed()[1];
    let made = reflex_store::menu_routines_with_skipped(
        brave,
        &[
            item(&["File", "New Tab"], Some("cmd+t")),
            item(&["File", "New Window"], Some("cmd+n")),
            item(&["File", "Close Tab"], Some("cmd+w")),
            item(&["View", "Go Back"], Some("cmd+[")),
        ],
    );
    loader.add_menu_scan(BRAVE, "1.0", &made).unwrap();
    let version_of: VersionOf = Arc::new(|_| Some("1.0".to_string()));
    parts.loader = loader.clone();
    parts.source = source.clone();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.activations = activations;
    parts.menus = MenuParts {
        enabled: true,
        background: false,
        version: Some(version_of),
    };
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
    }
}

impl H {
    fn front(&self, app: Option<&str>) {
        *self.source.front.lock().unwrap() = app.map(AppId::from);
    }
    fn runs(&self, app: &str) {
        self.source
            .running
            .lock()
            .unwrap()
            .insert(app.to_lowercase());
    }
    fn typed(&mut self, text: &str) -> RequestRecord {
        let before = self.recorder.requests().len();
        self.session.handle(Input::Typed(text.into()));
        let all = self.recorder.requests();
        assert!(all.len() > before, "{text}: no record");
        all.last().cloned().unwrap()
    }
    /// The routine a request ran, as its record names it.
    fn routine(&mut self, text: &str) -> Option<String> {
        self.typed(text)
            .routine
            .as_ref()
            .map(|r| r.as_str().to_owned())
    }
    fn notices(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn switch_back_opens_the_app_that_was_in_front_before() {
    let mut h = harness();
    h.runs(OTHER);
    h.front(Some(OTHER));
    // Nothing was in front before: nothing runs.
    let r = h.typed("switch back");
    assert!(r.routine.is_none(), "{r:?}");
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "no earlier app to switch back to"),
        "{:?}",
        h.notices()
    );
    // The fixture comes to the front; the other app was before it.
    h.front(None);
    for phrase in [
        "switch back",
        "go back",
        "go back to the last app",
        "previous app",
    ] {
        assert_eq!(
            h.routine(phrase).as_deref(),
            Some("open.com.example.other"),
            "{phrase}"
        );
    }
    assert!(h.world.action_log().is_empty(), "a dry run sends nothing");
}

#[test]
fn switch_back_never_launches_an_app_that_is_not_running() {
    let mut h = harness();
    h.front(Some(OTHER));
    h.typed("switch back");
    h.front(None);
    let r = h.typed("switch back");
    assert!(r.routine.is_none(), "{r:?}");
    assert!(!r.ok);
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Other is not running: not switching back"),
        "{:?}",
        h.notices()
    );
}

#[test]
fn switch_back_follows_the_activation_history_once_the_shell_reports_one() {
    let acts = Arc::new(Activations::in_memory());
    let mut h = harness_with(Some(acts.clone()));
    h.runs(OTHER);
    h.runs(BRAVE);
    // As the shell reports them: Other, then Reflex's own pill (skipped),
    // then Brave. No request ran before, so only the history knows.
    acts.record(OTHER, 100);
    acts.record(reflex_app::menus::REFLEX_BUNDLE_ID, 7);
    acts.record(BRAVE, 101);
    h.front(Some(BRAVE));
    assert_eq!(
        h.routine("switch back").as_deref(),
        Some("open.com.example.other")
    );
    assert!(h.world.action_log().is_empty(), "a dry run sends nothing");
}

#[test]
fn a_fed_history_with_no_earlier_app_runs_nothing_even_if_the_session_saw_one() {
    let acts = Arc::new(Activations::in_memory());
    let mut h = harness_with(Some(acts.clone()));
    h.runs(OTHER);
    // The session itself saw Other, then the fixture, in front.
    h.front(Some(OTHER));
    h.typed("switch back");
    h.front(None);
    // The shell reported only one app: the history has nothing earlier.
    acts.record(BRAVE, 101);
    let r = h.typed("switch back");
    assert!(r.routine.is_none() && !r.ok, "{r:?}");
}

#[test]
fn switch_back_from_the_history_never_launches_an_app_that_is_not_running() {
    let acts = Arc::new(Activations::in_memory());
    let mut h = harness_with(Some(acts.clone()));
    // Other was reported, but the system says it no longer runs.
    acts.record(OTHER, 100);
    acts.record(BRAVE, 101);
    h.front(Some(BRAVE));
    let r = h.typed("switch back");
    assert!(r.routine.is_none() && !r.ok, "{r:?}");
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Other is not running: not switching back"),
        "{:?}",
        h.notices()
    );
}

#[test]
fn the_front_apps_own_command_of_the_same_words_wins_over_switch_back() {
    let mut h = harness();
    h.front(Some(OTHER));
    h.typed("previous app");
    h.runs(OTHER);
    h.front(Some(BRAVE));
    // Brave's own "Go Back".
    assert_eq!(
        h.routine("go back").as_deref(),
        Some("menu.com.brave.browser.view.go_back")
    );
    assert_eq!(
        h.routine("switch back").as_deref(),
        Some("open.com.example.other")
    );
}

#[test]
fn window_commands_run_in_the_app_in_front() {
    let mut h = harness();
    // The fixture's menus are read on the first miss; its standard window
    // commands come with them.
    for (phrase, slug) in [
        ("minimize", "minimize"),
        ("minimize window", "minimize"),
        ("hide this", "hide"),
        ("hide window", "hide"),
        ("full screen", "full_screen"),
        ("go full screen", "full_screen"),
    ] {
        // Before the app's menus are read, the global direct route answers
        // (`window.minimize`, `app.hide`); once they are, the app's own
        // standard routine does. Both act on the app in front.
        let got = h.routine(phrase).unwrap_or_default();
        assert!(
            got == format!("menu.fixture.standard.{slug}")
                || got == format!("window.{slug}")
                || got == format!("app.{slug}"),
            "{phrase}: {got}"
        );
    }
    // With Brave in front, the same words are Brave's.
    h.front(Some(BRAVE));
    assert_eq!(
        h.routine("minimize").as_deref(),
        Some("menu.com.brave.browser.standard.minimize")
    );
    assert!(h.world.action_log().is_empty());
}

#[test]
fn a_scanned_new_tab_wins_and_new_tab_in_brave_is_braves() {
    let mut h = harness();
    assert_eq!(
        h.routine("new tab in brave").as_deref(),
        Some("menu.com.brave.browser.file.new_tab")
    );
    h.front(Some(BRAVE));
    assert_eq!(
        h.routine("new tab").as_deref(),
        Some("menu.com.brave.browser.file.new_tab")
    );
    assert_eq!(
        h.routine("new window").as_deref(),
        Some("menu.com.brave.browser.file.new_window")
    );
    let store = h.loader.load().unwrap().store;
    let ids: Vec<String> = store
        .all_routines(None)
        .unwrap()
        .into_iter()
        .map(|r| r.id.as_str().to_owned())
        .collect();
    // `close_window` is not in this list: the standard close keeps a direct
    // first route and asks every time, next to Brave's own menu command.
    for slug in ["new_tab", "new_window", "close_tab"] {
        assert!(
            !ids.contains(&format!("menu.com.brave.browser.standard.{slug}")),
            "{slug}: Brave's own menu covers it"
        );
    }
    assert!(ids.contains(&"menu.com.brave.browser.standard.hide".to_owned()));
}

#[test]
fn close_window_never_quits_an_app_and_close_an_app_is_never_a_window() {
    let mut h = harness();
    h.typed("minimize"); // the fixture's menus are read
    h.runs(OTHER);
    for phrase in ["close window", "close this window", "close tab"] {
        // Shadow: matched and logged, never run; and never a quit.
        let r = h.typed(phrase);
        assert!(r.routine.is_none() && !r.ok, "{phrase}: {r:?}");
    }
    assert!(h.world.action_log().is_empty());
    assert_eq!(
        h.routine("close other").as_deref(),
        Some("quit.com.example.other")
    );
    assert_eq!(
        h.routine("close brave browser").as_deref(),
        Some("quit.com.brave.browser")
    );
}

#[test]
fn search_opens_the_default_browser_on_an_encoded_query() {
    let mut h = harness();
    for phrase in [
        "search for rust tutorials",
        "google rust & co",
        "search the web for flights in paris",
    ] {
        let r = h.typed(phrase);
        assert_eq!(
            r.routine.as_ref().map(|x| x.as_str()),
            Some("web.search"),
            "{phrase}: {r:?} {:?}",
            h.events.lock().unwrap()
        );
    }
    // An app's own search wins.
    assert_eq!(
        h.routine("search for jack in fixture").as_deref(),
        Some("fixture.search_contacts")
    );
    // Naming an app that has no search is not a web search.
    let r = h.typed("search for milk in other");
    assert!(r.routine.is_none() && !r.ok, "{r:?}");
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "not searching the web: the request names Other"),
        "{:?}",
        h.notices()
    );
    assert!(h.world.action_log().is_empty());
}

/// What the shell is sent, in order, as protocol lines (`type` and the
/// one field that matters), statuses other than final ones left out.
fn wire(h: &H) -> Vec<String> {
    h.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let v = serde_json::to_value(reflex_app::protocol::Out::from(e.clone())).ok()?;
            let ty = v["type"].as_str()?.to_owned();
            match ty.as_str() {
                "status" if matches!(e, UiEvent::Status(s) if !s.is_final()) => None,
                "status" => Some(format!("status:{}", v["line"].as_str()?)),
                "heard" | "intended" | "corrected" => Some(format!("{ty}:{}", v["text"].as_str()?)),
                _ => None,
            }
        })
        .collect()
}

#[test]
fn switch_back_reads_back_to_the_app_after_the_words_heard() {
    let acts = Arc::new(Activations::in_memory());
    let mut h = harness_with(Some(acts.clone()));
    h.runs(OTHER);
    acts.record(OTHER, 100);
    acts.record(BRAVE, 101);
    h.front(Some(BRAVE));
    h.events.lock().unwrap().clear();
    h.typed("switch back");
    assert_eq!(
        wire(&h),
        vec![
            "heard:switch back",
            "intended:Back to Other",
            "status:Dry run: Back to Other (not done)",
        ]
    );
}

#[test]
fn an_open_routine_reads_as_the_request_said_it() {
    let mut h = harness();
    h.events.lock().unwrap().clear();
    h.typed("switch to other");
    h.typed("open other");
    let intended: Vec<String> = wire(&h)
        .into_iter()
        .filter(|l| l.starts_with("intended:"))
        .collect();
    assert_eq!(
        intended,
        vec!["intended:Switch to Other", "intended:Open Other"]
    );
}

#[test]
fn every_sentence_reads_as_its_own_command() {
    let loader = FixtureLoader::new().unwrap().with_installed(installed());
    let store = loader.load().unwrap().store;
    let names = reflex_match::plan::AppNames::default();
    let none = reflex_types::SlotValues::default();
    let all = store.all_routines(None).unwrap();
    let said = |id: &str, request: &str| {
        let r = all.iter().find(|r| r.id.as_str() == id).expect(id);
        reflex_app::everyday::sentence(r, &none, &names, request)
    };
    // Routines whose first step opens their app say what they do.
    assert_eq!(
        said("finder.open_downloads", ""),
        "Open my downloads folder"
    );
    assert_eq!(said("mail.new_message", ""), "Write a new email");
    assert_eq!(said("system_settings.sound", ""), "Open sound settings");
    assert_eq!(said("system.mute", "mute"), "Mute");
    assert_eq!(said("window.minimize", "minimize"), "Minimize");
    assert_eq!(said("system.volume_up", "louder"), "Volume up");
    assert!(said("chrome.quit", "").starts_with("Quit "));
    assert!(said("app.hide", "").starts_with("Hide "));
    // No routine but an app's own open routine reads "Open <App>", and
    // every other sentence starts as one of its triggers does.
    for r in &all {
        let s = said(r.id.as_str(), "");
        let id = r.id.as_str();
        if id.starts_with("open.") || id.ends_with(".open") {
            continue;
        }
        let first = s.split_whitespace().next().unwrap_or("").to_lowercase();
        assert!(
            r.triggers
                .iter()
                .any(|t| t.split_whitespace().next() == Some(first.as_str())),
            "{id}: {s:?} does not read as {:?}",
            r.triggers
        );
    }
}

#[test]
fn requests_back_to_back_each_start_at_once() {
    let mut h = harness();
    h.runs(OTHER);
    let start = std::time::Instant::now();
    for text in ["open other", "mute", "switch back"] {
        h.front(Some(OTHER));
        h.typed(text);
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    let lines = wire(&h);
    let heard: Vec<&String> = lines.iter().filter(|l| l.starts_with("heard:")).collect();
    assert_eq!(heard.len(), 3, "{lines:?}");
    let finals = lines.iter().filter(|l| l.starts_with("status:")).count();
    assert_eq!(finals, 3, "each ended before the next began: {lines:?}");
    assert!(
        !h.notices().iter().any(|n| n.contains("in progress")),
        "{:?}",
        h.notices()
    );
}

#[test]
fn window_commands_name_the_app_and_act_on_its_window() {
    // Found in an unattended run: "minimise this <app> window", "put <app>
    // in full screen" and "minimise <app>" reached no routine, and the
    // model's pick asked a question nobody answered.
    let mut h = harness();
    h.runs(BRAVE);
    for (text, routine) in [
        ("minimise this brave browser window", "window.minimize"),
        ("minimise brave browser", "window.minimize"),
        ("put brave browser in full screen", "window.full_screen"),
        (
            "move the brave browser window to the left half",
            "window.left_half",
        ),
        ("maximise brave browser", "window.maximize"),
        ("open a new brave browser window", "window.new_by_menu"),
    ] {
        let r = h.typed(text);
        assert_eq!(
            r.routine.as_ref().map(|x| x.as_str()),
            Some(routine),
            "{text}: {r:?}"
        );
        // The named app's window, not the app in front.
        assert_eq!(r.app.as_ref().map(|a| a.as_str()), Some(BRAVE), "{text}");
    }
    // The app in front when none is named.
    let r = h.typed("snap this window to the right");
    assert_eq!(
        r.routine.as_ref().map(|x| x.as_str()),
        Some("window.right_half")
    );
    assert!(h.world.action_log().is_empty(), "dry runs");
}

#[test]
fn a_window_command_for_an_app_that_does_not_run_opens_nothing() {
    let mut h = harness();
    let r = h.typed("minimise brave browser");
    assert!(r.routine.is_none() && !r.ok, "{r:?}");
    assert_eq!(r.outcome.as_deref(), Some("app_unreachable"));
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Brave Browser is not open."),
        "{:?}",
        h.notices()
    );
}
