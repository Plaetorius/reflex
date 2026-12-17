//! On-demand app lookup: "open X" where X is an app the start-up catalogue
//! does not know. The session asks a [`AppFinder`] only when tier 1 found
//! no routine and the request is an open phrasing (see [`open_query`]).
//!
//! Privacy: the path of a found app is never put in a record or a
//! protocol message; only its display name is shown ("Found X").

use reflex_store::AppLookup;
use std::sync::OnceLock;

/// Finds an installed app by name.
pub trait AppFinder: Send + Sync {
    /// What answers to `query`. May take a few seconds (the system's index
    /// of application bundles).
    fn find(&self, query: &str) -> AppLookup;
}

/// The real lookup: [`reflex_store::find_app`] (Spotlight's list of
/// application bundles and a scan of the app folders; the query never
/// leaves this process).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemApps;

impl AppFinder for SystemApps {
    fn find(&self, query: &str) -> AppLookup {
        reflex_store::find_app(query)
    }
}

/// The open phrasings of the store's generated "open X" routines
/// ([`reflex_store::OPEN_PHRASINGS`]), longest first so "switch to" wins
/// over a shorter phrasing it starts with.
pub fn open_verbs() -> &'static [&'static str] {
    static VERBS: OnceLock<Vec<&'static str>> = OnceLock::new();
    VERBS.get_or_init(|| {
        let mut verbs = reflex_store::OPEN_PHRASINGS.to_vec();
        verbs.sort_by_key(|v| std::cmp::Reverse(v.len()));
        verbs
    })
}

/// The app name of an open request: the text after one of the
/// [`open_verbs`], when the text starts with one and something follows.
/// Nothing else is an open request (never "quit X" or "close X"), nor is
/// one whose rest names a place inside an app ("show the folders in apple
/// notes": a thing "in" or "on" something is not an app's name), nor one
/// that holds several commands (a comma, a semicolon or "then").
pub fn open_query(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    open_verbs().iter().find_map(|v| {
        let rest = lower.strip_prefix(v)?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let rest = rest
            .trim()
            .trim_end_matches(|c: char| c.is_ascii_punctuation())
            .trim();
        let inside = rest
            .split_whitespace()
            .skip(1)
            .any(|w| matches!(w, "in" | "on" | "inside" | "within"));
        // Several commands ("open notes, then open safari and …"): an app
        // name holds no comma, "then" or "and then".
        let several = rest.contains([',', ';'])
            || rest
                .split_whitespace()
                .any(|w| matches!(w, "then" | "puis" | "ensuite"));
        (!rest.is_empty() && !inside && !several).then(|| rest.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_phrasings_are_the_stores() {
        let v = open_verbs();
        for verb in ["open", "launch", "switch to", "go to"] {
            assert!(v.contains(&verb), "{v:?}");
        }
        assert!(!v.contains(&"quit") && !v.contains(&"close"), "{v:?}");
    }

    #[test]
    fn only_an_open_phrasing_with_a_rest_is_a_query() {
        assert_eq!(open_query("open Zorblax Code"), Some("zorblax code".into()));
        assert_eq!(open_query("Switch to  Zed Beta."), Some("zed beta".into()));
        assert_eq!(open_query("open"), None);
        assert_eq!(open_query("quit zed"), None);
        assert_eq!(open_query("close zed"), None);
        assert_eq!(open_query("opener zed"), None);
        assert_eq!(open_query("send hello to maria"), None);
        assert_eq!(open_query("show the folders in apple notes"), None);
        assert_eq!(open_query("open the photo on my desktop"), None);
        // Several commands are no app name.
        assert_eq!(open_query("open calendar, then open mail"), None);
        assert_eq!(open_query("launch maps then show my home"), None);
    }
}
