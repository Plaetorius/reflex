//! Trigger templates compiled to words and slots, and their alignment with
//! the words of an utterance.

use crate::normalize::{fold_numbers, is_protected, raw_words, strip_fillers};
use crate::phonetic::similarity;
use reflex_types::{tokens, ObjectType, Token};
use std::collections::HashMap;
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
    /// Number of utterance words consumed (equals the utterance length
    /// unless the alignment was a prefix one).
    pub consumed: usize,
}

/// The names fuzzy matching may apply to, with the kinds of object each
/// word names.
#[derive(Debug, Clone, Default)]
pub(crate) struct Vocabulary {
    names: HashMap<String, Vec<ObjectType>>,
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
    fn word_score(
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
    let mut best: Option<Alignment> = None;
    let mut state = Alignment {
        conf: 1.0,
        captures: Vec::new(),
        literals: 0,
        fuzzy: Vec::new(),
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
    if pi == parts.len() {
        if (wi == words.len() || ctx.prefix) && best.as_ref().is_none_or(|b| state.conf > b.conf) {
            let mut done = state.clone();
            done.consumed = wi;
            *best = Some(done);
        }
        return;
    }
    // Words still needed by the rest of the template.
    let needed = parts.len() - pi - 1;
    match &parts[pi] {
        Part::Lit(lit) => {
            let Some(heard) = words.get(wi) else { return };
            let Some(score) = ctx.vocab.word_score(heard, lit, ctx.allowed) else {
                return;
            };
            let saved_conf = state.conf;
            state.conf *= score;
            state.literals += 1;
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
