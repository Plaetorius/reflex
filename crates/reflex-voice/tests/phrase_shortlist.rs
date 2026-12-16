//! The helper's phrase shortlist and choice rules (`swift/Sources/Phrases.swift`)
//! through `reflex-voice-coreml --shortlist-check`: synthetic text and
//! scores, no model, no audio, no microphone.
//!
//! Needs the built helper (`scripts/build-helper.sh`); without it each test
//! says so on stderr and passes, like the rest of the default suite, which
//! needs no Swift.

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn helper() -> Option<std::path::PathBuf> {
    match reflex_voice::locate::locate_helper() {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("skipped: no speech helper ({e})");
            None
        }
    }
}

fn check(req: Value) -> Option<Value> {
    let mut child = Command::new(helper()?)
        .arg("--shortlist-check")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("helper runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    Some(serde_json::from_slice(&out.stdout).expect("one JSON line"))
}

fn texts(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect()
}

/// About 2000 phrases shaped like the app's list: open, quit, close,
/// switch to, go back to and the bare name for 190 app names, then menu
/// commands "X in App". Among the names, many that look more like "like"
/// or "lag" than "slack" does.
fn app_list() -> Vec<String> {
    let mut names: Vec<String> = [
        "Slack", "Slides", "Time", "Tips", "Linear", "Grave", "Disk", "Lunar", "Cap", "Tab",
        "Pages", "Mail", "Screen", "Clock", "Stocks", "Stickies", "Store", "Brave", "Calendar",
        "Chrome", "Lyft", "Bike", "Lake", "Kite", "Lime", "Loom", "Lobe", "Logic", "Lock", "Look",
        "Lite", "Light", "Line", "Lens", "Lift", "Link", "Lisk", "Slick", "Slate", "Sling",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for i in 0..150 {
        names.push(format!("App{i:03}"));
    }
    let mut out = Vec::new();
    for verb in ["open ", "quit ", "close ", "switch to ", "go back to ", ""] {
        for n in &names {
            out.push(format!("{verb}{}", n.to_lowercase()));
        }
    }
    let mut i = 0;
    while out.len() < 2000 {
        out.push(format!("menu item {i} in app{:03}", i % 150));
        i += 1;
    }
    out
}

#[test]
fn a_heard_verb_keeps_every_phrase_of_that_verb_at_2000_phrases() {
    let list = app_list();
    assert_eq!(list.len(), 2000);
    for heard in ["Close lyke", "Clothes lyke", "Close lark.", "Close a slog."] {
        let Some(r) = check(json!({"phrases": list, "heard": heard})) else {
            return;
        };
        let short = texts(&r, "shortlist");
        let at = short.iter().position(|p| p == "close slack");
        assert!(
            at.is_some(),
            "{heard}: close slack not shortlisted: {short:?}"
        );
        assert!(r["exact"].is_null());
        // The shortlist stays fast at this size (a few ms measured; the
        // bound leaves room for a loaded machine).
        assert!(r["ms"].as_f64().unwrap() < 100.0, "{r}");
    }
    // By text alone (the first 16), "close slack" is not among them for
    // "Close lyke": the verb is what keeps it.
    let r = check(json!({"phrases": list, "heard": "Close lyke"})).unwrap();
    let short = texts(&r, "shortlist");
    assert!(
        !short[..16].contains(&"close slack".to_string()),
        "{short:?}"
    );
    assert!(
        short.len() > 150,
        "every close phrase is in: {}",
        short.len()
    );
}

#[test]
fn one_heard_word_does_not_open_the_verb_group() {
    let Some(r) = check(json!({"phrases": app_list(), "heard": "Clothes."})) else {
        return;
    };
    assert!(texts(&r, "shortlist").len() <= 16, "{r}");
}

#[test]
fn front_phrases_are_always_shortlisted() {
    let Some(r) = check(json!({
        "phrases": app_list(), "front": ["hide slack", "quit slack"], "heard": "Open calendar now",
    })) else {
        return;
    };
    let short = r["shortlist"].as_array().unwrap();
    for p in ["hide slack", "quit slack"] {
        let c = short.iter().find(|c| c["text"] == p).expect(p);
        assert_eq!(c["front"], true);
    }
}

#[test]
fn an_exact_phrase_has_its_one_word_rivals_scored() {
    let list = app_list();
    let Some(r) = check(json!({"phrases": list, "heard": "Open grave."})) else {
        return;
    };
    assert_eq!(r["exact"], "open grave");
    let rivals = texts(&r, "confusable");
    assert!(rivals.contains(&"open brave".to_string()), "{rivals:?}");
    // Rivals differ in one similar word only.
    assert!(!rivals.contains(&"close grave".to_string()));
    assert!(!rivals.contains(&"open slides".to_string()));
    // Context words (yes/no) are never second-guessed.
    let r = check(json!({"phrases": ["yet again", "yes sir"], "context": ["yes", "yes sir"], "heard": "Yes sir."}))
        .unwrap();
    assert_eq!(r["exact"], "yes sir");
    assert!(texts(&r, "confusable").is_empty(), "{r}");
}

#[test]
fn a_rival_replaces_an_exact_phrase_only_by_a_clear_margin() {
    let list = app_list();
    let choose = |brave: f64| {
        check(json!({"phrases": list, "heard": "Open grave.",
            "scores": {"open grave": 0.0, "open brave": brave}}))
        .map(|r| r["chosen"].as_str().unwrap().to_string())
    };
    let Some(c) = choose(-1.11) else {
        return;
    };
    // Measured on real speech: "open brave" scored 1.11 below "open grave".
    assert_eq!(c, "open grave");
    assert_eq!(choose(2.0).unwrap(), "open grave");
    assert_eq!(choose(3.5).unwrap(), "open brave");
}

#[test]
fn front_phrases_win_with_a_smaller_lead_but_never_over_an_exact_phrase() {
    let list = app_list();
    let scores = json!({"close slack": -9.5, "close slides": -14.0, "close time": -15.0});
    let Some(without) = check(json!({"phrases": list, "heard": "Close lark.", "scores": scores}))
    else {
        return;
    };
    assert!(without["chosen"].is_null(), "{without}");
    let with = check(
        json!({"phrases": list, "front": ["close slack"], "heard": "Close lark.", "scores": scores}),
    )
    .unwrap();
    assert_eq!(with["chosen"], "close slack");
    // Far below what was heard, even a front phrase is not taken.
    let far = check(
        json!({"phrases": list, "front": ["close slack"], "heard": "Close lark.",
        "scores": {"close slack": -12.0}}),
    )
    .unwrap();
    assert!(far["chosen"].is_null(), "{far}");
    // A clearly heard other command stays.
    let other = check(
        json!({"phrases": list, "front": ["close slack"], "heard": "Close calendar.",
        "scores": {"close calendar": 0.0, "close slack": 5.0}}),
    )
    .unwrap();
    assert_eq!(other["chosen"], "close calendar");
    // One heard word: no bonus.
    let one = check(
        json!({"phrases": list, "front": ["slack"], "heard": "Lark.",
        "scores": {"slack": -9.5}}),
    )
    .unwrap();
    assert!(one["chosen"].is_null(), "{one}");
}

#[test]
fn a_lone_verb_does_not_get_a_guessed_object() {
    let list = app_list();
    let choose = |time: f64| {
        check(json!({"phrases": list, "heard": "Close.", "scores": {"close time": time, "close tab": time - 4.0}}))
            .map(|r| r["chosen"].as_str().map(String::from))
    };
    let Some(c) = choose(-7.6) else {
        return;
    };
    // Within the general margin of 8, but the object is a guess.
    assert_eq!(c, None);
    assert_eq!(choose(-4.0).unwrap().as_deref(), Some("close time"));
    // A lost first word is not a guess: "slack." may become "close slack".
    let r = check(
        json!({"phrases": ["close slack", "open slack"], "heard": "Slack.",
        "scores": {"close slack": -7.0, "open slack": -12.0}}),
    )
    .unwrap();
    assert_eq!(r["chosen"], "close slack");
}

#[test]
fn a_thin_lead_keeps_what_was_heard() {
    // A misheard command scoring one phrase 1.58 above another, as
    // measured on real speech: neither may replace it.
    let Some(r) = check(json!({"phrases": app_list(), "heard": "Close cram.",
        "scores": {"close screen": -4.68, "close chrome": -6.26}}))
    else {
        return;
    };
    assert!(r["chosen"].is_null(), "{r}");
    assert!((r["lead"].as_f64().unwrap() - 1.58).abs() < 0.01);
}

#[test]
fn short_mode_scores_the_short_commands_and_flags_a_thin_lead() {
    let mut list = app_list();
    list.extend(["go back", "switch back", "mute", "stop"].map(String::from));
    let req = |audio_ms: f64, scores: Value| {
        check(
            json!({"phrases": list, "heard": "Back.", "audio_ms": audio_ms,
            "short_mode_ms": 1200.0, "scores": scores}),
        )
    };
    let Some(r) = req(600.0, json!({"go back": -7.75, "stop": -9.16})) else {
        return;
    };
    assert_eq!(r["short"], true);
    let short = texts(&r, "shortlist");
    // Every phrase of one or two words is in, three-word ones are not.
    for p in ["mute", "stop", "switch back", "close slack"] {
        assert!(short.contains(&p.to_string()), "{p}");
    }
    assert!(!short.contains(&"menu item 1 in app001".to_string()));
    // A lead under 3: nothing chosen, low confidence.
    assert!(r["chosen"].is_null(), "{r}");
    assert_eq!(r["low_confidence"], true);
    let r = req(600.0, json!({"go back": -5.0, "stop": -9.0})).unwrap();
    assert_eq!(r["chosen"], "go back");
    assert_eq!(r["low_confidence"], false);
    // A long press is not short.
    let r = req(1500.0, json!({"go back": -7.75})).unwrap();
    assert_eq!(r["short"], false);
    assert_eq!(r["low_confidence"], false);
}
