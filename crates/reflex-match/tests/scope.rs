//! Plan v2, section 7.4 (matching scope) and section 7.1 (verb frames).
//!
//! Candidates are global routes (system routes, and app-level routines that
//! only launch, bring forward or quit their app), the frontmost app's
//! routines, and routines whose request names their app. With no app in
//! front (a typed request from the command line), only the global ones and
//! those whose request names their app.
mod common;

use common::*;
use reflex_match::{Action, Decision, Matcher};
use reflex_types::{AppId, Tier};
use std::sync::Arc;

fn calendar_apps() -> Matcher {
    with_apps(&[
        ("Calendar", "com.apple.iCal"),
        ("Brave Browser", "com.brave.Browser"),
        ("Obsidian", "md.obsidian"),
        ("Notes", "com.apple.Notes"),
    ])
}

fn says(m: &mut Matcher, front: Option<&str>, text: &str) -> Vec<String> {
    m.set_frontmost_app(front.map(AppId::from));
    fired(&feed(m, &utterance(text)))
}

#[test]
fn an_app_routine_needs_its_app_in_front_or_named() {
    let mut m = calendar_apps();
    let month = "calendar.view_month";
    assert_eq!(says(&mut m, Some("com.apple.iCal"), "month view"), [month]);
    // Another app in front, or none: not a candidate, at any tier.
    assert!(says(&mut m, Some("com.brave.Browser"), "month view").is_empty());
    assert!(says(&mut m, None, "month view").is_empty());
    assert!(says(&mut m, Some("com.brave.Browser"), "today").is_empty());
    // Named by the request: a candidate from any app.
    assert_eq!(
        says(&mut m, Some("com.brave.Browser"), "month view in calendar"),
        [month]
    );
    assert_eq!(
        says(&mut m, None, "show the month view in calendar"),
        [month]
    );
}

#[test]
fn a_trigger_that_names_its_app_is_in_scope_from_anywhere() {
    let mut m = calendar_apps();
    let ds = feed(&mut m, &utterance("new note in obsidian saying hello"));
    assert_eq!(fired(&ds), ["obsidian.new_note_with_text"]);
    m.set_frontmost_app(Some("com.apple.iCal".into()));
    let ds = feed(&mut m, &utterance("new note in obsidian saying hello"));
    assert_eq!(fired(&ds), ["obsidian.new_note_with_text"]);
    // Without the app named, only with it in front.
    assert!(says(&mut m, Some("com.apple.iCal"), "new note saying hello").is_empty());
    assert_eq!(
        says(&mut m, Some("md.obsidian"), "new note saying hello"),
        ["obsidian.new_note_with_text"]
    );
}

#[test]
fn opening_switching_and_quitting_apps_is_global() {
    let mut m = calendar_apps();
    for front in [None, Some("com.brave.Browser")] {
        assert_eq!(says(&mut m, front, "open calendar"), ["calendar.open"]);
        assert_eq!(
            says(&mut m, front, "switch to obsidian"),
            ["open.md.obsidian"]
        );
        assert_eq!(says(&mut m, front, "quit notes"), ["quit.com.apple.notes"]);
    }
}

#[test]
fn system_routes_are_global() {
    let mut m = tier1_only();
    for front in [None, Some("slack")] {
        assert_eq!(says(&mut m, front, "mute the sound"), ["system.mute"]);
        assert_eq!(says(&mut m, front, "scroll down"), ["page.scroll_down"]);
    }
}

#[test]
fn tier2_never_picks_a_routine_out_of_scope() {
    // The model would pick Slack's routine; with Slack neither in front
    // nor named it is not on the shortlist, so nothing fires.
    let decide = |front: Option<&str>| -> Decision {
        let mut m = with_model(Arc::new(Scripted::new("slack.read", 0.97)));
        m.set_frontmost_app(front.map(AppId::from));
        m.on_typed("show me messages from john", T0)
            .unwrap()
            .into_iter()
            .find(|d| d.is_primary())
            .unwrap()
    };
    let d = decide(None);
    assert!(!d.fires(), "{d:#?}");
    let d = decide(Some("slack"));
    assert!(d.fires(), "{d:#?}");
    assert_eq!(d.tier, Tier::Decide);
}

#[test]
fn an_app_named_in_one_clause_counts_for_the_whole_request() {
    let mut m = tier1_only();
    let ds = m.on_typed("open slack and dm john", T0).unwrap();
    assert_eq!(fired(&ds), ["slack.dm"], "{ds:#?}");
    let intents = m.resolve_intents("open slack and dm john").unwrap();
    let ids: Vec<_> = intents.iter().map(|i| i.routine.as_str()).collect();
    assert_eq!(ids, ["slack.open", "slack.dm"]);
    assert!(intents[0].dropped.is_some(), "{intents:#?}");
    assert!(intents[1].dropped.is_none());
}

