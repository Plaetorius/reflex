//! The Settings window's changes, engine side: each key written to a
//! temporary `config.yaml` with its comments kept, refused when the file is
//! broken or the value is wrong, and applied to the running session. No
//! test reads or writes the user's own support folder.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::config::{Config, DEFAULT_FILE};
use reflex_app::record::LogTextSwitch;
use reflex_app::settings::{
    persist, Change, FallbackSwap, Refused, SessionSetting, SettingsHost, Values,
};
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::{PlannerConfig, ScriptedProvider, TextPlanner, Turn};
use reflex_types::{Confirmer, ExecMode, GateDecision, Recorder, RequestRecord};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn temp_config(text: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

fn host(path: &Path) -> SettingsHost {
    let config =
        Config::parse(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or_default();
    SettingsHost {
        config_path: Some(path.to_owned()),
        values: Values::from(&config),
        config: config.clone(),
        fallback_config: config.fallback.clone(),
        log_text: Some(Arc::new(AtomicBool::new(config.log_text))),
        keep_audio: None,
        mic_muted: None,
        hands_free: None,
        build_fallback: None,
        recordings: Box::new(|| Some(3)),
        spend: Box::new(|| Some((0.25, 1.5))),
    }
}

/// The lines that differ between two texts of the same length in lines.
fn changed_lines(a: &str, b: &str) -> Vec<(String, String)> {
    assert_eq!(
        a.lines().count(),
        b.lines().count(),
        "no line added or lost"
    );
    a.lines()
        .zip(b.lines())
        .filter(|(x, y)| x != y)
        .map(|(x, y)| (x.to_owned(), y.to_owned()))
        .collect()
}

#[test]
fn each_key_is_written_on_its_own_line_and_everything_else_is_kept() {
    let cases = [
        ("keep_audio", json!(true), "keep_audio: true"),
        ("log_text", json!(false), "log_text: false"),
        ("menus_enabled", json!(true), "  enabled: true"),
        ("fallback_enabled", json!(true), "  provider: anthropic"),
        (
            "confirm_countdown_ms",
            json!(30000),
            "confirm_countdown_ms: 30000",
        ),
    ];
    for (key, value, line) in cases {
        let (_dir, path) = temp_config(DEFAULT_FILE);
        let mut h = host(&path);
        h.set(key, &value).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        let diff = changed_lines(DEFAULT_FILE, &after);
        assert_eq!(diff.len(), 1, "{key}: {diff:?}");
        assert_eq!(diff[0].1, line, "{key}");
        let mut want = Config::default();
        Change::parse(key, &value).unwrap().apply_to(&mut want);
        assert_eq!(Config::parse(&after).unwrap(), want, "{key}");
        let s = h.snapshot();
        let got = serde_json::to_value(&s).unwrap();
        assert_eq!(got[key], value, "{key} is reported: {got}");
        assert_eq!(s.recordings, Some(3));
        assert_eq!(s.spend_today_usd, Some(0.25));
        assert_eq!(s.spend_month_usd, Some(1.5));
    }
}

#[test]
fn a_hand_edited_file_keeps_its_comments_and_an_absent_key_is_added() {
    let text =
        "# mine\ntalk_key: fn   # my key\n\nmenus:\n  # later\n  enabled: false # off for now\n";
    let (_dir, path) = temp_config(text);
    let mut h = host(&path);
    h.set("menus_enabled", &json!(true)).unwrap();
    h.set("log_text", &json!(false)).unwrap();
    h.set("fallback_enabled", &json!(false)).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# mine\ntalk_key: fn   # my key\n\nmenus:\n  # later\n  enabled: true # off for now\n\
         log_text: false\nfallback:\n  provider: none\n"
    );
}

#[cfg(unix)]
#[test]
fn the_file_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, path) = temp_config(DEFAULT_FILE);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    persist(&path, &Change::KeepAudio(true)).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    // No temporary file is left beside it.
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

#[test]
fn an_invalid_file_is_refused_untouched_and_nothing_is_applied() {
    // The session ran in its fail-closed values: no text in the log.
    let broken = "log_text: [not a bool\nkeep_audio: false\n";
    let (_dir, path) = temp_config(broken);
    let flag = Arc::new(AtomicBool::new(false));
    let mut h = SettingsHost {
        log_text: Some(flag.clone()),
        values: Values {
            log_text: false,
            keep_audio: false,
            ..Values::from(&Config::default())
        },
        ..host(&path)
    };
    for (key, value) in [("log_text", json!(true)), ("keep_audio", json!(true))] {
        match h.set(key, &value) {
            Err(Refused::Config(why)) => assert!(why.contains("not valid"), "{why}"),
            other => panic!("{key}: {other:?}"),
        }
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    assert!(!flag.load(Ordering::SeqCst), "log text stays off");
    let s = h.snapshot();
    assert!(!s.log_text && !s.keep_audio);
}

#[test]
fn an_unreadable_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // A folder where the file should be: it cannot be read as text.
    let path = dir.path().join("config.yaml");
    std::fs::create_dir(&path).unwrap();
    let mut h = host(&path);
    assert!(matches!(
        h.set("menus_enabled", &json!(true)),
        Err(Refused::Config(_))
    ));
    assert!(!h.snapshot().menus_enabled);
}

