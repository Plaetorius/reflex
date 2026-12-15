use crate::error::Error;
use crate::time;
use reflex_types::{RoutineId, Tier};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How a request reached the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Spoken, then transcribed.
    Voice,
    /// Typed.
    Typed,
}

impl Source {
    /// The lowercase name used in the file and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Voice => "voice",
            Source::Typed => "typed",
        }
    }
}

impl FromStr for Source {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "voice" => Ok(Source::Voice),
            "typed" => Ok(Source::Typed),
            _ => Err(Error::Usage("--source must be voice or typed".into())),
        }
    }
}

/// A human judgement about one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    /// The cheapest tier that would resolve the request.
    pub tier: Tier,
    /// The routine the request maps to, if any (often none at tier 3).
    pub routine: Option<RoutineId>,
    /// Whether the resulting action could be undone.
    pub reversible: bool,
}

/// One logged request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Unique identifier, generated locally.
    pub id: String,
    /// When the request was logged, UTC ISO 8601.
    pub ts: String,
    /// How the request arrived.
    pub source: Source,
    /// The request text. Private: never put it in an error or a log.
    pub text: String,
    /// The label, once the user has given one.
    #[serde(default)]
    pub label: Option<Label>,
}

impl Record {
    /// A new unlabeled record stamped with the current time.
    pub fn new(source: Source, text: impl Into<String>) -> Self {
        Self::at(time::now_utc(), source, text)
    }

    /// A new unlabeled record with an explicit timestamp.
    pub fn at(ts: impl Into<String>, source: Source, text: impl Into<String>) -> Self {
        Record {
            id: new_id(),
            ts: ts.into(),
            source,
            text: text.into(),
            label: None,
        }
    }
}

fn new_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("r{nanos:x}-{:x}-{n:x}", std::process::id())
}

/// The tier's number as the user sees it: 1, 2 or 3.
pub fn tier_number(tier: Tier) -> u8 {
    match tier {
        Tier::Reflex => 1,
        Tier::Decide => 2,
        Tier::Plan => 3,
    }
}

/// The tier for a number 1, 2 or 3.
pub fn tier_from_number(n: u8) -> Option<Tier> {
    match n {
        1 => Some(Tier::Reflex),
        2 => Some(Tier::Decide),
        3 => Some(Tier::Plan),
        _ => None,
    }
}
