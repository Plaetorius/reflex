//! Vocabulary and alias correction: the terms the speech model tends to
//! mishear, and the record of what was corrected.
//!
//! The corrector itself lives in `reflex-match`, the terms are kept by
//! `reflex-store`, and the logger stores a [`CorrectionRecord`] per request.

use serde::{Deserialize, Serialize};

/// One term the user may say: an app, a person, a word on screen, a
/// dependency of the project being worked on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Term {
    /// How the term is written, for example `NextJS`.
    pub canonical: String,
    /// How it may be spoken, in lower case words: `next j s`, `next js`.
    /// Generated once when the term is added, never on the request path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spoken_forms: Vec<String>,
    /// Strings the speech model has produced for this term.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<Alias>,
    /// Where the term came from.
    pub source: TermSource,
    /// When the term was last part of a successful request, in Unix
    /// milliseconds. `None` when never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
}

impl Term {
    /// A term with no spoken forms, no aliases and no use yet.
    pub fn new(canonical: &str, source: TermSource) -> Self {
        Term {
            canonical: canonical.to_owned(),
            spoken_forms: Vec::new(),
            aliases: Vec::new(),
            source,
            last_used: None,
        }
    }
}

/// A misheard string known to mean a term.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alias {
    /// What the speech model wrote, in lower case.
    pub heard: String,
    /// From 0 to 1. Raised when the replacement led to a successful
    /// request, lowered when the user undid it. An alias below the
    /// corrector's threshold is not applied.
    pub confidence: f32,
    /// How it was learned.
    pub learned_from: AliasOrigin,
}

/// How an alias was learned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliasOrigin {
    /// The user corrected the word, by voice or by typing.
    UserCorrection,
    /// A phonetic or fuzzy match led to a successful request.
    ConfirmedMatch,
    /// Written by hand in the user's files.
    HandWritten,
}

/// Where a term came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermSource {
    /// The name of an installed app.
    InstalledApp,
    /// A name in the entity cache.
    Entity,
    /// Text visible in the frontmost window. Kept in memory only and
    /// replaced when the window changes.
    OnScreen,
    /// A dependency of the active project, as named in its manifest: a
    /// public package name.
    Project,
    /// The active project's own name: its directory or repository name.
    /// Private, unlike its dependencies.
    ProjectName,
    /// Added by the user.
    User,
}

impl TermSource {
    /// True when terms of this source may be written to disk. On-screen
    /// text is never stored.
    pub fn may_be_stored(self) -> bool {
        !matches!(self, TermSource::OnScreen)
    }

    /// True when a term of this source may be sent to a cloud model to
    /// generate its spoken forms. Only the names of installed apps qualify:
    /// they are product names. Names of people, on-screen text, the user's
    /// own terms, the project's own name and its dependencies never do.
    ///
    /// Dependencies were allowed at first. They are not any more: whether a
    /// dependency name is public depends on registry settings spread over
    /// manifests, parent folders, user configuration and the environment,
    /// and a scan that misses one sends a private package name to the
    /// cloud. Every term still gets spoken forms from rules on the machine.
    pub fn may_leave_the_machine_for_spoken_forms(self) -> bool {
        matches!(self, TermSource::InstalledApp)
    }
}

/// Which rule changed a span of the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionRule {
    /// A known alias was replaced by its term.
    Alias,
    /// The span sounded like one of the term's spoken forms.
    Phonetic,
    /// The span was close in spelling to one of the term's spoken forms.
    Fuzzy,
    /// The speaker restarted or corrected themselves: words before the
    /// command that was meant were dropped. Not a vocabulary match: it is
    /// never learned as an alias.
    Restart,
}

/// One replacement in a transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// What the speech model wrote.
    pub heard: String,
    /// What it was replaced by: the term's canonical form.
    pub canonical: String,
    /// The rule that fired.
    pub rule: CorrectionRule,
    /// From 0 to 1.
    pub confidence: f32,
    /// The term's source.
    pub source: TermSource,
    /// Index of the first replaced word in the raw transcript.
    pub first_word: usize,
    /// Index of the last replaced word in the raw transcript.
    pub last_word: usize,
}

/// What the logger stores about the correction of one request. Local only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorrectionRecord {
    /// Joins this record to the request record.
    pub request_id: String,
    /// The final transcript as the speech model gave it.
    pub raw: String,
    /// The transcript after correction. Equal to `raw` when nothing fired.
    pub corrected: String,
    /// Every replacement, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<Correction>,
    /// True when the user undid the last correction of this request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_screen_text_is_never_stored_and_never_sent_for_spoken_forms() {
        assert!(!TermSource::OnScreen.may_be_stored());
        assert!(!TermSource::OnScreen.may_leave_the_machine_for_spoken_forms());
        assert!(!TermSource::Entity.may_leave_the_machine_for_spoken_forms());
        assert!(!TermSource::User.may_leave_the_machine_for_spoken_forms());
        assert!(!TermSource::ProjectName.may_leave_the_machine_for_spoken_forms());
        assert!(TermSource::ProjectName.may_be_stored());
        assert!(TermSource::InstalledApp.may_leave_the_machine_for_spoken_forms());
        assert!(!TermSource::Project.may_leave_the_machine_for_spoken_forms());
        assert!(TermSource::Entity.may_be_stored());
    }

    #[test]
    fn a_term_reads_from_the_short_form() {
        let term: Term =
            serde_json::from_str(r#"{"canonical":"NextJS","source":"project"}"#).unwrap();
        assert_eq!(term, Term::new("NextJS", TermSource::Project));
    }
}
