//! Learning aliases, as pure functions. The caller stores what they return.
//!
//! Confidence rules:
//!
//! - A user correction starts at [`USER_CORRECTION_START`] (0.9); a
//!   phonetic or spelling match that led to a successful request starts at
//!   [`CONFIRMED_MATCH_START`] (0.7).
//! - Each further success raises an alias by [`RAISE_STEP`] (0.05), up to
//!   0.99 ([`reinforce`]).
//! - "Undo that" lowers an alias by [`UNDO_STEP`] (0.25) ([`undo`]). With
//!   the default `alias_threshold` of 0.6, a confirmed match drops out of use
//!   after one undo (0.7 to 0.45) and a user correction after two (0.9,
//!   0.65, 0.4).
//! - Undoing a phonetic or spelling replacement stores the heard text as an
//!   alias at [`UNDONE_MATCH`] (0.2): below the corrector's `suppress_below`
//!   (0.3), so that term is no longer proposed for that heard text.

use super::correct::Corrected;
use super::norm_word;
use reflex_types::{Alias, AliasOrigin, Correction, CorrectionRule};

/// Starting confidence of an alias the user taught.
pub const USER_CORRECTION_START: f32 = 0.9;
/// Starting confidence of an alias from a confirmed sound or spelling match.
pub const CONFIRMED_MATCH_START: f32 = 0.7;
/// Raise per further success.
pub const RAISE_STEP: f32 = 0.05;
/// Drop per undo.
pub const UNDO_STEP: f32 = 0.25;
/// Confidence stored for a sound or spelling replacement the user undid.
pub const UNDONE_MATCH: f32 = 0.2;

fn heard_of(text: &str) -> String {
    text.split_whitespace()
        .map(norm_word)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The aliases to store after a request whose corrected transcript led to
/// success: one per phonetic or spelling replacement that was not an exact
/// spoken form, as `(canonical, alias)`, origin `ConfirmedMatch`. Alias
/// replacements are not new; pass their stored alias to [`reinforce`].
pub fn learn_from_success(corrected: &Corrected) -> Vec<(String, Alias)> {
    corrected
        .corrections
        .iter()
        .filter(|c| learns(c.rule) && c.rule != CorrectionRule::Alias && c.confidence < 1.0)
        .map(|c| {
            (
                c.canonical.clone(),
                Alias {
                    heard: heard_of(&c.heard),
                    confidence: CONFIRMED_MATCH_START,
                    learned_from: AliasOrigin::ConfirmedMatch,
                },
            )
        })
        .collect()
}

/// The alias to store when the user corrected `heard` to `canonical`, by
/// voice or by typing. `None` when the heard text is empty or already reads
/// as the canonical name. An alias made only of protected words (verbs,
/// trigger words, function words) is stored but never applied: the
/// corrector never rewrites those.
pub fn learn_from_user_correction(heard: &str, canonical: &str) -> Option<(String, Alias)> {
    let h = heard_of(heard);
    if h.is_empty() || h.replace(' ', "") == heard_of(canonical).replace(' ', "") {
        return None;
    }
    Some((
        canonical.to_owned(),
        Alias {
            heard: h,
            confidence: USER_CORRECTION_START,
            learned_from: AliasOrigin::UserCorrection,
        },
    ))
}

/// The alias after one more successful use.
pub fn reinforce(alias: &Alias) -> Alias {
    Alias {
        confidence: (alias.confidence + RAISE_STEP).min(0.99),
        ..alias.clone()
    }
}

/// What "undo that" changes.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoEffect {
    /// The term the undone replacement wrote.
    pub canonical: String,
    /// The alias to store for that term, replacing any stored one with the
    /// same heard text.
    pub alias: Alias,
    /// Change of confidence, negative.
    pub change: f32,
}

/// True when a correction made by `rule` teaches or unteaches an alias. A
/// restart (a stutter, false start or self-correction taken off) is about
/// how the request was said, not about a term: it is never learned, and
/// undoing it changes no alias.
pub fn learns(rule: CorrectionRule) -> bool {
    rule != CorrectionRule::Restart
}

/// The effect of undoing `last`, the most recent correction. `stored` is
/// the alias the corrector applied, for an alias replacement.
///
/// For a restart ([`learns`] is false) nothing is learned: the effect
/// has no change, and its alias is `stored` as it was (or one of
/// confidence 0 with no heard text). The caller must not store it.
pub fn undo(last: &Correction, stored: Option<&Alias>) -> UndoEffect {
    let heard = heard_of(&last.heard);
    let (alias, before) = match last.rule {
        CorrectionRule::Restart => {
            let alias = stored.cloned().unwrap_or(Alias {
                heard: String::new(),
                confidence: 0.0,
                learned_from: AliasOrigin::UserCorrection,
            });
            let before = alias.confidence;
            (alias, before)
        }
        CorrectionRule::Alias => {
            let before = stored.map_or(last.confidence, |a| a.confidence);
            (
                Alias {
                    heard,
                    confidence: (before - UNDO_STEP).max(0.0),
                    learned_from: stored.map_or(AliasOrigin::ConfirmedMatch, |a| a.learned_from),
                },
                before,
            )
        }
        CorrectionRule::Phonetic | CorrectionRule::Fuzzy => (
            Alias {
                heard,
                confidence: UNDONE_MATCH,
                learned_from: AliasOrigin::UserCorrection,
            },
            last.confidence,
        ),
    };
    UndoEffect {
        canonical: last.canonical.clone(),
        change: alias.confidence - before,
        alias,
    }
}
