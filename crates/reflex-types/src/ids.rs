use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// Returns the identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }
    };
}

string_id!(
    /// Identifier of a routine, for example `slack.dm`.
    RoutineId
);

string_id!(
    /// Short, lowercase name of an app, for example `slack` or `fixture`.
    ///
    /// The platform layer maps it to a bundle identifier through the app map.
    AppId
);

/// The current wall-clock time in Unix milliseconds.
///
/// Every frame, tree, accessibility event and transcript chunk passed to a
/// tier carries a timestamp from this clock.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// The understanding tier that resolved a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Tier 1: exact match on a routine trigger or the entity cache.
    Reflex,
    /// Tier 2: local decision model.
    Decide,
    /// Tier 3: cloud LLM plan.
    Plan,
}

impl Tier {
    /// The tier a request escalates to after this one fails, if any.
    pub fn next(self) -> Option<Tier> {
        match self {
            Tier::Reflex => Some(Tier::Decide),
            Tier::Decide => Some(Tier::Plan),
            Tier::Plan => None,
        }
    }
}
