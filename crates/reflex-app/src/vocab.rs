//! Vocabulary correction (D35), as the session sees it: seams for the
//! corrector (`reflex-match`), the terms (`reflex-store`), the on-screen
//! terms (`reflex-match` over an accessibility tree) and the spoken-forms
//! job (`reflex-plan`), plus the pure helpers the session needs.
//!
//! Privacy: on-screen terms live in memory only and are replaced when the
//! window changes; they are never stored and never sent for spoken forms.
//! Only terms whose source passes
//! [`TermSource::may_leave_the_machine_for_spoken_forms`] reach the
//! spoken-forms job, and that job runs only when the Claude fallback is
//! enabled, never during a request.

use reflex_types::{Alias, AxTree, Correction, CorrectionRule, Term};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The stored terms (`reflex_store::SqliteStore`'s vocabulary methods).
/// Failures read as nothing: learning is best effort and never fails a
/// request.
pub trait TermStore: Send + Sync {
    /// Moves whenever [`TermStore::vocabulary`] would return something else.
    fn version(&self) -> Option<u64>;
    /// Every stored term.
    fn vocabulary(&self) -> Vec<Term>;
    /// The terms of the project in `dir`, read and recorded (new terms get
    /// their deterministic spoken forms once).
    fn project_terms(&self, dir: &Path) -> Vec<Term>;
    /// Stores an alias, replacing the confidence of one with the same heard
    /// text. False when it could not be stored (unknown term, owned by
    /// another term).
    fn put_alias(&self, canonical: &str, alias: &Alias) -> bool;
    /// Marks a term as used now.
    fn touch(&self, canonical: &str, now_unix_ms: u64);
    /// Stored terms that have no extra spoken forms yet.
    fn lacking_extra_forms(&self) -> Vec<Term>;
    /// Adds extra spoken forms to a term and marks it done.
    fn add_spoken_forms(&self, canonical: &str, forms: &[String]);
}

/// Reads terms from the frontmost window (`reflex_match::vocab`).
pub trait ScreenTerms: Send + Sync {
    /// The terms visible in the tree, given the previous ones (a partial
    /// tree keeps them). Secure fields are never read.
    fn terms_on_screen(&self, previous: &[Term], tree: &AxTree) -> Vec<Term>;
    /// The folder of the window's document, when the tree gives one.
    fn document_dir(&self, _tree: &AxTree) -> Option<PathBuf> {
        None
    }
}

/// Generates extra spoken forms for public names (`reflex_plan`, under the
/// spend guard). Given only terms that may leave the machine.
pub trait SpokenFormsSource: Send + Sync {
    /// For each name it could do, its spoken forms; and why it stopped
    /// early, if it did.
    fn extra_forms(&self, terms: &[Term]) -> (Vec<(String, Vec<String>)>, Option<String>);
}

/// A fallback planner that takes the vocabulary (`TextPlanner`).
pub trait VocabularyPlanner: Send + Sync {
    /// [`reflex_types::Planner::plan`] with the active vocabulary and the
    /// on-screen terms in the request.
    fn plan_with_vocabulary(
        &self,
        request: &reflex_types::PlanRequest,
        observer: &dyn reflex_types::Observer,
        cancel: &reflex_types::CancelToken,
        on_event: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
        vocabulary: &reflex_plan::Vocabulary,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError>;

    /// [`reflex_types::Planner::plan`] with what the planner is told
    /// besides the request: the vocabulary, the custom instructions and
    /// the short memory, each when set. By default only the vocabulary is
    /// passed (an empty one when unset).
    fn plan_with_context(
        &self,
        request: &reflex_types::PlanRequest,
        observer: &dyn reflex_types::Observer,
        cancel: &reflex_types::CancelToken,
        on_event: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
        context: reflex_plan::PlanContext<'_>,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        let empty = reflex_plan::Vocabulary::default();
        let v = context.vocabulary.unwrap_or(&empty);
        self.plan_with_vocabulary(request, observer, cancel, on_event, v)
    }
}

impl VocabularyPlanner for reflex_plan::TextPlanner {
    fn plan_with_vocabulary(
        &self,
        request: &reflex_types::PlanRequest,
        observer: &dyn reflex_types::Observer,
        cancel: &reflex_types::CancelToken,
        on_event: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
        vocabulary: &reflex_plan::Vocabulary,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        reflex_plan::TextPlanner::plan_with_vocabulary(
            self, request, vocabulary, observer, cancel, on_event,
        )
    }

    fn plan_with_context(
        &self,
        request: &reflex_types::PlanRequest,
        observer: &dyn reflex_types::Observer,
        cancel: &reflex_types::CancelToken,
        on_event: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
        context: reflex_plan::PlanContext<'_>,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        reflex_plan::TextPlanner::plan_with_context(
            self, request, context, observer, cancel, on_event,
        )
    }
}

/// The vocabulary parts of a session.
pub struct VocabParts {
    /// Stored terms and learning; `None` means nothing stored or learned.
    pub terms: Option<Arc<dyn TermStore>>,
    /// On-screen terms and the document folder.
    pub screen: Option<Arc<dyn ScreenTerms>>,
    /// `project_dirs` from config.yaml, matched against the window title
    /// when the tree gives no document folder.
    pub project_dirs: Vec<PathBuf>,
    /// The spoken-forms job; set only when the Claude fallback is enabled.
    pub forms: Option<Arc<dyn SpokenFormsSource>>,
    /// The fallback, when it takes the vocabulary.
    pub planner: Option<Arc<dyn VocabularyPlanner>>,
    /// How often the spoken-forms job looks for terms that lack forms.
    pub forms_every: std::time::Duration,
    /// Countdown of the prompt that confirms a correction, in
    /// milliseconds (config.yaml's `confirm_countdown_ms`).
    pub confirm_countdown_ms: u64,
}

impl Default for VocabParts {
    fn default() -> Self {
        VocabParts {
            terms: None,
            screen: None,
            project_dirs: Vec::new(),
            forms: None,
            planner: None,
            forms_every: std::time::Duration::from_secs(300),
            confirm_countdown_ms: 8000,
        }
    }
}

/// The matcher's reading of the frontmost window.
pub struct MatchScreen;

impl ScreenTerms for MatchScreen {
    fn terms_on_screen(&self, previous: &[Term], tree: &AxTree) -> Vec<Term> {
        reflex_match::vocab::refresh_on_screen(previous, tree)
    }
}

/// The project folder for a window: the document's folder when known, else
/// the first configured folder whose name appears in the window title as a
/// whole word. `None` when nothing matches.
pub fn project_dir(
    document_dir: Option<PathBuf>,
    window_title: Option<&str>,
    project_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(d) = document_dir {
        // The document's own folder, or the configured project holding it.
        return Some(
            project_dirs
                .iter()
                .find(|p| d.starts_with(p))
                .cloned()
                .unwrap_or(d),
        );
    }
    let title = window_title?.to_lowercase();
    let words: Vec<&str> = title
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .filter(|w| !w.is_empty())
        .collect();
    project_dirs
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| words.contains(&n.to_lowercase().as_str()))
                .unwrap_or(false)
        })
        .cloned()
}