#[test]
fn bad_values_and_unknown_keys_change_nothing() {
    let (_dir, path) = temp_config(DEFAULT_FILE);
    let mut h = host(&path);
    for (key, value) in [
        ("confirm_countdown_ms", json!(2999)),
        ("confirm_countdown_ms", json!(60001)),
        ("confirm_countdown_ms", json!("15000")),
        ("log_text", json!("false")),
        ("menus_enabled", json!(1)),
        ("talk_key", json!("fn")),
    ] {
        match h.set(key, &value) {
            Err(Refused::Bad(why)) => assert!(why.contains("set_setting"), "{why}"),
            other => panic!("{key} {value}: {other:?}"),
        }
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_FILE);
    assert_eq!(h.snapshot().confirm_countdown_ms, 15000);
}

#[test]
fn a_missing_file_is_created_with_the_defaults_then_changed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let mut h = host(&path);
    h.set("keep_audio", &json!(true)).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(changed_lines(DEFAULT_FILE, &after).len(), 1);
}

#[test]
fn log_text_and_countdown_apply_at_once() {
    let (_dir, path) = temp_config(DEFAULT_FILE);
    let mut h = host(&path);
    let flag = h.log_text.clone().unwrap();
    let a = h.set("log_text", &json!(false)).unwrap();
    assert!(!flag.load(Ordering::SeqCst));
    assert!(a.session.is_none());
    let a = h.set("confirm_countdown_ms", &json!(4000)).unwrap();
    assert_eq!(a.countdown_ms, Some(4000));
    assert_eq!(
        a.session,
        Some(Input::Setting(SessionSetting::Countdown(4000)))
    );
    let a = h.set("menus_enabled", &json!(true)).unwrap();
    assert_eq!(a.session, Some(Input::Setting(SessionSetting::Menus(true))));
}

#[test]
fn the_log_text_switch_redacts_from_the_next_record() {
    let log = Arc::new(MemoryRecorder::new());
    let flag = Arc::new(AtomicBool::new(true));
    let r = LogTextSwitch::new(log.clone(), flag.clone());
    let rec = |text: &str| {
        RequestRecord {
        request: text.into(),
        ..serde_json::from_value(json!({"request_id":"r","request":"","tier":"reflex","request_end_unix_ms":1,"ok":true}))
            .unwrap()
    }
    };
    r.record_request(&rec("open notes"));
    flag.store(false, Ordering::SeqCst);
    r.record_request(&rec("send hi to maria"));
    let got: Vec<String> = log.requests().into_iter().map(|r| r.request).collect();
    assert_eq!(got, vec!["open notes".to_owned(), String::new()]);
}

/// Every prompt is a no.
struct No;
impl Confirmer for No {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        false
    }
}

fn session() -> (Session, Arc<Mutex<Vec<UiEvent>>>) {
    let world = Arc::new(FixtureWorld::new());
    let parts = fixture_parts(
        world,
        ExecMode::DryRun,
        Arc::new(No),
        Arc::new(MemoryRecorder::new()),
    )
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let events = events.clone();
        Arc::new(move |e: UiEvent| events.lock().unwrap().push(e))
    };
    (Session::new(parts, sink).unwrap(), events)
}

fn last_status(events: &Arc<Mutex<Vec<UiEvent>>>) -> Option<Status> {
    events.lock().unwrap().iter().rev().find_map(|e| match e {
        UiEvent::Status(s) if s.is_final() => Some(s.clone()),
        _ => None,
    })
}

#[test]
fn the_fallback_is_turned_on_and_off_in_the_running_session() {
    let (mut s, events) = session();
    assert!(!s.has_fallback());
    let provider = ScriptedProvider::new();
    provider.push_turn(Turn::text(
        "{\"action\":{\"press\":\"cmd+k\"}}\n{\"done\":true}\n",
    ));
    let planner = Arc::new(TextPlanner::new(
        Arc::new(provider.clone()),
        PlannerConfig::default(),
    ));
    s.handle(Input::Setting(SessionSetting::Fallback(FallbackSwap {
        planner: Some(planner),
        plan_apps: vec![fixture_app::BUNDLE_ID.into()],
        ..FallbackSwap::default()
    })));
    assert!(s.has_fallback());
    s.handle(Input::Typed("rearrange the zebra sock drawer".into()));
    assert!(provider.commits() >= 1, "the new fallback was asked");
    s.handle(Input::Setting(SessionSetting::Fallback(
        FallbackSwap::default(),
    )));
    assert!(!s.has_fallback());
    s.handle(Input::Typed("rearrange the zebra sock drawer".into()));
    assert_eq!(
        last_status(&events),
        Some(Status::Failed("no match".into()))
    );
}

#[test]
fn menus_are_turned_on_and_off_in_the_running_session() {
    let (mut s, _) = session();
    assert!(!s.menus_enabled());
    s.handle(Input::Setting(SessionSetting::Menus(true)));
    assert!(s.menus_enabled());
    s.handle(Input::Setting(SessionSetting::Menus(false)));
    assert!(!s.menus_enabled());
}
