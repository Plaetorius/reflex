//! The corrector: aliases first, then phonetic and spelling matches against
//! spoken forms.

use super::index::Vocabulary;
use super::{compact, norm_word};
use crate::frames::Frames;
use crate::normalize::{FUNCTION_WORDS, NEGATIONS, PROTECTED};
use crate::phonetic::{edit_distance, phonetic_key};
use crate::tier1::Tier1;
use reflex_types::{Correction, CorrectionRecord, CorrectionRule, RiskClass, TermSource};
use serde::Serialize;
use std::collections::HashSet;

/// Thresholds of the corrector. Defaults in brackets.
#[derive(Debug, Clone, PartialEq)]
pub struct CorrectConfig {
    /// Lowest score of a phonetic or spelling match that replaces a span
    /// [0.8]. The context boost does not count towards it.
    pub threshold: f32,
    /// Lowest confidence of an alias that is applied [0.6].
    pub alias_threshold: f32,
    /// Lowest confidence of an alias applied after an irreversible verb
    /// (send, delete, pay, post, message, reply) [0.9].
    pub irreversible_alias_threshold: f32,
    /// An alias for a (heard, term) pair below this confidence was undone:
    /// the phonetic and spelling rules no longer propose that term for that
    /// heard text [0.3].
    pub suppress_below: f32,
    /// Longest span compared by sound or spelling, in words [3]. A span
    /// is compared exactly with spoken forms up to the longest form's word
    /// count, so `g r p c` is found.
    pub max_span_words: usize,
    /// Let a span of two or more words that is exactly a spoken form of a
    /// term hold a trigger word or a verb other than the request's leading
    /// verb: `type script`, `next js`, `post man` [false]. Function words
    /// and negations are never replaced either way. Off by default: the
    /// brief says a trigger word or verb is never replaced.
    pub exact_forms_may_hold_trigger_words: bool,
    /// Shortest span compared by sound or spelling, in letters and digits
    /// [4]. Shorter spans only match a spoken form exactly.
    pub min_span_chars: usize,
    /// Boost for each context signal: on screen, in the project, used
    /// recently [0.02].
    pub boost: f32,
    /// Largest total boost [0.04].
    pub max_boost: f32,
    /// "Used recently": within this many milliseconds of `now` [7 days].
    pub recent_ms: u64,
    /// Two terms whose ranking scores for one span differ by less than this
    /// are a tie, and the span is left alone [0.01].
    pub tie_margin: f32,
}

impl Default for CorrectConfig {
    fn default() -> Self {
        CorrectConfig {
            threshold: 0.8,
            alias_threshold: 0.6,
            irreversible_alias_threshold: 0.9,
            suppress_below: 0.3,
            max_span_words: 3,
            exact_forms_may_hold_trigger_words: false,
            min_span_chars: 4,
            boost: 0.02,
            max_boost: 0.04,
            recent_ms: 7 * 24 * 3600 * 1000,
            tie_margin: 0.01,
        }
    }
}

/// What the corrector knows about the moment of the request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// Canonical names of terms visible in the frontmost window.
    pub on_screen: HashSet<String>,
    /// Canonical names of terms of the active project.
    pub project: HashSet<String>,
    /// Time of the request, in Unix milliseconds.
    pub now_unix_ms: u64,
}

/// A transcript after correction.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Corrected {
    /// The transcript as the speech model gave it.
    pub raw: String,
    /// The transcript after correction. Equal to `raw` when nothing fired.
    pub text: String,
    /// Every replacement, in transcript order. Never overlapping.
    pub corrections: Vec<Correction>,
    /// Indexes into `corrections` of the replacements that are the object of
    /// an irreversible verb frame (send, delete, pay, post, message, reply),
    /// or all of them when the corrected text holds an irreversible verb the
    /// raw text did not: the app shows the corrected text in the
    /// confirmation prompt.
    pub confirm: Vec<usize>,
    /// The irreversible verb, when `confirm` is not empty.
    pub irreversible_verb: Option<String>,
}

impl Corrected {
    /// True when at least one span was replaced.
    pub fn changed(&self) -> bool {
        !self.corrections.is_empty()
    }

    /// The record the logger stores for this request.
    pub fn record(&self, request_id: &str) -> CorrectionRecord {
        CorrectionRecord {
            request_id: request_id.to_owned(),
            raw: self.raw.clone(),
            corrected: self.text.clone(),
            corrections: self.corrections.clone(),
            undone: false,
        }
    }
}