/// One piece of a corrected transcript for the overlay: plain text, or a
/// corrected word with what was heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// The text of the piece, spaces included.
    pub text: String,
    /// For a corrected piece, what the speech model wrote.
    pub heard: Option<String>,
}

/// Splits the corrected transcript into pieces, so the shell can style the
/// corrected words without index arithmetic. Built from the raw words and
/// the corrections' word ranges.
pub fn pieces(raw: &str, corrections: &[Correction]) -> Vec<Piece> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    let mut sorted: Vec<&Correction> = corrections.iter().collect();
    // A restart entry covers the words dropped (its canonical is empty, or
    // the part of a hyphenated word kept); at the same position it goes
    // first, and an entry overlapping one already shown is skipped.
    sorted.sort_by_key(|c| (c.first_word, c.rule != CorrectionRule::Restart));
    let mut out: Vec<Piece> = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    let push_plain = |plain: &mut String, out: &mut Vec<Piece>| {
        if !plain.is_empty() {
            out.push(Piece {
                text: std::mem::take(plain),
                heard: None,
            });
        }
    };
    for c in sorted {
        if c.first_word < i || c.last_word >= words.len() || c.last_word < c.first_word {
            continue;
        }
        for w in &words[i..c.first_word] {
            plain.push_str(w);
            plain.push(' ');
        }
        let dropped = c.canonical.trim().is_empty();
        // Words dropped at the end: no space is left after the words
        // before them.
        if dropped && c.last_word + 1 == words.len() {
            let trimmed = plain.trim_end().len();
            plain.truncate(trimmed);
            if plain.is_empty() {
                if let Some(p) = out.last_mut().filter(|p| p.heard.is_none()) {
                    let trimmed = p.text.trim_end().len();
                    p.text.truncate(trimmed);
                }
            }
        }
        push_plain(&mut plain, &mut out);
        out.push(Piece {
            text: if dropped {
                String::new()
            } else {
                c.canonical.clone()
            },
            heard: Some(words[c.first_word..=c.last_word].join(" ")),
        });
        // Words dropped write nothing, not even the space after them.
        if !dropped {
            plain.push(' ');
        }
        i = c.last_word + 1;
    }
    for w in &words[i.min(words.len())..] {
        plain.push_str(w);
        plain.push(' ');
    }
    let plain = plain.trim_end().to_owned();
    if !plain.is_empty() {
        out.push(Piece {
            text: plain,
            heard: None,
        });
    }
    out
}

