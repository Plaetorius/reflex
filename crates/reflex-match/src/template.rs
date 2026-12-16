//! Trigger templates compiled to words and slots, and their alignment with
//! the words of an utterance.

use crate::normalize::{
    fold_numbers, is_function_word, is_negation, is_protected, raw_words, strip_fillers,
};
use crate::phonetic::similarity;
use reflex_types::{tokens, ObjectType, Token};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// One piece of a compiled template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    /// One normalized literal word.
    Lit(String),
    /// A slot placeholder, by slot name. Takes one or more words.
    Slot(String),
}

/// A trigger, negative or opposite, compiled once.
#[derive(Debug, Clone)]
pub(crate) struct Template {
    /// The template as written.
    pub text: String,
    /// Its pieces.
    pub parts: Vec<Part>,
    /// For a relaxed template ([`Relax`]): which parts may be left out of
    /// the utterance. Empty: none.
    pub optional: Vec<bool>,
}

impl Template {
    /// Compiles a template. `None` when it is malformed or has no word.
    pub fn compile(text: &str) -> Option<Template> {
        let toks = tokens(text).ok()?;
        let last = toks.len().saturating_sub(1);
        let mut parts = Vec::new();
        for (i, tok) in toks.into_iter().enumerate() {
            match tok {
                Token::Lit(l) => {
                    let mut words: Vec<String> = fold_numbers(raw_words(&l));
                    // Fillers at the edges are stripped from utterances, so
                    // they are stripped from the template the same way.
                    if i == 0 || i == last {
                        words = strip_fillers(words);
                    }
                    parts.extend(words.into_iter().map(Part::Lit));
                }
                Token::Slot { name, .. } => parts.push(Part::Slot(name)),
            }
        }
        (!parts.is_empty()).then(|| Template {
            text: text.to_owned(),
            parts,
            optional: Vec::new(),
        })
    }

    /// The literal words of the template.
    pub fn literals(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|p| match p {
            Part::Lit(w) => Some(w.as_str()),
            Part::Slot(_) => None,
        })
    }
}

/// A fuzzy replacement used by an alignment: the heard word and the name it
/// was taken for.
#[derive(Debug, Clone, PartialEq)]
pub struct FuzzyHit {
    /// The word in the utterance.
    pub heard: String,
    /// The known name it matched.
    pub name: String,
    /// Similarity, below 1.
    pub score: f32,
}

/// Words an utterance may hold or leave out when tier 1 matches loosely
/// ([`align_relaxed`]): articles and politeness anywhere before a literal
/// word or at the end, and a qualifier naming the routine's own app (`in
/// calendar`, or `calendar` at either end).
#[derive(Debug, Clone, Default)]
pub(crate) struct Relax {
    /// Single words that may be left out or added.
    pub words: Vec<String>,
    /// The routine's app names, as words.
    pub app_names: Vec<Vec<String>>,
}

/// Prepositions that attach an app qualifier: `in calendar`.
pub(crate) const APP_PREPOSITIONS: &[&str] = &["in", "on", "from", "with", "using"];

impl Relax {
    /// Lengths of the runs of words at `wi` the utterance may hold that the
    /// template does not: an optional word, or the app qualifier.
    fn skippable(&self, words: &[String], wi: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let Some(w) = words.get(wi) else {
            return out;
        };
        if self.words.iter().any(|o| o == w) {
            out.push(1);
        }
        let rest = &words[wi..];
        for name in &self.app_names {
            let n = name.len();
            if APP_PREPOSITIONS.contains(&w.as_str()) && rest.len() > n && rest[1..=n] == name[..] {
                out.push(n + 1);
            }
            // A bare name only at either end: `calendar week view`.
            if rest.len() >= n && rest[..n] == name[..] && (wi == 0 || rest.len() == n) {
                out.push(n);
            }
        }
        out
    }
}

/// How a template lines up with an utterance.
#[derive(Debug, Clone)]
pub(crate) struct Alignment {
    /// Product of the literal word scores: 1 when every literal matched
    /// exactly.
    pub conf: f32,
    /// Word ranges captured by each slot, in template order.
    pub captures: Vec<(String, Range<usize>)>,
    /// Number of literal words matched.
    pub literals: usize,
    /// Literal words that matched only fuzzily.
    pub fuzzy: Vec<FuzzyHit>,
    /// Literal words that matched as a one-letter typo (at most one).
    pub typos: usize,
    /// Number of utterance words consumed (equals the utterance length
    /// unless the alignment was a prefix one).
    pub consumed: usize,
}

