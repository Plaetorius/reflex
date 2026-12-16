//! The vocabulary, indexed once when the terms change.

use super::spoken::spoken_forms;
use super::{compact, norm_word};
use crate::phonetic::phonetic_key;
use reflex_types::{AliasOrigin, Term};
use std::collections::{HashMap, HashSet};

/// One spoken form of one term, ready for lookup.
#[derive(Debug, Clone)]
pub(crate) struct Form {
    pub term: usize,
    /// Letters and digits of the form, numbers folded, no spaces.
    pub compact: String,
}

/// The alias that applies for one heard string, after conflicts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AliasHit {
    pub term: usize,
    pub confidence: f32,
}

/// Terms indexed for [`super::Corrector::correct`]. Build it when the
/// terms change, never per request.
///
/// Indexes: aliases by their heard words; spoken forms by their compact
/// text (exact), by phonetic key, and by first letter and length (for the
/// spelling comparison). Terms with no stored spoken forms get them from
/// [`spoken_forms`] here, once.
///
/// **Alias conflicts.** When one heard string is an alias of two terms, the
/// one with the higher confidence wins; at equal confidence, the origin
/// ranks `UserCorrection` over `HandWritten` over `ConfirmedMatch`; then the
/// more recently used term. When all of that is equal, neither applies: the
/// corrector does not guess between two terms with equal standing. An alias
/// whose heard words are a spoken form or the name of another term never
/// applies either: a term's own name wins over another term's alias.
#[derive(Debug, Clone, Default)]
pub struct Vocabulary {
    pub(crate) terms: Vec<Term>,
    pub(crate) aliases: HashMap<Vec<String>, AliasHit>,
    /// (heard words, term) of every alias, with its confidence, for
    /// suppression after an undo.
    pub(crate) alias_conf: HashMap<(Vec<String>, usize), f32>,
    pub(crate) alias_max_words: usize,
    /// Word count of the longest spoken form.
    pub(crate) max_form_words: usize,
    pub(crate) forms: Vec<Form>,
    pub(crate) by_compact: HashMap<String, Vec<usize>>,
    pub(crate) by_key: HashMap<String, Vec<usize>>,
    pub(crate) by_initial_len: HashMap<(char, usize), Vec<usize>>,
    /// Compact names of terms written as one word, for spans that are
    /// already right.
    pub(crate) names: HashSet<String>,
}

fn origin_rank(o: AliasOrigin) -> u8 {
    match o {
        AliasOrigin::UserCorrection => 3,
        AliasOrigin::HandWritten => 2,
        AliasOrigin::ConfirmedMatch => 1,
    }
}

impl Vocabulary {
    /// Indexes the terms. Terms with the same canonical text are merged.
    pub fn build(terms: Vec<Term>) -> Self {
        let mut merged: Vec<Term> = Vec::with_capacity(terms.len());
        let mut seen: HashMap<String, usize> = HashMap::new();
        for mut t in terms {
            if t.canonical.trim().is_empty() {
                continue;
            }
            if t.spoken_forms.is_empty() {
                t.spoken_forms = spoken_forms(&t.canonical);
            }
            match seen.get(&t.canonical) {
                Some(&i) => {
                    let m = &mut merged[i];
                    for f in t.spoken_forms {
                        if !m.spoken_forms.contains(&f) {
                            m.spoken_forms.push(f);
                        }
                    }
                    m.aliases.extend(t.aliases);
                    m.last_used = m.last_used.max(t.last_used);
                }
                None => {
                    seen.insert(t.canonical.clone(), merged.len());
                    merged.push(t);
                }
            }
        }
        let mut v = Vocabulary {
            terms: merged,
            ..Default::default()
        };
        let mut form_words: HashSet<Vec<String>> = HashSet::new();
        let mut max_words = 1;
        for (ti, t) in v.terms.iter().enumerate() {
            let own = compact(
                &t.canonical
                    .split_whitespace()
                    .map(norm_word)
                    .collect::<Vec<_>>(),
            );
            if !t.canonical.contains(char::is_whitespace) {
                v.names.insert(own.clone());
            }
            let mut compacts: Vec<String> = vec![own];
            for f in &t.spoken_forms {
                let words: Vec<String> = f.split_whitespace().map(norm_word).collect();
                max_words = max_words.max(words.len());
                form_words.insert(words.clone());
                compacts.push(compact(&words));
            }
            compacts.sort();
            compacts.dedup();
            for c in compacts.into_iter().filter(|c| !c.is_empty()) {
                let fi = v.forms.len();
                v.by_compact.entry(c.clone()).or_default().push(fi);
                let key = phonetic_key(&c);
                if key.len() >= 3 {
                    v.by_key.entry(key).or_default().push(fi);
                }
                if let Some(first) = c.chars().next() {
                    v.by_initial_len
                        .entry((first, c.chars().count()))
                        .or_default()
                        .push(fi);
                }
                v.forms.push(Form {
                    term: ti,
                    compact: c,
                });
            }
        }
        v.max_form_words = max_words;
        // Aliases, conflicts settled as documented above.
        type Rank = (f32, u8, u64);
        let mut best: HashMap<Vec<String>, (Rank, usize, bool)> = HashMap::new();
        for (ti, t) in v.terms.iter().enumerate() {
            for a in &t.aliases {
                let words: Vec<String> = a.heard.split_whitespace().map(norm_word).collect();
                if words.is_empty() {
                    continue;
                }
                v.alias_conf
                    .entry((words.clone(), ti))
                    .and_modify(|c| *c = c.max(a.confidence))
                    .or_insert(a.confidence);
                let names_other = form_words.contains(&words)
                    && !t
                        .spoken_forms
                        .iter()
                        .any(|f| f.split_whitespace().map(norm_word).collect::<Vec<_>>() == words);
                if names_other {
                    continue;
                }
                let rank: Rank = (
                    a.confidence,
                    origin_rank(a.learned_from),
                    t.last_used.unwrap_or(0),
                );
                match best.get_mut(&words) {
                    None => {
                        best.insert(words, (rank, ti, false));
                    }
                    Some((r, i, tied)) if *i != ti => {
                        if rank > *r {
                            *r = rank;
                            *i = ti;
                            *tied = false;
                        } else if rank == *r {
                            *tied = true;
                        }
                    }
                    Some((r, _, _)) => {
                        if rank > *r {
                            *r = rank;
                        }
                    }
                }
            }
        }
        for (words, ((conf, _, _), ti, tied)) in best {
            if tied {
                continue;
            }
            v.alias_max_words = v.alias_max_words.max(words.len());
            v.aliases.insert(
                words,
                AliasHit {
                    term: ti,
                    confidence: conf,
                },
            );
        }
        v
    }

    /// The indexed terms, merged.
    pub fn terms(&self) -> &[Term] {
        &self.terms
    }

    /// Number of indexed spoken forms, the terms' own names included.
    pub fn form_count(&self) -> usize {
        self.forms.len()
    }

    /// Number of terms.
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// True when there is no term.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
}