/// The transcript with the words of the corrections at `undo` put back as
/// heard and every other correction kept.
pub fn revert(raw: &str, corrections: &[Correction], undo: &[usize]) -> String {
    pieces(raw, &kept(raw, corrections, undo))
        .into_iter()
        .map(|p| p.text)
        .collect::<String>()
}

/// The corrections not at `undo`. A kept restart's text holds the words
/// of every other entry: the undone ones are put back in it as heard.
pub fn kept(raw: &str, corrections: &[Correction], undo: &[usize]) -> Vec<Correction> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    let undone: Vec<(String, String)> = undo
        .iter()
        .filter_map(|&i| corrections.get(i))
        .filter(|x| x.rule != CorrectionRule::Restart)
        .map(|x| {
            let heard = words
                .get(x.first_word..=x.last_word)
                .map(|w| w.join(" "))
                .unwrap_or_else(|| x.heard.clone());
            (x.canonical.clone(), heard)
        })
        .collect();
    corrections
        .iter()
        .enumerate()
        .filter(|(i, _)| !undo.contains(i))
        .map(|(_, x)| {
            let mut x = x.clone();
            if x.rule == CorrectionRule::Restart {
                x.canonical = redact(&x.canonical, &undone);
            }
            x
        })
        .collect()
}

/// `text` with every hidden canonical name (see [`Scrubbed::hidden`])
/// replaced by what was heard for it, ignoring ASCII case.
pub fn redact(text: &str, hidden: &[(String, String)]) -> String {
    let mut out = text.to_owned();
    for (canonical, heard) in hidden {
        if canonical.is_empty() {
            continue;
        }
        let needle = canonical.to_ascii_lowercase();
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.to_ascii_lowercase().find(&needle) {
            result.push_str(&rest[..at]);
            result.push_str(heard);
            rest = &rest[at + canonical.len()..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

/// The percent-encoding `reflex_types::render_url` gives a slot value: every
/// byte but `A-Z a-z 0-9 - . _ ~` as `%XX`, upper-case hex.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// The forms a name takes once rendered: as is, percent-encoded (as
/// `render_url` does), percent-encoded with `+` for spaces (form
/// encoding), and escaped inside a quoted predicate or a debug rendering
/// (`"` as `\"`, `\` as `\\`).
///
/// Always four forms in the same order, so the forms of a hidden name pair
/// by position with the forms of what was heard. Removing duplicates here
/// would shift or shorten one list against the other and leave a form
/// unredacted; [`redact_all`] drops repeated hidden forms after pairing.
fn encoded_forms(name: &str) -> [String; 4] {
    let pct = percent_encode(name);
    let debug = format!("{name:?}");
    let escaped = debug[1..debug.len() - 1].to_owned();
    let plus = pct.replace("%20", "+");
    [name.to_owned(), pct, plus, escaped]
}

/// [`redact`] for every rendered form of each hidden name (see
/// [`percent_encode`]): each form is replaced by the same form of what was
/// heard. A second net behind redacting the values before rendering.
pub fn redact_all(text: &str, hidden: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (canonical, heard) in hidden {
        if canonical.is_empty() {
            continue;
        }
        for (c, h) in encoded_forms(canonical)
            .into_iter()
            .zip(encoded_forms(heard))
        {
            if !pairs.iter().any(|(x, _)| *x == c) {
                pairs.push((c, h));
            }
        }
    }
    redact(text, &pairs)
}

/// A correction made fit to leave the session (a record, the log, the
/// store), by [`scrub`].
#[derive(Debug, Clone, PartialEq)]
pub struct Scrubbed {
    /// For records: every correction kept, but one whose term may not be
    /// stored has its canonical dropped (empty), and `text` has what was
    /// heard for its span. Rule and confidence stay.
    pub record: reflex_match::vocab::Corrected,
    /// For learning: only the corrections whose term may be stored.
    pub learnable: reflex_match::vocab::Corrected,
    /// Canonical names that may not be stored, each with what was heard
    /// for it, for anything else that would carry them (action records,
    /// check predicates, entity names of a sound record). See [`redact`].
    pub hidden: Vec<(String, String)>,
}

/// The one rule for what of a correction may be stored: a term whose source
/// may not be stored (`TermSource::may_be_stored`, on-screen text) never
/// reaches a record, the log, the store or an alias. Its span falls back to
/// what was heard.
pub fn scrub(c: &reflex_match::vocab::Corrected) -> Scrubbed {
    let unstorable: Vec<usize> = c
        .corrections
        .iter()
        .enumerate()
        .filter(|(_, x)| !x.source.may_be_stored())
        .map(|(i, _)| i)
        .collect();
    let text = revert(&c.raw, &c.corrections, &unstorable);
    let words: Vec<&str> = c.raw.split_whitespace().collect();
    let hidden: Vec<(String, String)> = unstorable
        .iter()
        .map(|&i| {
            let x = &c.corrections[i];
            let heard = words
                .get(x.first_word..=x.last_word)
                .map(|w| w.join(" "))
                .unwrap_or_else(|| x.heard.clone());
            (x.canonical.clone(), heard)
        })
        .filter(|(canonical, _)| !canonical.is_empty())
        .collect();
    let mut record = c.clone();
    record.text = text.clone();
    for &i in &unstorable {
        record.corrections[i].canonical = String::new();
    }
    // A restart's text holds the on-screen words too: put back as heard.
    for x in &mut record.corrections {
        if x.rule == CorrectionRule::Restart {
            x.canonical = redact(&x.canonical, &hidden);
        }
    }
    let learnable = reflex_match::vocab::Corrected {
        raw: c.raw.clone(),
        text,
        corrections: c
            .corrections
            .iter()
            // Stored terms only, and never a restart: it is no vocabulary
            // match and is never learned as an alias.
            .filter(|x| x.source.may_be_stored() && reflex_match::vocab::learns(x.rule))
            .cloned()
            .collect(),
        confirm: Vec::new(),
        irreversible_verb: None,
    };
    Scrubbed {
        record,
        learnable,
        hidden,
    }
}

/// What the user changed when editing a transcript: the differing middle
/// span, as (heard, written), between a common prefix and suffix of words.
/// `None` when nothing or more than four words changed on either side: too
/// much to be one misheard name.
pub fn edited_span(raw: &str, edited: &str) -> Option<(String, String)> {
    let a: Vec<String> = raw.split_whitespace().map(str::to_lowercase).collect();
    let b_orig: Vec<&str> = edited.split_whitespace().collect();
    let b: Vec<String> = b_orig.iter().map(|w| w.to_lowercase()).collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    let heard = &a[pre..a.len() - suf];
    let written = &b_orig[pre..b.len() - suf];
    if heard.is_empty() || written.is_empty() || heard.len() > 4 || written.len() > 4 {
        return None;
    }
    Some((heard.join(" "), written.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::TermSource;

    fn fix(heard_first: usize, heard_last: usize, canonical: &str) -> Correction {
        Correction {
            heard: String::new(),
            canonical: canonical.into(),
            rule: CorrectionRule::Phonetic,
            confidence: 0.9,
            source: TermSource::Project,
            first_word: heard_first,
            last_word: heard_last,
        }
    }

    fn dropped(first: usize, last: usize, kept: &str) -> Correction {
        Correction {
            heard: String::new(),
            canonical: kept.into(),
            rule: CorrectionRule::Restart,
            confidence: 1.0,
            source: TermSource::User,
            first_word: first,
            last_word: last,
        }
    }

    fn line(raw: &str, c: &[Correction]) -> String {
        pieces(raw, c).into_iter().map(|p| p.text).collect()
    }

    #[test]
    fn words_dropped_by_a_restart_leave_no_stray_space() {
        let raw = "okay quick quit chrome";
        let p = pieces(raw, &[dropped(0, 1, "")]);
        assert_eq!(line(raw, &[dropped(0, 1, "")]), "quit chrome");
        assert_eq!(p[0].text, "");
        assert_eq!(p[0].heard.as_deref(), Some("okay quick"));
        // A stutter in the middle, and words dropped at the end.
        assert_eq!(
            line("quit quit chrome", &[dropped(1, 1, "")]),
            "quit chrome"
        );
        assert_eq!(line("quit chrome um", &[dropped(2, 2, "")]), "quit chrome");
        // With a vocabulary correction after it.
        assert_eq!(
            line(
                "okay quick open next j s",
                &[fix(3, 5, "NextJS"), dropped(0, 1, "")]
            ),
            "open NextJS"
        );
        // A vocabulary correction, then words dropped at the end.
        assert_eq!(
            line(
                "open next j s um",
                &[fix(1, 3, "NextJS"), dropped(4, 4, "")]
            ),
            "open NextJS"
        );
        // A hyphenated word partly kept.
        assert_eq!(
            line("okay quick-quit chrome", &[dropped(0, 1, "quit")]),
            "quit chrome"
        );
        // Undoing the restart puts its words back.
        assert_eq!(
            revert(raw, &[dropped(0, 1, "")], &[0]),
            "okay quick quit chrome"
        );
    }

    #[test]
    fn a_restart_over_an_on_screen_term_keeps_only_the_heard_words() {
        let raw = "zorb lax um sorry search for zorb lax";
        let mut seen = fix(6, 7, "Zorblax");
        seen.source = TermSource::OnScreen;
        let restart = Correction {
            heard: raw.into(),
            canonical: "search for Zorblax".into(),
            rule: CorrectionRule::Restart,
            confidence: 1.0,
            source: TermSource::User,
            first_word: 0,
            last_word: 7,
        };
        let c = reflex_match::vocab::Corrected {
            raw: raw.into(),
            text: "search for Zorblax".into(),
            corrections: vec![fix(0, 1, "Zorblax"), seen, restart],
            confirm: Vec::new(),
            irreversible_verb: None,
        };
        // Shown: the restart's text, in one piece.
        let shown: String = pieces(raw, &c.corrections)
            .into_iter()
            .map(|p| p.text)
            .collect();
        assert_eq!(shown, "search for Zorblax");
        let s = scrub(&c);
        assert_eq!(s.record.text, "search for zorb lax");
        assert_eq!(s.record.corrections[2].canonical, "search for zorb lax");
        // Neither the restart nor the screen term is learned.
        assert_eq!(s.learnable.corrections.len(), 1);
        assert_eq!(s.learnable.corrections[0].rule, CorrectionRule::Phonetic);
    }

    #[test]
    fn pieces_mark_the_corrected_words() {
        let p = pieces("add next j s to the app", &[fix(1, 3, "NextJS")]);
        assert_eq!(
            p,
            vec![
                Piece {
                    text: "add ".into(),
                    heard: None
                },
                Piece {
                    text: "NextJS".into(),
                    heard: Some("next j s".into())
                },
                Piece {
                    text: " to the app".into(),
                    heard: None
                },
            ]
        );
        let all: String = p.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(all, "add NextJS to the app");
        assert_eq!(
            revert("add next j s to the app", &[fix(1, 3, "NextJS")], &[0]),
            "add next j s to the app"
        );
    }

    #[test]
    fn on_screen_text_never_leaves_through_a_scrubbed_correction() {
        let mut seen = fix(5, 6, "Zed Corp");
        seen.source = TermSource::OnScreen;
        let c = reflex_match::vocab::Corrected {
            raw: "add next j s for zed corp".into(),
            text: "add NextJS for Zed Corp".into(),
            corrections: vec![fix(1, 3, "NextJS"), seen],
            confirm: vec![1],
            irreversible_verb: None,
        };
        let s = scrub(&c);
        assert_eq!(s.record.text, "add NextJS for zed corp");
        assert_eq!(s.record.corrections[0].canonical, "NextJS");
        assert_eq!(s.record.corrections[1].canonical, "", "dropped");
        assert_eq!(
            s.record.corrections[1].rule,
            CorrectionRule::Phonetic,
            "rule stays"
        );
        assert_eq!(s.learnable.corrections.len(), 1);
        assert_eq!(s.learnable.corrections[0].canonical, "NextJS");
        assert_eq!(s.hidden, vec![("Zed Corp".into(), "zed corp".into())]);
        assert_eq!(
            redact("title == \"Fixture - ZED CORP\"", &s.hidden),
            "title == \"Fixture - zed corp\""
        );
        // ProjectName is stored (never sent): kept.
        let mut p = fix(1, 3, "glider");
        p.source = TermSource::ProjectName;
        let c2 = reflex_match::vocab::Corrected {
            corrections: vec![p],
            ..c
        };
        assert_eq!(scrub(&c2).record.corrections[0].canonical, "glider");
    }

    #[test]
    fn an_edit_gives_the_changed_span() {
        assert_eq!(
            edited_span(
                "open obsidian vault for necks js",
                "open obsidian vault for NextJS"
            ),
            Some(("necks js".into(), "NextJS".into()))
        );
        assert_eq!(edited_span("open notes", "open notes"), None);
        assert_eq!(edited_span("a b c d e f", "x y z w v u"), None);
    }

    #[test]
    fn the_project_comes_from_the_document_or_the_title() {
        let dirs = vec![PathBuf::from("/p/glider"), PathBuf::from("/p/other")];
        assert_eq!(
            project_dir(Some("/p/glider/src".into()), None, &dirs),
            Some("/p/glider".into())
        );
        assert_eq!(
            project_dir(None, Some("main.rs — glider"), &dirs),
            Some("/p/glider".into())
        );
        assert_eq!(project_dir(None, Some("gliders"), &dirs), None);
        assert_eq!(project_dir(None, None, &dirs), None);
    }
}
