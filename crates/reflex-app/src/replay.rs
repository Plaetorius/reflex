//! Replay as a dry run: the shell's `replay {"id": …}` runs a stored
//! request's text again as a dry run, whatever the mode. Nothing is sent to
//! an app and no model is called (no fallback planner, no routine picker,
//! no learned routine, no tier 2): it shows what Reflex would do with those
//! words now. A request whose words were not kept (`log_text: false`, or a
//! hashed log) is not replayed: the reply says so.

use std::path::Path;

/// What the request log holds for a request id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// The request's words.
    Text(String),
    /// The request is in the log without its words.
    NotKept,
    /// No request with that id.
    NotFound,
    /// The log could not be read, or there is none.
    NoLog,
}

impl Stored {
    /// The reply when there is nothing to replay; `None` for words.
    pub fn line(&self) -> Option<&'static str> {
        match self {
            Stored::Text(_) => None,
            Stored::NotKept => Some(
                "That request's words were not kept (the log keeps no request text), so it can't be replayed.",
            ),
            Stored::NotFound => Some("That request is not in the log, so it can't be replayed."),
            Stored::NoLog => Some("The request log can't be read, so nothing can be replayed."),
        }
    }
}

/// The words of request `id` in the request log at `log`: its last run
/// record with that id.
pub fn stored_text(log: Option<&Path>, id: &str) -> Stored {
    let Some(path) = log else {
        return Stored::NoLog;
    };
    let Ok(log) = reflex_log::Store::new(path).load() else {
        return Stored::NoLog;
    };
    let Some(r) = log
        .records()
        .filter(|r| r.id == id && r.run.is_some())
        .last()
    else {
        return Stored::NotFound;
    };
    if r.hashed || r.text.trim().is_empty() {
        return Stored::NotKept;
    }
    Stored::Text(r.text.clone())
}
