//! Preferences stated in words (`src/prefs.rs`): "remember that …",
//! "forget that …" and "what do you remember", with no model; nicknames
//! and default apps act where a request names an app; kept in a temporary
//! support folder; a request from the engine socket neither changes nor
//! lists them. The headless fixture world in dry run: nothing is launched.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::events::{RemoteRequest, RemoteWhat};
use reflex_app::prefs::{PreferenceParts, Preferences, PREFERENCES_FILE};
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, UiEvent};
use reflex_store::InstalledApp;
use reflex_types::{Confirmer, ExecMode, GateDecision};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct No;

impl Confirmer for No {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        false
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    _dir: tempfile::TempDir,
    file: PathBuf,
}

fn harness_in(dir: tempfile::TempDir) -> H {
    let world = Arc::new(FixtureWorld::new());
    let mut parts = fixture_parts(
        world,
        ExecMode::DryRun,
        Arc::new(No),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    let app = |n: &str, b: &str| InstalledApp {
        name: n.into(),
        bundle_id: b.into(),
        path: PathBuf::from(format!("{n}.app")),
    };
    parts.loader = Arc::new(FixtureLoader::new().unwrap().with_installed(vec![
        app("Calendar", "com.apple.iCal"),
        app("Spotify", "com.spotify.client"),
        app("Music", "com.apple.Music"),
        app("Safari", "com.apple.Safari"),
        app("Google Chrome", "com.google.Chrome"),
    ]));
    let (prefs, err) = PreferenceParts::in_dir(dir.path());
    assert!(err.is_none());
    parts.preferences = prefs;
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        events,
        file: dir.path().join(PREFERENCES_FILE),
        _dir: dir,
    }
}

fn harness() -> H {
    harness_in(tempfile::tempdir().unwrap())
}

impl H {
    fn typed(&mut self, text: &str) {
        self.events.lock().unwrap().clear();
        self.session.handle(Input::Typed(text.into()));
    }
    fn reply(&self) -> String {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                UiEvent::Reply { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
    fn launches(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Step(s) => s.strip_prefix("would launch ").map(str::to_owned),
                _ => None,
            })
            .collect()
    }
    fn stored(&self) -> Preferences {
        Preferences::load(&self.file).unwrap()
    }
}

#[test]
fn a_nickname_is_remembered_used_listed_and_forgotten() {
    let mut h = harness();
    h.typed("open diary");
    assert!(h.launches().is_empty(), "no app is called that");
    h.typed("remember that call Calendar 'diary'");
    assert_eq!(h.reply(), "OK: \u{201c}diary\u{201d} means Calendar.");
    assert_eq!(
        h.stored().nicknames.get("diary").map(String::as_str),
        Some("com.apple.iCal")
    );
    h.typed("open diary");
    assert_eq!(h.launches(), vec!["com.apple.iCal"]);
    // The words as said are what was heard.
    assert!(h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, UiEvent::Heard { text, .. } if text == "open diary")));
    h.typed("what do you remember");
    assert_eq!(
        h.reply(),
        "I remember: \u{201c}diary\u{201d} means Calendar."
    );
    h.typed("forget that diary means Calendar");
    assert!(h.reply().starts_with("Forgotten"), "{}", h.reply());
    assert!(h.stored().nicknames.is_empty());
    h.typed("open diary");
    assert!(h.launches().is_empty());
}

#[test]
fn a_default_app_is_used_where_the_category_names_an_app() {
    let mut h = harness();
    h.typed("remember that when I say music I mean Spotify");
    assert_eq!(h.reply(), "OK: your music app is Spotify.");
    h.typed("open music");
    assert_eq!(h.launches(), vec!["com.spotify.client"]);
    h.typed("remember that always open links in Safari");
    assert_eq!(h.reply(), "OK: your browser app is Safari.");
    h.typed("open my browser");
    assert_eq!(h.launches(), vec!["com.apple.Safari"]);
    // Changed: the newest wins.
    h.typed("remember that use Google Chrome as my browser");
    h.typed("open the browser");
    assert_eq!(h.launches(), vec!["com.google.Chrome"]);
}

#[test]
fn anything_else_is_kept_as_text_and_an_unknown_app_is_said() {
    let mut h = harness();
    h.typed("remember that I prefer keyboard shortcuts");
    assert_eq!(
        h.reply(),
        "OK, I'll remember: \u{201c}I prefer keyboard shortcuts\u{201d}."
    );
    assert_eq!(h.stored().notes, vec!["I prefer keyboard shortcuts"]);
    h.typed("remember that call Frobnicator 'frob'");
    assert_eq!(
        h.reply(),
        "I can't find an app called frobnicator, so nothing was remembered."
    );
    assert!(h.stored().nicknames.is_empty());
    h.typed("forget that I prefer keyboard shortcuts");
    assert!(h.stored().notes.is_empty());
    h.typed("forget that something never said");
    assert!(h.reply().starts_with("I don't remember"), "{}", h.reply());
}

#[test]
fn what_is_remembered_is_read_again_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let path: PathBuf = dir.path().into();
    {
        let mut h = harness_in(tempfile::TempDir::new_in(&path).unwrap());
        h.typed("remember that diary means Calendar");
        let kept = std::fs::read_to_string(&h.file).unwrap();
        std::fs::write(path.join(PREFERENCES_FILE), kept).unwrap();
    }
    let mut h = harness_in(dir);
    h.typed("open diary");
    assert_eq!(h.launches(), vec!["com.apple.iCal"]);
}

fn remote(text: &str) -> Input {
    Input::Remote(RemoteRequest {
        what: RemoteWhat::Text(text.into()),
        real: false,
        refused: Arc::new(|_| {}),
        withdrawn: Arc::default(),
        started: Arc::new(|| {}),
        declined: Arc::new(|_, _| {}),
    })
}

#[test]
fn a_socket_request_neither_changes_nor_lists_them() {
    let mut h = harness();
    h.typed("remember that call Calendar 'cal'");
    let before = std::fs::read_to_string(&h.file).unwrap();
    for text in [
        "what do you remember",
        "remember that call Safari 'web'",
        "forget that cal means Calendar",
        "forget everything you remember",
    ] {
        h.events.lock().unwrap().clear();
        h.session.handle(remote(text));
        assert_eq!(
            h.reply(),
            reflex_app::session::REMOTE_PREFERENCES_REFUSED,
            "{text}"
        );
        assert!(!h.reply().contains("Calendar"));
    }
    assert_eq!(std::fs::read_to_string(&h.file).unwrap(), before);
}

#[test]
fn an_unreadable_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(PREFERENCES_FILE);
    std::fs::write(&file, "not: [valid\n").unwrap();
    let (parts, err) = PreferenceParts::in_dir(dir.path());
    assert!(err.is_some());
    assert!(parts.path.is_none());
    assert_eq!(
        std::fs::read_to_string(Path::new(&file)).unwrap(),
        "not: [valid\n"
    );
}
