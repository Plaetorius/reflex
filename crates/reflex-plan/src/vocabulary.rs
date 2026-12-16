//! The vocabulary block of a tier 3 request (D35): names the user may say,
//! so the model can fix their spelling in dictated text it types.
//!
//! It holds canonical spellings only (no spoken forms, no aliases), from
//! two places:
//!
//! - active terms ([`reflex_types::Term`]): installed apps, project names,
//!   people and the user's own terms, as the vocabulary store has them;
//! - on-screen terms ([`OnScreenTerms`]): names read from one app's window.
//!   They are sent only when that app is the request's target and its tree
//!   is the one sent with the request; a term list from another app is
//!   dropped. A `Term` whose source is `OnScreen` in the active list is
//!   dropped too: on-screen text comes in only through [`OnScreenTerms`],
//!   which says which app it was read from.
//!
//! Order: on-screen first, then project terms (dependencies and the
//! project's own name), then the rest by most
//! recent use. The list is bounded by count and by total bytes; what does
//! not fit is left out. The block is untrusted text, rendered by
//! `prompt::untrusted_block` like the tree: it can never add a step, since
//! every step still goes through the validator.
//!
//! It goes in the per-request user turn, after the system prompt's cache
//! breakpoint, so a vocabulary that changes per request leaves the cached
//! prefix intact.

use reflex_types::{AppId, AxTree, Term, TermSource};
use std::cmp::Reverse;
use std::collections::BTreeSet;

/// Bounds of the vocabulary block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VocabularyLimits {
    /// Most terms sent.
    pub max_terms: usize,
    /// Most bytes of all terms together, one newline each included.
    pub max_bytes: usize,
    /// Longest term sent, in bytes. Longer terms are left out.
    pub max_term_bytes: usize,
}

impl Default for VocabularyLimits {
    fn default() -> Self {
        VocabularyLimits {
            max_terms: 150,
            max_bytes: 3 * 1024,
            max_term_bytes: 64,
        }
    }
}

/// Names read from one app's window, for the vocabulary block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnScreenTerms {
    /// The app whose window they were read from.
    pub app: AppId,
    /// The names, most relevant first.
    pub terms: Vec<String>,
}

/// The vocabulary of one request. See the module documentation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vocabulary {
    /// Active terms. Only `canonical`, `source` and `last_used` are used.
    pub terms: Vec<Term>,
    /// Names on the target window, when known.
    pub on_screen: Option<OnScreenTerms>,
    /// Bounds.
    pub limits: VocabularyLimits,
}

impl Vocabulary {
    /// A vocabulary of these active terms, with the default limits.
    pub fn new(terms: Vec<Term>) -> Self {
        Vocabulary {
            terms,
            ..Vocabulary::default()
        }
    }

    /// Adds the names read from `app`'s window.
    pub fn with_on_screen(mut self, app: AppId, terms: Vec<String>) -> Self {
        self.on_screen = Some(OnScreenTerms { app, terms });
        self
    }

    /// The terms to send with a request whose tree is `tree`, in order,
    /// within the limits. On-screen terms are kept only when `tree` is
    /// present and belongs to the app they were read from.
    pub fn lines(&self, tree: Option<&AxTree>) -> Vec<String> {
        let l = self.limits;
        let on_screen = match (&self.on_screen, tree) {
            (Some(on), Some(tree)) if on.app == tree.app => on.terms.as_slice(),
            _ => &[],
        };
        let mut active: Vec<&Term> = self
            .terms
            .iter()
            .filter(|t| t.source != TermSource::OnScreen)
            .collect();
        active.sort_by_key(|t| {
            let project = matches!(t.source, TermSource::Project | TermSource::ProjectName);
            (!project, Reverse(t.last_used))
        });
        let candidates = on_screen
            .iter()
            .map(String::as_str)
            .chain(active.iter().map(|t| t.canonical.as_str()));
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut bytes = 0usize;
        for t in candidates {
            if out.len() >= l.max_terms {
                break;
            }
            let t = t.trim();
            if t.is_empty() || t.len() > l.max_term_bytes || t.chars().any(char::is_control) {
                continue;
            }
            if bytes + t.len() + 1 > l.max_bytes || !seen.insert(t) {
                continue;
            }
            bytes += t.len() + 1;
            out.push(t.to_owned());
        }
        out
    }
}
