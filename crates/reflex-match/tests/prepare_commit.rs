//! Amendment 2: prepare on partials, commit once at the end of the
//! utterance or the key release, irreversible waits for the final,
//! corrections and releases, the request-end timestamp.
mod common;

use common::*;
use reflex_match::{Action, Prepare, Stage};

#[test]
fn partials_only_prepare_and_commit_happens_at_end_of_utterance() {
    let mut m = tier1_only();
    let mut early = Vec::new();
    for (i, p) in ["open", "open slack"].iter().enumerate() {
        early.extend(m.on_event(&partial(p, T0 + 40 * i as u64)).unwrap());
    }
    assert!(!early.is_empty(), "partials prepare something");
    for d in &early {
        assert!(
            matches!(d.action, Action::Prepare(_) | Action::Intended { .. }),
            "partial produced {:?}",
            d.action
        );
        assert_eq!(d.request_end_unix_ms, None);
    }
    assert!(any(&early, |a| matches!(
        a,
        Action::Prepare(Prepare::LaunchHidden { bundle_id, .. }) if bundle_id == "com.tinyspeck.slackmacgap"
    )));
    assert!(any(
        &early,
        |a| matches!(a, Action::Intended { sentence } if sentence == "Open Slack")
    ));

    let end = m.on_event(&eou(T0 + 100)).unwrap();
    let fire: Vec<_> = end.iter().filter(|d| d.fires()).collect();
    assert_eq!(fire.len(), 1, "{end:#?}");
    let f = fire[0];
    assert_eq!(f.routine.as_ref().unwrap().as_str(), "slack.open");
    assert_eq!(f.stage, Stage::EndOfUtterance);
    assert_eq!(f.request_end_unix_ms, Some(T0 + 100));
    assert_eq!(f.utterance_start_unix_ms, T0);
    assert!(f.route.is_some(), "commit names the time-to-done route");

    let last = m.on_event(&fin("open slack", T0 + 400)).unwrap();
    assert!(fired(&last).is_empty(), "the final does not fire again");
    assert!(any(&last, |a| *a == Action::Confirmed));
    for d in &last {
        assert_eq!(d.request_end_unix_ms, Some(T0 + 100));
    }
}

#[test]
fn key_release_commits_when_it_comes_first() {
    let mut m = tier1_only();
    m.on_event(&partial("scroll down", T0)).unwrap();
    let at_release = m.on_key_release(T0 + 50).unwrap();
    assert_eq!(fired(&at_release), ["page.scroll_down"]);
    assert!(at_release
        .iter()
        .all(|d| d.request_end_unix_ms == Some(T0 + 50)));
    // The end-of-utterance signal that follows commits nothing more.
    let after = m.on_event(&eou(T0 + 120)).unwrap();
    assert!(fired(&after).is_empty(), "{after:#?}");
    let last = m.on_event(&fin("scroll down", T0 + 400)).unwrap();
    assert!(fired(&last).is_empty());
}

#[test]
fn irreversible_routine_gets_no_effective_prepare_and_waits_for_final() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("slack".into()));
    let mut ds = Vec::new();
    for (i, p) in ["dm", "dm jack", "dm jack smith"].iter().enumerate() {
        ds.extend(m.on_event(&partial(p, T0 + 40 * i as u64)).unwrap());
    }
    assert!(
        !any(&ds, |a| matches!(
            a,
            Action::Prepare(Prepare::LaunchHidden { .. }) | Action::Prepare(Prepare::ConnectTier3)
        )),
        "{ds:#?}"
    );
    let end = m.on_event(&eou(T0 + 200)).unwrap();
    assert!(
        fired(&end).is_empty(),
        "irreversible must not commit at EOU: {end:#?}"
    );
    let last = m.on_event(&fin("dm jack smith", T0 + 500)).unwrap();
    assert_eq!(fired(&last), ["slack.dm"], "{last:#?}");
    let f = last.iter().find(|d| d.fires()).unwrap();
    assert_eq!(f.stage, Stage::Final);
    assert_eq!(f.request_end_unix_ms, Some(T0 + 200));
}

