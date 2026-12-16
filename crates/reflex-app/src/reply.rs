//! Replies: requests that ask rather than act, answered without a model
//! from what the session already knows, and sent as `reply` (spoken when
//! the shell speaks replies).
//!
//! - "what can you do (here)", "what can I say": a few commands of the app
//!   in front, as their sentences;
//! - "what did you (just) do": the last thing done;
//! - "what time is it": this Mac's local time;
//! - "which app is in front", "what app is this": the front app's name;
//! - "what's my spend", "how much have I spent": the fallback's spend
//!   today and this month.
//!
//! A reply holds only names and sentences Reflex made itself: never text
//! read from another app's window, never a secure field's value. Nothing
//! is matched, planned or run for such a request. Tier 3's own text
//! answers go out as `reply` too ([`crate::events::UiEvent::Reply`]).

/// What a request asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// What can be said here.
    Abilities,
    /// The last thing done.
    LastAction,
    /// The local time.
    Time,
    /// The app in front.
    FrontApp,
    /// The fallback's spend.
    Spend,
}

const ASKS: &[(Ask, &[&str])] = &[
    (
        Ask::Abilities,
        &[
            "what can you do",
            "what can you do here",
            "what can i say",
            "what can i say here",
            "what can i do here",
            "what commands are there",
        ],
    ),
    (
        Ask::LastAction,
        &[
            "what did you do",
            "what did you just do",
            "what just happened",
            "what was that",
        ],
    ),
    (
        Ask::Time,
        &["what time is it", "what is the time", "whats the time"],
    ),
    (
        Ask::FrontApp,
        &[
            "which app is in front",
            "what app is in front",
            "which app is this",
            "what app is this",
            "what app am i in",
            "which app am i in",
        ],
    ),
    (
        Ask::Spend,
        &[
            "what is my spend",
            "whats my spend",
            "how much have i spent",
            "how much did i spend",
            "what did i spend",
        ],
    ),
];

/// The request's words for the lists above: lower case, letters, digits
/// and single spaces; apostrophes dropped ("what's" is "whats"); a
/// trailing "please" or "reflex" dropped.
fn words(text: &str) -> String {
    let cleaned: String = text
        .to_lowercase()
        .chars()
        .filter(|c| *c != '\'' && *c != '\u{2019}')
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let mut w: Vec<&str> = cleaned.split_whitespace().collect();
    while matches!(w.last(), Some(&"please") | Some(&"reflex")) {
        w.pop();
    }
    w.join(" ")
}

/// What `text` asks, when it is one of the questions answered locally.
pub fn ask_of(text: &str) -> Option<Ask> {
    let said = words(text);
    ASKS.iter()
        .find(|(_, phrases)| phrases.contains(&said.as_str()))
        .map(|(ask, _)| *ask)
}

/// "what can you do": the front app's commands (at most `MAX_SHOWN`), or
/// a few that work anywhere.
pub fn abilities(app: Option<&str>, sentences: &[String]) -> String {
    const MAX_SHOWN: usize = 4;
    match (app, sentences) {
        (Some(app), [_, ..]) => {
            let shown: Vec<&str> = sentences
                .iter()
                .take(MAX_SHOWN)
                .map(String::as_str)
                .collect();
            format!("In {app} you can say: {}.", shown.join(", "))
        }
        _ => "You can say: Switch back, Mute, Volume up, Open Notes.".into(),
    }
}

/// "what did you do".
pub fn last_action(last: Option<&str>) -> String {
    match last {
        Some(s) => format!("I just did: {s}."),
        None => "Nothing yet.".into(),
    }
}

/// "what time is it", from hours and minutes.
pub fn time(hm: Option<(u32, u32)>) -> String {
    match hm {
        Some((h, m)) => format!("It's {h:02}:{m:02}."),
        None => "I can't read the time.".into(),
    }
}

/// "which app is in front".
pub fn front_app(app: Option<&str>) -> String {
    match app {
        Some(a) => format!("{a} is in front."),
        None => "I can't tell which app is in front.".into(),
    }
}

/// "what's my spend", from today's and this month's spend in US dollars.
pub fn spend(figures: Option<(f64, f64)>) -> String {
    match figures {
        Some((today, month)) => {
            format!("Today ${today:.2}, this month ${month:.2}.")
        }
        None => "No model spend: the fallback is off.".into(),
    }
}

/// This Mac's local time, hours and minutes.
pub fn local_time() -> Option<(u32, u32)> {
    // SAFETY: `time` with a null pointer only returns the time; the `tm`
    // is a plain struct filled by `localtime_r`, which is thread-safe.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return None;
        }
        Some((
            u32::try_from(tm.tm_hour).ok()?,
            u32::try_from(tm.tm_min).ok()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_read_and_commands_are_not() {
        assert_eq!(ask_of("What can you do here?"), Some(Ask::Abilities));
        assert_eq!(ask_of("what's the time"), Some(Ask::Time));
        assert_eq!(ask_of("What time is it, please"), Some(Ask::Time));
        assert_eq!(ask_of("which app is in front"), Some(Ask::FrontApp));
        assert_eq!(ask_of("What\u{2019}s my spend?"), Some(Ask::Spend));
        assert_eq!(ask_of("what did you just do"), Some(Ask::LastAction));
        for command in [
            "mute",
            "open notes",
            "what",
            "time",
            "search for what time is it",
        ] {
            assert_eq!(ask_of(command), None, "{command}");
        }
    }

    #[test]
    fn lines() {
        assert_eq!(time(Some((9, 5))), "It's 09:05.");
        assert_eq!(spend(Some((0.02, 1.5))), "Today $0.02, this month $1.50.");
        assert_eq!(last_action(Some("Mute")), "I just did: Mute.");
        assert_eq!(
            abilities(Some("Notes"), &["New note".into(), "Search Notes".into()]),
            "In Notes you can say: New note, Search Notes."
        );
        assert!(local_time().is_some());
    }
}