/// Corrects final transcripts against a [`Vocabulary`]. Pure and
/// synchronous: no I/O, no store, no model.
#[derive(Debug, Clone)]
pub struct Corrector {
    config: CorrectConfig,
    /// Function words and negations: never replaced.
    hard: HashSet<String>,
    /// Trigger words and verbs, with their plural or singular: never
    /// replaced, except as configured above.
    protected: HashSet<String>,
    frames: Frames,
}

#[derive(Debug, Clone)]
struct Candidate {
    first: usize,
    last: usize,
    term: usize,
    score: f32,
    rank: f32,
    rule: CorrectionRule,
}

impl Corrector {
    /// A corrector that never replaces any word of `protected` (verbs,
    /// trigger words) nor a function word, a negation or a protected verb
    /// of this crate.
    pub fn new(config: CorrectConfig, protected: HashSet<String>, frames: Frames) -> Self {
        let hard: HashSet<String> = FUNCTION_WORDS
            .iter()
            .chain(NEGATIONS)
            .map(|w| (*w).to_owned())
            .collect();
        let mut base = protected;
        base.extend(PROTECTED.iter().map(|w| (*w).to_owned()));
        for f in frames.all() {
            for phrase in std::iter::once(&f.verb).chain(&f.aliases) {
                base.extend(phrase.split_whitespace().map(norm_word));
            }
        }
        // "notes" is protected when "note" is a trigger word, and the
        // other way round.
        let mut p = base.clone();
        for w in &base {
            p.insert(format!("{w}s"));
            if let Some(stem) = w.strip_suffix('s') {
                if stem.len() >= 3 {
                    p.insert(stem.to_owned());
                }
            }
        }
        p.extend(hard.iter().cloned());
        Corrector {
            config,
            hard,
            protected: p,
            frames,
        }
    }

    /// A corrector that protects the literal words of every trigger,
    /// negative example and opposite of the matcher's routines, and its
    /// verb frames: "open notes" is never rewritten into a term.
    pub fn for_tier1(config: CorrectConfig, tier1: &Tier1) -> Self {
        let mut words = HashSet::new();
        for r in tier1.routines() {
            for t in r.triggers.iter().chain(&r.negatives).chain(&r.opposites) {
                for w in t.split_whitespace().filter(|w| !w.starts_with('{')) {
                    words.insert(norm_word(w));
                }
            }
        }
        Corrector::new(config, words, tier1.frames().clone())
    }

    /// The configuration.
    pub fn config(&self) -> &CorrectConfig {
        &self.config
    }

    /// True when `word` (normalized) is never replaced.
    pub fn is_protected(&self, word: &str) -> bool {
        self.protected.contains(word)
    }

    fn boost(&self, vocab: &Vocabulary, term: usize, ctx: &Context) -> f32 {
        let t = &vocab.terms[term];
        let signals = [
            ctx.on_screen.contains(&t.canonical) || t.source == TermSource::OnScreen,
            ctx.project.contains(&t.canonical),
            t.last_used
                .is_some_and(|u| ctx.now_unix_ms.saturating_sub(u) <= self.config.recent_ms),
        ];
        let n = signals.iter().filter(|s| **s).count() as f32;
        (n * self.config.boost).min(self.config.max_boost)
    }