/// The names fuzzy matching may apply to, with the kinds of object each
/// word names.
#[derive(Debug, Clone, Default)]
pub(crate) struct Vocabulary {
    names: HashMap<String, Vec<ObjectType>>,
    /// Every literal word of every trigger, negative and opposite: a heard
    /// word in this set is a word the catalog uses, never a typo of
    /// another.
    known: HashSet<String>,
    /// The literal words of triggers only (negatives and opposites left
    /// out): the words a request may use on purpose.
    trigger_words: HashSet<String>,
    /// App names are heard only as written in full ([`Vocabulary::exact_apps`]).
    exact_apps: bool,
}

/// Whether an alignment lets one literal word be heard with a one-letter
/// typo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Typos {
    /// Every literal word must match (names may still match fuzzily).
    Off,
    /// For a trigger of a reversible routine: one content word after the
    /// verb position ([`Vocabulary::typo_score`]).
    Trigger,
    /// For a negative or an opposite, which only ever block: any word,
    /// verbs included, so `clsoe obsidian` is still `close obsidian` to the
    /// open routine's negatives and never escapes them.
    Veto,
}

/// Score of an app name word heard as its start (`cal` for `calendar`):
/// below an exact name, above any typo of a name (at most 0.94).
pub(crate) const PREFIX_SCORE: f32 = 0.95;

/// App name words shorter than this are never matched with a typo: `cal`
/// is not `cap`.
pub(crate) const MIN_TYPO_APP_NAME: usize = 5;

/// Score of a literal word heard with a one-letter typo.
pub(crate) const TYPO_SCORE: f32 = 0.94;

/// True when `a` becomes `b` by one insertion, deletion, substitution or
/// swap of two adjacent letters.
fn one_edit(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[pre..], &b[pre..]);
    let suf = ra
        .iter()
        .rev()
        .zip(rb.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&ra[..ra.len() - suf], &rb[..rb.len() - suf]);
    match (ma.len(), mb.len()) {
        (0, 1) | (1, 0) | (1, 1) => true,
        (2, 2) => ma[0] == mb[1] && ma[1] == mb[0],
        _ => false,
    }
}

impl Vocabulary {
    /// Adds the words of a name of an object of this type.
    pub fn add(&mut self, name: &str, object: ObjectType) {
        for w in fold_numbers(raw_words(name)) {
            if !is_protected(&w) && w.chars().count() >= 3 {
                let kinds = self.names.entry(w).or_default();
                if !kinds.contains(&object) {
                    kinds.push(object);
                }
            }
        }
    }

    /// Records the literal words of a trigger, negative or opposite.
    pub fn add_known(&mut self, template: &Template) {
        for w in template.literals() {
            self.known.insert(w.to_owned());
        }
    }

    /// Score of a heard word taken for a literal word with a one-letter
    /// typo (`wek` for `week`), or `None`. Only content words: the literal
    /// has four letters or more and is not a protected word (a verb such as
    /// `open` or `close`, a negation) or a function word, and the heard
    /// word is not a word any trigger, negative or opposite uses, nor a
    /// known name, nor protected. So `close` is never a typo of `open`, and
    /// `weak` is not one of `week` when a trigger says `weak`. The first
    /// letter must agree.
    ///
    /// For a veto ([`Typos::Veto`]) the literal may be any word of four
    /// letters or more, a verb included, and the first letters need not
    /// agree: a veto only ever blocks.
    fn typo_score(&self, heard: &str, literal: &str, mode: Typos) -> Option<f32> {
        let content = |w: &str| !is_protected(w) && !is_negation(w) && !is_function_word(w);
        let veto = mode == Typos::Veto;
        let ok = mode != Typos::Off
            && literal.chars().count() >= 4
            && heard.chars().count() >= 3
            && (veto || content(literal))
            && content(heard)
            && !self.known.contains(heard)
            && !self.names.contains_key(heard)
            && !(self.is_app(literal)
                && (self.exact_apps || literal.chars().count() < MIN_TYPO_APP_NAME))
            && (veto || heard.chars().next() == literal.chars().next())
            && one_edit(heard, literal);
        ok.then_some(TYPO_SCORE)
    }

    /// Records the literal words of a trigger (also as known words).
    pub fn add_trigger(&mut self, template: &Template) {
        self.add_known(template);
        for w in template.literals() {
            self.trigger_words.insert(w.to_owned());
        }
    }

    /// The same vocabulary with app names heard only as written in full:
    /// no prefix, no typo, no sound-alike of an app name word. For partial
    /// transcripts ([`crate::tier1::Hearing::Partial`]).
    pub fn exact_apps(&self) -> Self {
        Vocabulary {
            exact_apps: true,
            ..self.clone()
        }
    }