#[test]
fn irreversible_verb_frame_never_connects_tier3_early() {
    let mut m = tier1_only();
    let ds = feed(
        &mut m,
        &[
            partial("send", T0),
            partial("send the", T0 + 40),
            partial("send the quarterly report", T0 + 80),
        ],
    );
    assert!(!any(&ds, |a| matches!(
        a,
        Action::Prepare(Prepare::ConnectTier3) | Action::Prepare(Prepare::LaunchHidden { .. })
    )));
}

#[test]
fn contradicting_final_corrects_with_the_opposite() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("settings".into()));
    feed(&mut m, &[partial("turn wifi off", T0)]);
    let end = m.on_event(&eou(T0 + 60)).unwrap();
    assert_eq!(fired(&end), ["settings.wifi_off"]);
    let last = m.on_event(&fin("turn wifi on", T0 + 300)).unwrap();
    let correction = last
        .iter()
        .find_map(|d| match &d.action {
            Action::Correct { fired, undo } => Some((fired.clone(), undo.clone())),
            _ => None,
        })
        .expect("a correction");
    assert_eq!(correction.0.as_str(), "settings.wifi_off");
    let undo = correction.1.expect("the opposite is a routine");
    assert_eq!(undo.routine.as_str(), "settings.wifi_on");
    assert_eq!(fired(&last), ["settings.wifi_on"]);
}

#[test]
fn contradicting_final_without_a_known_opposite_says_so() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("music".into()));
    feed(&mut m, &[partial("next song", T0)]);
    assert_eq!(fired(&m.on_event(&eou(T0 + 60)).unwrap()), ["music.next"]);
    let last = m.on_event(&fin("scroll down", T0 + 300)).unwrap();
    assert!(
        any(&last, |a| matches!(
            a,
            Action::Correct { fired, undo: None } if fired.as_str() == "music.next"
        )),
        "{last:#?}"
    );
}

#[test]
fn unused_hidden_launch_is_released() {
    let mut m = tier1_only();
    let early = feed(&mut m, &[partial("open safari", T0)]);
    assert!(any(&early, |a| matches!(
        a,
        Action::Prepare(Prepare::LaunchHidden { bundle_id, .. }) if bundle_id == "com.apple.Safari"
    )));
    let rest = feed(
        &mut m,
        &[
            partial("scroll down", T0 + 40),
            eou(T0 + 80),
            fin("scroll down", T0 + 300),
        ],
    );
    assert_eq!(fired(&rest), ["page.scroll_down"]);
    assert!(
        any(&rest, |a| matches!(
            a,
            Action::Release { bundle_ids } if bundle_ids.iter().any(|b| b == "com.apple.Safari")
        )),
        "{rest:#?}"
    );
}

#[test]
fn intended_sentence_hides_secure_slots() {
    let routine: reflex_types::Routine = serde_json::from_str(
        r#"{"id":"vpn.login","triggers":["log in to the vpn with {code}"],"reversible":true,
            "status":"active","source":"app_map","valid_for":{"app":"vpn"},
            "slots":{"code":{"type":"String","secure":true}},
            "routes":[{"via":"ui","steps":[{"type":"{code}"}]}]}"#,
    )
    .unwrap();
    let mut m =
        reflex_match::Matcher::new(vec![routine], None, reflex_match::MatchConfig::default())
            .unwrap();
    let ds = feed(&mut m, &[partial("log in to the vpn with 4 8 1 5", T0)]);
    let sentences: Vec<_> = ds
        .iter()
        .filter_map(|d| match &d.action {
            Action::Intended { sentence } => Some(sentence.clone()),
            _ => None,
        })
        .collect();
    assert!(!sentences.is_empty(), "{ds:#?}");
    for s in sentences {
        assert!(
            !s.contains('4') && !s.contains("8"),
            "secure slot text leaked: {s}"
        );
        assert!(s.contains('…'), "{s}");
    }
}

#[test]
fn intended_sentence_shows_ordinary_slots() {
    let mut m = tier1_only();
    // The routine's app in front (plan v2, section 7.4: another app's
    // routine is no candidate unless the request names its app).
    m.set_frontmost_app(Some("finder".into()));
    let ds = feed(&mut m, &[partial("find the file invoice", T0)]);
    assert!(
        any(
            &ds,
            |a| matches!(a, Action::Intended { sentence } if sentence.contains("invoice"))
        ),
        "{ds:#?}"
    );
}