    /// Corrects one final transcript. Run on final transcripts only.
    ///
    /// 1. Known aliases at or above `alias_threshold`, longest first, whole
    ///    words only.
    /// 2. Spans of 1 to `max_span_words` words left over, compared with
    ///    every spoken form: exactly, by phonetic key, then by spelling.
    ///    A span replaces only at `threshold` or above. Terms on screen, in
    ///    the project or used recently rank higher (a bounded boost), which
    ///    breaks ties but never lifts a score over the threshold.
    ///
    /// A span holding a protected word is never replaced, a span that
    /// already names a term is left as it is, and two replacements never
    /// overlap.
    ///
    /// After an irreversible verb (send, delete, pay, post, message,
    /// reply), the span is an object of that verb: an on-screen term never
    /// replaces it, the context boost does not apply, and only an alias at
    /// `irreversible_alias_threshold` or an exact spoken form may replace
    /// it. Every replacement there is listed in [`Corrected::confirm`].
    pub fn correct(&self, raw: &str, vocab: &Vocabulary, ctx: &Context) -> Corrected {
        let tokens: Vec<&str> = raw.split_whitespace().collect();
        let words: Vec<String> = tokens.iter().map(|t| norm_word(t)).collect();
        let n = words.len();
        let mut taken = vec![false; n];
        let mut chosen: Vec<Candidate> = Vec::new();
        let blocked =
            |i: usize, w: &[String], p: &HashSet<String>| w[i].is_empty() || p.contains(&w[i]);

        // Words after an irreversible verb are its objects (who to send to,
        // what to delete). There, on-screen terms never correct (on-screen
        // text can be planted by a web page or a message), no context boost
        // applies, and only a high-confidence alias or an exact spoken form
        // may replace a span.
        let guarded_from = (0..n)
            .filter_map(|p| {
                self.frames
                    .leading(&words[p..])
                    .filter(|h| h.frame.risk == RiskClass::Irreversible)
                    .map(|h| p + h.words)
            })
            .min()
            .unwrap_or(usize::MAX);
        let on_screen = |term: usize| vocab.terms[term].source == TermSource::OnScreen;

        // Spans that already name a term exactly stay as they are.
        for i in 0..n {
            if vocab.names.contains(&words[i]) {
                taken[i] = true;
            }
        }

        // 1. Aliases, longest first.
        for len in (1..=vocab.alias_max_words.min(n)).rev() {
            for first in 0..=n - len {
                let last = first + len - 1;
                if (first..=last).any(|i| taken[i] || blocked(i, &words, &self.protected)) {
                    continue;
                }
                let Some(hit) = vocab.aliases.get(&words[first..=last]) else {
                    continue;
                };
                if hit.confidence < self.config.alias_threshold {
                    continue;
                }
                if first >= guarded_from
                    && (on_screen(hit.term)
                        || hit.confidence < self.config.irreversible_alias_threshold)
                {
                    continue;
                }
                for t in &mut taken[first..=last] {
                    *t = true;
                }
                chosen.push(Candidate {
                    first,
                    last,
                    term: hit.term,
                    score: hit.confidence,
                    rank: hit.confidence,
                    rule: CorrectionRule::Alias,
                });
            }
        }

        // 2. Sound and spelling against spoken forms.
        let mut cands: Vec<Candidate> = Vec::new();
        let mut keep: Vec<(usize, usize)> = Vec::new();
        let lead = self.frames.leading(&words).map_or(0, |h| h.words);
        let longest = self.config.max_span_words.max(vocab.max_form_words);
        for first in 0..n {
            for len in 1..=longest.min(n - first) {
                let last = first + len - 1;
                if (first..=last).any(|i| taken[i] || blocked(i, &words, &self.hard)) {
                    break;
                }
                let span = &words[first..=last];
                let c = compact(span);
                let soft = (first..=last).any(|i| self.protected.contains(&words[i]));
                let guarded = first >= guarded_from;
                let by_sound = len <= self.config.max_span_words && !soft && !guarded;
                // Only an exact spoken form may hold a trigger word, when
                // allowed, and never the request's leading verb.
                if soft
                    && !(self.config.exact_forms_may_hold_trigger_words
                        && len >= 2
                        && first >= lead)
                {
                    continue;
                }
                let mut best: Vec<(usize, f32, CorrectionRule)> = Vec::new();
                let mut offer = |term: usize, score: f32, rule: CorrectionRule| match best
                    .iter_mut()
                    .find(|b| b.0 == term)
                {
                    Some(b) if b.1 < score => *b = (term, score, rule),
                    Some(_) => {}
                    None => best.push((term, score, rule)),
                };
                if let Some(fs) = vocab.by_compact.get(&c) {
                    for &fi in fs {
                        offer(vocab.forms[fi].term, 1.0, CorrectionRule::Phonetic);
                    }
                }
                let chars = c.chars().count();
                if by_sound && chars >= self.config.min_span_chars {
                    let key = phonetic_key(&c);
                    if let Some(fs) = vocab.by_key.get(&key) {
                        for &fi in fs {
                            let f = &vocab.forms[fi];
                            let d = edit_distance(&c, &f.compact);
                            let l = chars.max(f.compact.chars().count()) as f32;
                            if (d as f32) <= l / 2.0 {
                                offer(f.term, 0.92 - 0.35 * d as f32 / l, CorrectionRule::Phonetic);
                            }
                        }
                    }
                    if let Some(first_char) = c.chars().next() {
                        for flen in chars.saturating_sub(2)..=chars + 2 {
                            let Some(fs) = vocab.by_initial_len.get(&(first_char, flen)) else {
                                continue;
                            };
                            for &fi in fs {
                                let f = &vocab.forms[fi];
                                let d = edit_distance(&c, &f.compact);
                                if d == 0 || d > 2 {
                                    continue;
                                }
                                let l = chars.max(flen) as f32;
                                offer(f.term, 1.0 - 1.2 * d as f32 / l, CorrectionRule::Fuzzy);
                            }
                        }
                    }
                }
                // No on-screen term for an object of an irreversible verb.
                best.retain(|(term, _, _)| !(guarded && on_screen(*term)));
                // Undone pairs are not proposed again.
                best.retain(|(term, _, _)| {
                    vocab
                        .alias_conf
                        .get(&(span.to_vec(), *term))
                        .is_none_or(|c| *c >= self.config.suppress_below)
                });
                let mut ranked: Vec<Candidate> = best
                    .into_iter()
                    .filter(|(_, s, _)| *s >= self.config.threshold)
                    .map(|(term, score, rule)| Candidate {
                        first,
                        last,
                        term,
                        score,
                        rank: if guarded {
                            score
                        } else {
                            score + self.boost(vocab, term, ctx)
                        },
                        rule,
                    })
                    .collect();
                ranked.sort_by(|a, b| b.rank.total_cmp(&a.rank));
                // Two different terms ranked alike: a guess. Leave it.
                if let [a, b, ..] = ranked.as_slice() {
                    if a.rank - b.rank < self.config.tie_margin
                        && vocab.terms[a.term].canonical != vocab.terms[b.term].canonical
                    {
                        continue;
                    }
                }
                if let Some(top) = ranked.into_iter().next() {
                    // A span that already reads as the canonical name (case
                    // and punctuation aside) needs no change, and nothing
                    // else may rewrite it.
                    let canonical: Vec<String> = vocab.terms[top.term]
                        .canonical
                        .split_whitespace()
                        .map(norm_word)
                        .collect();
                    if span == canonical.as_slice() {
                        keep.push((first, last));
                    } else {
                        cands.push(top);
                    }
                }
            }
        }
        for (first, last) in keep {
            for t in &mut taken[first..=last] {
                *t = true;
            }
        }
        cands.sort_by(|a, b| {
            b.rank
                .total_cmp(&a.rank)
                .then((b.last - b.first).cmp(&(a.last - a.first)))
                .then(a.first.cmp(&b.first))
        });
        for c in cands {
            if (c.first..=c.last).any(|i| taken[i]) {
                continue;
            }
            for t in &mut taken[c.first..=c.last] {
                *t = true;
            }
            chosen.push(c);
        }
        chosen.sort_by_key(|c| c.first);

        // Rebuild the text and the records.
        let mut out: Vec<String> = Vec::with_capacity(n);
        let mut corrections = Vec::with_capacity(chosen.len());
        let mut next = 0;
        for c in &chosen {
            out.extend(tokens[next..c.first].iter().map(|t| (*t).to_owned()));
            let term = &vocab.terms[c.term];
            // Keep punctuation that ended the last replaced token.
            let tail: String = tokens[c.last]
                .chars()
                .rev()
                .take_while(|ch| !ch.is_alphanumeric())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            out.push(format!("{}{tail}", term.canonical));
            corrections.push(Correction {
                heard: tokens[c.first..=c.last].join(" "),
                canonical: term.canonical.clone(),
                rule: c.rule,
                confidence: c.score.min(1.0),
                source: term.source,
                first_word: c.first,
                last_word: c.last,
            });
            next = c.last + 1;
        }
        out.extend(tokens[next..].iter().map(|t| (*t).to_owned()));

        // Objects of an irreversible verb: any correction after the verb.
        // A correction that brings an irreversible verb into the text that
        // the raw transcript did not have flags every correction.
        let mut confirm = Vec::new();
        let mut verb = None;
        if !corrections.is_empty() {
            let irreversible_at = |ws: &[String]| -> Vec<(usize, usize, String)> {
                (0..ws.len())
                    .filter_map(|p| {
                        self.frames
                            .leading(&ws[p..])
                            .filter(|h| h.frame.risk == RiskClass::Irreversible)
                            .map(|h| (p, h.words, h.frame.verb))
                    })
                    .collect()
            };
            for (p, len, v) in irreversible_at(&words) {
                let objects: Vec<usize> = corrections
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.first_word >= p + len)
                    .map(|(i, _)| i)
                    .collect();
                if !objects.is_empty() {
                    verb.get_or_insert(v);
                    confirm.extend(objects);
                }
            }
            let corrected_words: Vec<String> = out
                .iter()
                .flat_map(|t| t.split_whitespace().map(norm_word).collect::<Vec<_>>())
                .collect();
            let before: HashSet<String> = irreversible_at(&words)
                .into_iter()
                .map(|(_, _, v)| v)
                .collect();
            if let Some((_, _, v)) = irreversible_at(&corrected_words)
                .into_iter()
                .find(|(_, _, v)| !before.contains(v))
            {
                verb.get_or_insert(v);
                confirm.extend(0..corrections.len());
            }
            confirm.sort_unstable();
            confirm.dedup();
        }
        Corrected {
            raw: raw.to_owned(),
            text: if corrections.is_empty() {
                raw.to_owned()
            } else {
                out.join(" ")
            },
            corrections,
            confirm,
            irreversible_verb: verb,
        }
    }
}
