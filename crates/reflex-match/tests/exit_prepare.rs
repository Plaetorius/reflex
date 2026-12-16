//! A request that takes an app away never prepares a hidden launch of it
//! (saying "quit chrome" with Chrome closed must not start Chrome), and a
//! system UI helper is never quit, closed or hidden by name.
mod common;

use common::*;
use reflex_match::{Action, Decision, Matcher, Prepare};

const CHROME: &str = "com.google.Chrome";

/// Reversible routines of Chrome that take its window or the app away
/// (as a scanned map or a user routine may have them), and one that
/// needs it running.
fn chrome_routines() -> Vec<reflex_types::Routine> {
    let r = |id: &str, trigger: &str, steps: &str, verb: &str| -> reflex_types::Routine {
        serde_json::from_str(&format!(
            r#"{{"id": "{id}", "triggers": ["{trigger}"], "negatives": [], "opposites": [],
            "slots": {{}}, "reversible": true,
            "routes": [{{"via": "ui", "steps": {steps}}}],
            "source": "app_map", "status": "active", {verb}
            "valid_for": {{"app": "google chrome"}}}}"#
        ))
        .unwrap()
    };
    vec![
        r(
            "chrome.close_window",
            "close the chrome window",
            r#"[{"launch": "com.google.Chrome"}, {"press": "cmd+w"}]"#,
            "",
        ),
        r(
            "chrome.hide",
            "tuck chrome away",
            r#"[{"call": {"name": "app.hide"}}]"#,
            "",
        ),
        r(
            "chrome.away",
            "chrome begone",
            r#"[{"launch": "com.google.Chrome"}, {"press": "cmd+q"}]"#,
            r#""verb": "exit","#,
        ),
        r(
            "chrome.new_tab",
            "fresh chrome tab",
            r#"[{"launch": "com.google.Chrome"}, {"press": "cmd+t"}]"#,
            "",
        ),
    ]
}

fn matcher() -> Matcher {
    with_apps_and(
        &[
            ("Google Chrome", CHROME),
            ("Slack", "com.tinyspeck.slackmacgap"),
            ("Mission Control", "com.apple.exposelauncher"),
            ("Control Center", "com.apple.controlcenter"),
            ("Calendar", "com.apple.iCal"),
        ],
        chrome_routines(),
    )
}

/// Every decision of the partials of `text`, word by word.
fn partials(m: &mut Matcher, text: &str) -> Vec<Decision> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = Vec::new();
    for i in 1..=words.len() {
        out.extend(
            m.on_event(&partial(&words[..i].join(" "), T0 + 40 * i as u64))
                .unwrap(),
        );
    }
    out
}

fn launches(ds: &[Decision]) -> Vec<String> {
    ds.iter()
        .filter_map(|d| match &d.action {
            Action::Prepare(Prepare::LaunchHidden { bundle_id, .. }) => Some(bundle_id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn quitting_closing_or_hiding_never_launches_the_app() {
    for (front, text) in [
        (None, "quit chrome"),
        (None, "close chrome"),
        (None, "quit google chrome"),
        (None, "hide slack"),
        (None, "close"),
        (Some("slack"), "hide slack"),
        (Some(CHROME), "close"),
        (Some(CHROME), "quit"),
        (Some(CHROME), "minimize"),
        (Some(CHROME), "close this window"),
        (None, "switch back"),
        (None, "close the chrome window"),
        (None, "tuck chrome away"),
        (None, "chrome begone"),
    ] {
        let mut m = matcher();
        m.set_frontmost_app(front.map(Into::into));
        let ds = partials(&mut m, text);
        assert!(launches(&ds).is_empty(), "{text:?}: {:?}", launches(&ds));
    }
}

#[test]
fn opening_still_prepares_a_hidden_launch() {
    for text in ["open chrome", "fresh chrome tab"] {
        let mut m = matcher();
        let ds = partials(&mut m, text);
        assert_eq!(launches(&ds), [CHROME], "{text}");
    }
}

#[test]
fn a_system_helper_is_never_quit_or_closed_by_name() {
    for text in [
        "close control",
        "quit control",
        "close mission control",
        "quit mission control",
        "quit control center",
        "hide mission control",
    ] {
        for front in [None, Some("com.apple.exposelauncher")] {
            let mut m = matcher();
            m.set_frontmost_app(front.map(Into::into));
            let ds = m.on_typed(text, T0).unwrap();
            assert!(
                fired(&ds)
                    .iter()
                    .all(|r| !r.contains("exposelauncher") && !r.contains("controlcenter")),
                "{text:?} with {front:?}: {:?}",
                fired(&ds)
            );
            let mut m = matcher();
            m.set_frontmost_app(front.map(Into::into));
            let ds = feed(&mut m, &utterance(text));
            assert!(
                fired(&ds)
                    .iter()
                    .all(|r| !r.contains("exposelauncher") && !r.contains("controlcenter")),
                "spoken {text:?} with {front:?}: {:?}",
                fired(&ds)
            );
        }
    }
}

#[test]
fn a_system_helper_still_opens() {
    let mut m = matcher();
    let ds = m.on_typed("open mission control", T0).unwrap();
    assert!(!fired(&ds).is_empty(), "{ds:#?}");
}