    /// True when `word` is a literal word of some trigger.
    pub fn is_trigger_word(&self, word: &str) -> bool {
        self.trigger_words.contains(word)
    }

    /// True when `word` is a known app name.
    pub fn is_app(&self, word: &str) -> bool {
        self.names
            .get(word)
            .is_some_and(|k| k.contains(&ObjectType::App))
    }

    /// True when `word` is a known name.
    pub fn contains(&self, word: &str) -> bool {
        self.names.contains_key(word)
    }

    /// Score of a heard word against a literal word of a template: 1 when
    /// equal, a fuzzy score when the literal is a name of an allowed object
    /// type and the heard word may stand for it, otherwise `None`.
    pub(crate) fn word_score(
        &self,
        heard: &str,
        literal: &str,
        allowed: Option<&[ObjectType]>,
    ) -> Option<f32> {
        if heard == literal {
            return Some(1.0);
        }
        // Fuzzy matching applies to names only, never to a verb, a
        // negation or a word that is itself another known name.
        let kinds = self.names.get(literal)?;
        if is_protected(heard) || self.contains(heard) {
            return None;
        }
        let app = kinds.contains(&ObjectType::App);
        // Heard only in full on a partial transcript.
        if app && self.exact_apps {
            return None;
        }
        // The start of an app name word, three letters or more, that is no
        // word of the catalog: `cal` for `calendar`, `obs` for `obsidian`.
        // It beats every typo.
        if app
            && heard.chars().count() >= 3
            && literal.starts_with(heard)
            && !self.known.contains(heard)
            && !is_function_word(heard)
            && allowed.is_none_or(|a| a.contains(&ObjectType::App))
        {
            return Some(PREFIX_SCORE);
        }
        // No typo of a short app name word.
        if app && literal.chars().count() < MIN_TYPO_APP_NAME {
            return None;
        }
        // Under a verb frame, only names of the frame's object types.
        if allowed.is_some_and(|a| !kinds.iter().any(|k| a.contains(k))) {
            return None;
        }
        // `unX` never stands for `X`.
        if heard
            .strip_prefix("un")
            .or_else(|| heard.strip_prefix("dis"))
            == Some(literal)
        {
            return None;
        }
        similarity(heard, literal)
    }
}

/// Aligns a template with the words. With `prefix` false the template must
/// consume every word; with `prefix` true words may be left over at the end.
/// Returns the alignment with the best score; on a tie, the one whose
/// earlier slots are shortest. `allowed`, when given, restricts fuzzy
/// matching to names of those object types (the verb frame's).
pub(crate) fn align(
    template: &Template,
    words: &[String],
    vocab: &Vocabulary,
    prefix: bool,
    allowed: Option<&[ObjectType]>,
) -> Option<Alignment> {
    align_with(template, words, vocab, prefix, allowed, Typos::Off)
}

/// [`align_with`] with a relaxed template: the parts it marks optional may
/// be missing from the words, and the words `relax` allows may be present
/// where the template has none. A word is never left out of a slot: an
/// article right before a slot is part of the slot.
pub(crate) fn align_relaxed(
    template: &Template,
    words: &[String],
    vocab: &Vocabulary,
    allowed: Option<&[ObjectType]>,
    typos: Typos,
    relax: &Relax,
) -> Option<Alignment> {
    let mut best: Option<Alignment> = None;
    let mut state = Alignment {
        conf: 1.0,
        captures: Vec::new(),
        literals: 0,
        fuzzy: Vec::new(),
        typos: 0,
        consumed: 0,
    };
    search(
        &template.parts,
        words,
        0,
        0,
        &Ctx {
            vocab,
            prefix: false,
            allowed,
            typos,
            optional: &template.optional,
            relax: Some(relax),
        },
        &mut state,
        &mut best,
    );
    best
}

/// [`align`], and one literal word may be heard with a one-letter typo as
/// `typos` allows ([`Vocabulary::typo_score`]). For a trigger the first
/// part is the verb position: never a typo there.
pub(crate) fn align_with(
    template: &Template,
    words: &[String],
    vocab: &Vocabulary,
    prefix: bool,
    allowed: Option<&[ObjectType]>,
    typos: Typos,
) -> Option<Alignment> {
    let mut best: Option<Alignment> = None;
    let mut state = Alignment {
        conf: 1.0,
        captures: Vec::new(),
        literals: 0,
        fuzzy: Vec::new(),
        typos: 0,
        consumed: 0,
    };
    search(
        &template.parts,
        words,
        0,
        0,
        &Ctx {
            vocab,
            prefix,
            allowed,
            typos,
            optional: &template.optional,
            relax: None,
        },
        &mut state,
        &mut best,
    );
    best
}

