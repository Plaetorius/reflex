//! Phrases learned for existing routines.
//!
//! When no saved phrase matches a request, a model may be asked which
//! existing routine the request means (decision D38). If the user accepts
//! the choice and the run reaches its goal, the request's wording is kept
//! as a learned phrase of that routine, so the same words match at tier 1
//! the next time, with no model and no network.

use crate::RoutineId;
use serde::{Deserialize, Serialize};

/// How a learned phrase came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhraseOrigin {
    /// A model chose the routine, the user accepted, the run succeeded.
    ModelChoice,
    /// The on-demand app lookup resolved the name ("open brave").
    AppLookup,
    /// The user taught it directly.
    User,
    /// Shipped with the app: reviewed, shareable phrases from the bundled
    /// phrase file.
    Bundled,
}

/// One learned phrase: the wording of a request and the routine it means.
///
/// A learned phrase never carries slot values, names of people, on-screen
/// text or anything else personal in a form that leaves the machine:
/// [`LearnedPhrase::shareable`] says whether it may be exported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedPhrase {
    /// The request wording, normalized as triggers are (lower case, single
    /// spaces). With slots, the slot values are replaced by `{name}`
    /// placeholders; a phrase whose slot values could not be replaced is
    /// stored with `template: false` and is never exported.
    pub phrase: String,
    /// The routine the phrase means. Always an existing routine.
    pub routine: RoutineId,
    /// How it was learned.
    pub origin: PhraseOrigin,
    /// True when `phrase` holds no literal slot value: either the routine
    /// has no slots, or every value was replaced by its placeholder.
    pub template: bool,
    /// Runs through this phrase that reached their goal.
    #[serde(default)]
    pub successes: u32,
    /// Runs through this phrase that failed or that the user undid. A
    /// phrase with more failures than successes is dropped by the store.
    #[serde(default)]
    pub failures: u32,
    /// When it was last used. Unix milliseconds.
    #[serde(default)]
    pub last_used_unix_ms: u64,
}

impl LearnedPhrase {
    /// Whether the phrase may leave the machine in an export, as far as
    /// its own fields can tell: it is a template and it was not typed in
    /// by hand as a private shortcut. The exporter applies further checks
    /// (no entity names, no on-screen or project terms, no digits runs,
    /// paths or addresses) and a human reviews the file.
    pub fn shareable(&self) -> bool {
        self.template && self.origin != PhraseOrigin::User
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(origin: PhraseOrigin, template: bool) -> LearnedPhrase {
        LearnedPhrase {
            phrase: "pull up my week".into(),
            routine: RoutineId::from("calendar.view_week"),
            origin,
            template,
            successes: 1,
            failures: 0,
            last_used_unix_ms: 0,
        }
    }

    #[test]
    fn only_templates_not_taught_by_hand_are_shareable() {
        assert!(phrase(PhraseOrigin::ModelChoice, true).shareable());
        assert!(phrase(PhraseOrigin::AppLookup, true).shareable());
        assert!(!phrase(PhraseOrigin::ModelChoice, false).shareable());
        assert!(!phrase(PhraseOrigin::User, true).shareable());
    }

    #[test]
    fn a_phrase_round_trips_and_old_records_load() {
        let p = phrase(PhraseOrigin::ModelChoice, true);
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<LearnedPhrase>(&s).unwrap(), p);
        let old = r#"{"phrase":"x","routine":"a.b","origin":"bundled","template":true}"#;
        assert_eq!(
            serde_json::from_str::<LearnedPhrase>(old)
                .unwrap()
                .successes,
            0
        );
    }
}