#[test]
fn a_negation_of_a_routine_out_of_scope_still_matches_nothing() {
    let mut m = calendar_apps();
    for text in ["don't show the month view", "not the month view"] {
        assert!(says(&mut m, None, text).is_empty(), "{text}");
    }
}

#[test]
fn the_undo_of_a_routine_is_found_whatever_is_in_front() {
    let mut m = tier1_only();
    m.set_frontmost_app(Some("settings".into()));
    feed(&mut m, &[partial("turn wifi off", T0)]);
    assert_eq!(
        fired(&m.on_event(&eou(T0 + 60)).unwrap()),
        ["settings.wifi_off"]
    );
    let last = m.on_event(&fin("turn wifi on", T0 + 300)).unwrap();
    assert!(any(&last, |a| matches!(
        a,
        Action::Correct { undo: Some(u), .. } if u.routine.as_str() == "settings.wifi_on"
    )));
}

/// Section 7.1: the frames required by the plan ship, with the object
/// types of `open`.
#[test]
fn the_required_frames_ship() {
    use reflex_types::ObjectType::*;
    let frames = reflex_match::default_frames();
    for verb in [
        "open",
        "show",
        "switch to",
        "close",
        "quit",
        "search",
        "find",
        "play",
        "pause",
        "type",
        "message",
        "send",
        "reply",
        "delete",
    ] {
        assert!(frames.iter().any(|f| f.verb == verb), "{verb}");
    }
    let open = frames.iter().find(|f| f.verb == "open").unwrap();
    for o in [App, Conversation, Tab, File, Folder, Url, SettingsPane] {
        assert!(open.objects.contains(&o), "{o:?}");
    }
}

/// Section 7.1: an utterance that ends with a required slot empty asks
/// for that slot only, and nothing runs.
#[test]
fn a_required_slot_left_empty_is_asked_for_only() {
    let mut m = tier1_only();
    m.set_frontmost_app(Some("slack".into()));
    for (text, slot, routine) in [
        ("dm", "person", Some("slack.dm")),
        ("send a message to", "person", Some("slack.dm")),
        ("message", "person", None),
        ("search for", "query", None),
        ("type", "text", None),
        ("open the", "object", None),
        ("google", "query", None),
    ] {
        let ds: Vec<Decision> = m
            .on_typed(text, T0)
            .unwrap()
            .into_iter()
            .filter(|d| d.is_primary())
            .collect();
        assert!(fired(&ds).is_empty(), "{text}: {ds:#?}");
        let [d] = ds.as_slice() else {
            panic!("{text}: {ds:#?}")
        };
        assert!(
            matches!(&d.action, Action::Ask { slot: s, heard: None, .. } if s == slot),
            "{text}: {d:#?}"
        );
        if let Some(r) = routine {
            assert_eq!(d.routine.as_ref().map(|r| r.as_str()), Some(r), "{text}");
        }
    }
    // A slot whose spec says `missing: fail` is not asked for: the
    // routine does not match.
    m.set_frontmost_app(Some("safari".into()));
    let ds = m.on_typed("search the web for", T0).unwrap();
    assert!(fired(&ds).is_empty(), "{ds:#?}");
    assert!(!ds.iter().any(|d| d
        .routine
        .as_ref()
        .is_some_and(|r| r.as_str() == "safari.search")));
    // A frame without a required slot asks for nothing.
    let ds = m.on_typed("pause", T0).unwrap();
    assert!(!any(&ds, |a| matches!(a, Action::Ask { .. })), "{ds:#?}");
}

/// A trigger that names its app in the other number (`apple note` of
/// Apple Notes) names the app when the request fits it; a generic `note`
/// never does.
#[test]
fn a_trigger_naming_its_app_in_the_other_number_is_in_scope() {
    let mut m = calendar_apps();
    let notes = "notes.new_note_with_text";
    for front in [None, Some("com.brave.Browser")] {
        for text in [
            "new apple note saying hello",
            "write hello in a new apple note",
        ] {
            assert_eq!(says(&mut m, front, text), [notes], "{front:?} {text}");
        }
        // No app named: not Notes' routine.
        assert!(
            !says(&mut m, front, "new note saying hello").contains(&notes.to_owned()),
            "{front:?}"
        );
    }
}