struct Ctx<'a> {
    vocab: &'a Vocabulary,
    prefix: bool,
    allowed: Option<&'a [ObjectType]>,
    typos: Typos,
    optional: &'a [bool],
    relax: Option<&'a Relax>,
}

fn search(
    parts: &[Part],
    words: &[String],
    pi: usize,
    wi: usize,
    ctx: &Ctx<'_>,
    state: &mut Alignment,
    best: &mut Option<Alignment>,
) {
    // Relaxed: words the template does not have, before a literal word or
    // at the end (never before a slot, which takes them).
    if let Some(relax) = ctx.relax {
        if !matches!(parts.get(pi), Some(Part::Slot(_))) {
            for n in relax.skippable(words, wi) {
                search(parts, words, pi, wi + n, ctx, state, best);
            }
        }
    }
    if pi == parts.len() {
        if (wi == words.len() || ctx.prefix) && best.as_ref().is_none_or(|b| state.conf > b.conf) {
            let mut done = state.clone();
            done.consumed = wi;
            *best = Some(done);
        }
        return;
    }
    // Words still needed by the rest of the template (optional parts may
    // take none).
    let needed = (pi + 1..parts.len())
        .filter(|&i| !ctx.optional.get(i).copied().unwrap_or(false))
        .count();
    match &parts[pi] {
        Part::Lit(lit) => {
            // Relaxed: an optional part may be missing.
            if ctx.optional.get(pi).copied().unwrap_or(false) {
                search(parts, words, pi + 1, wi, ctx, state, best);
            }
            let Some(heard) = words.get(wi) else { return };
            let mut typo = false;
            let score = match ctx.vocab.word_score(heard, lit, ctx.allowed) {
                Some(s) => s,
                None if state.typos == 0 && (pi > 0 || ctx.typos == Typos::Veto) => {
                    match ctx.vocab.typo_score(heard, lit, ctx.typos) {
                        Some(s) => {
                            typo = true;
                            s
                        }
                        None => return,
                    }
                }
                None => return,
            };
            let saved_conf = state.conf;
            state.conf *= score;
            state.literals += 1;
            state.typos += usize::from(typo);
            let fuzzy = score < 1.0;
            if fuzzy {
                state.fuzzy.push(FuzzyHit {
                    heard: heard.clone(),
                    name: lit.clone(),
                    score,
                });
            }
            search(parts, words, pi + 1, wi + 1, ctx, state, best);
            if fuzzy {
                state.fuzzy.pop();
            }
            state.typos -= usize::from(typo);
            state.literals -= 1;
            state.conf = saved_conf;
        }
        Part::Slot(name) => {
            let left = words.len().saturating_sub(wi);
            if left < 1 + needed {
                return;
            }
            // In a prefix alignment the last slot takes one word at least
            // and everything else is left over: keep it to one word, so a
            // negative such as `don't message {person}` matches any
            // continuation.
            let max = if ctx.prefix && needed == 0 {
                1
            } else {
                left - needed
            };
            for len in 1..=max {
                state.captures.push((name.clone(), wi..wi + len));
                search(parts, words, pi + 1, wi + len, ctx, state, best);
                state.captures.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::normalize;

    fn vocab() -> Vocabulary {
        let mut v = Vocabulary::default();
        for n in ["slack", "Safari", "fixture", "mute"] {
            v.add(n, ObjectType::App);
        }
        v
    }

    fn al(t: &str, u: &str) -> Option<Alignment> {
        align(
            &Template::compile(t).unwrap(),
            &normalize(u),
            &vocab(),
            false,
            None,
        )
    }

    #[test]
    fn one_letter_typos_of_content_words_only() {
        assert!(one_edit("wek", "week"));
        assert!(one_edit("weeek", "week"));
        assert!(!one_edit("wkee", "week"));
        assert!(one_edit("weke", "week"));
        assert!(!one_edit("week", "week"));
        assert!(!one_edit("wk", "week"));
        let mut v = vocab();
        let t = Template::compile("pull up my week").unwrap();
        v.add_known(&t);
        v.add_known(&Template::compile("close slack").unwrap());
        v.add_known(&Template::compile("weak signal").unwrap());
        let words = normalize("pull up my wek");
        let a = align_with(&t, &words, &v, false, None, Typos::Trigger).unwrap();
        assert_eq!((a.typos, a.conf), (1, TYPO_SCORE));
        // Off by default, never in the verb position, never a known word.
        assert!(align(&t, &words, &v, false, None).is_none());
        let pul = normalize("pul up my week");
        assert!(align_with(&t, &pul, &v, false, None, Typos::Trigger).is_none());
        let weak = normalize("pull up my weak");
        assert!(align_with(&t, &weak, &v, false, None, Typos::Trigger).is_none());
        // At most one typo.
        let two = normalize("pull up my wek wek");
        let t2 = Template::compile("pull up my week view").unwrap();
        assert!(align_with(&t2, &two, &v, false, None, Typos::Trigger).is_none());
        // Protected words are never typos of each other or of anything.
        let o = Template::compile("show the opne panel").unwrap();
        let w = normalize("show the open panel");
        assert!(align_with(&o, &w, &v, false, None, Typos::Trigger).is_none());
        // A veto sees a typo of a verb: `clsoe slack` is `close slack`.
        let close = Template::compile("close slack").unwrap();
        let typo = normalize("clsoe slack");
        assert!(align_with(&close, &typo, &v, false, None, Typos::Trigger).is_none());
        assert!(align_with(&close, &typo, &v, false, None, Typos::Veto).is_some());
        // But a real word is never a typo of another, even for a veto.
        assert!(align_with(
            &close,
            &normalize("pull slack"),
            &v,
            false,
            None,
            Typos::Veto
        )
        .is_none());
    }

    #[test]
    fn compiles_words_and_slots() {
        let t = Template::compile("Message {person} on Slack!").unwrap();
        assert_eq!(
            t.parts,
            vec![
                Part::Lit("message".into()),
                Part::Slot("person".into()),
                Part::Lit("on".into()),
                Part::Lit("slack".into()),
            ]
        );
        assert_eq!(t.literals().count(), 3);
        assert!(Template::compile("open {app").is_none());
        assert!(Template::compile("").is_none());
        assert!(Template::compile("dm {person.name}").is_some());
    }

    #[test]
    fn exact_and_slot_capture() {
        let a = al("message {person} on slack", "message jack smith on slack").unwrap();
        assert_eq!(a.conf, 1.0);
        assert_eq!(a.literals, 3);
        assert_eq!(a.captures, vec![("person".to_owned(), 1..3)]);
        let a = al(
            "search the web for {query}",
            "search the web for rust lifetimes",
        )
        .unwrap();
        assert_eq!(a.captures, vec![("query".to_owned(), 4..6)]);
        // Every word must be consumed.
        assert!(al("open slack", "open slack later").is_none());
        assert!(al("open slack", "open").is_none());
        // A slot takes at least one word.
        assert!(al("dm {person}", "dm").is_none());
    }

    #[test]
    fn fuzzy_only_on_names() {
        let a = al("open slack", "open slag").unwrap();
        assert!(a.conf < 1.0 && a.conf > 0.8, "{}", a.conf);
        assert_eq!(a.fuzzy[0].name, "slack");
        // Not on verbs, even with one edit.
        assert!(al("open slack", "opan slack").is_none());
        // `mute` is in the vocabulary here but is protected.
        assert!(al("mute the fixture", "mule the fixture").is_none());
        // A negation or a protected word never stands for a name.
        assert!(al("open safari", "open stop").is_none());
        // `unX` never stands for `X`.
        let mut v = vocab();
        v.add("pinboard", ObjectType::App);
        assert!(align(
            &Template::compile("open pinboard").unwrap(),
            &normalize("open unpinboard"),
            &v,
            false,
            None
        )
        .is_none());
    }

    #[test]
    fn prefix_alignment_for_negatives() {
        let t = Template::compile("don't message {person}").unwrap();
        let a = align(
            &t,
            &normalize("don't message jack on slack"),
            &vocab(),
            true,
            None,
        )
        .unwrap();
        assert_eq!(a.consumed, 3);
        assert!(align(&t, &normalize("message jack"), &vocab(), true, None).is_none());
    }

    #[test]
    fn frame_restricts_fuzzy_names() {
        let t = Template::compile("open slack").unwrap();
        let w = normalize("open slag");
        assert!(align(&t, &w, &vocab(), false, Some(&[ObjectType::App])).is_some());
        // Under a frame that takes only text, an app name is not matched fuzzily.
        assert!(align(&t, &w, &vocab(), false, Some(&[ObjectType::Text])).is_none());
        // Exact words are never restricted.
        assert!(align(
            &t,
            &normalize("open slack"),
            &vocab(),
            false,
            Some(&[ObjectType::Text])
        )
        .is_some());
    }
}
