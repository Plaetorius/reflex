//! On-demand app lookup: "open X" where X is an app the start-up catalogue
//! does not know. The session asks a [`AppFinder`] only when tier 1 found
//! no routine and the request is an open phrasing (see [`open_query`]).
//!
//! Privacy: the path of a found app is never put in a record or a
//! protocol message; only its display name is shown ("Found X").

use reflex_store::{AppLookup, InstalledApp};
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

/// The open phrasings of the store's generated "open X" routines ("open",
/// "launch", "switch to", ...), longest first. Taken from the generator
/// itself, by generating the routine of a probe app and reading its
/// triggers, so the two lists cannot drift apart.
pub fn open_verbs() -> &'static [String] {
    static VERBS: OnceLock<Vec<String>> = OnceLock::new();
    VERBS.get_or_init(|| {
        const PROBE: &str = "zqxprobe";
        let probe = InstalledApp {
            name: PROBE.into(),
            bundle_id: "dev.reflex.zqxprobe".into(),
            path: std::path::PathBuf::new(),
        };
        let mut verbs: Vec<String> = reflex_store::open_routine_for(&probe, &[])
            .map(|r| r.triggers)
            .unwrap_or_default()
            .iter()
            .filter_map(|t| {
                t.to_lowercase()
                    .strip_suffix(&format!(" {PROBE}"))
                    .map(|v| v.trim().to_owned())
            })
            .filter(|v| !v.is_empty() && !v.contains('{'))
            .collect();
        verbs.sort_by_key(|v| std::cmp::Reverse(v.len()));
        verbs.dedup();
        verbs
    })
}

/// The app name of an open request: the text after one of the
/// [`open_verbs`], when the text starts with one and something follows.
/// Nothing else is an open request (never "quit X" or "close X").
pub fn open_query(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    open_verbs().iter().find_map(|v| {
        let rest = lower.strip_prefix(v.as_str())?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let rest = rest
            .trim()
            .trim_end_matches(|c: char| c.is_ascii_punctuation())
            .trim();
        (!rest.is_empty()).then(|| rest.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_phrasings_come_from_the_generator() {
        let v = open_verbs();
        for verb in ["open", "launch", "switch to", "go to"] {
            assert!(v.iter().any(|x| x == verb), "{v:?}");
        }
        assert!(!v.iter().any(|x| x == "quit" || x == "close"), "{v:?}");
    }

    #[test]
    fn only_an_open_phrasing_with_a_rest_is_a_query() {
        assert_eq!(open_query("open T3 Code"), Some("t3 code".into()));
        assert_eq!(open_query("Switch to  Zed Beta."), Some("zed beta".into()));
        assert_eq!(open_query("open"), None);
        assert_eq!(open_query("quit zed"), None);
        assert_eq!(open_query("close zed"), None);
        assert_eq!(open_query("opener zed"), None);
        assert_eq!(open_query("send hello to maria"), None);
    }
}
