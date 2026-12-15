//! Slot resolution through the entity cache.
//!
//! Exact lookups go through [`Store::find_entities`], which ignores case and
//! returns the most recently used entity first. For fuzzy and phonetic
//! lookups the resolver keeps an index of the cached names, read once with
//! [`Store::entities`]: a heard name that is not in the cache is compared
//! with every cached name of the right app and kind, and the names that come
//! close are looked up exactly.
//!
//! The resolver never writes to the store. The entity cache records who
//! resolved a name ([`reflex_types::ResolvedBy`]: the decision model, the
//! user or an app API), and tier 1 is none of those.

use crate::normalize::{fold_numbers, is_protected, raw_words};
use crate::phonetic::similarity;
use reflex_types::{AppId, Entity, SlotType, Store, StoreError};
use std::sync::Arc;

/// Score of a match on the first word of a longer cached name, relative to
/// a match on the whole name: `jack` for `Jack Smith`.
pub const FIRST_NAME_FACTOR: f32 = 0.92;

/// How a slot's words resolved against the entity cache.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityLookup {
    /// One entity, with the similarity of the heard words to its name.
    Resolved(Entity, f32),
    /// Several entities fit. They are listed best first, then most recently
    /// used first.
    Ambiguous(Vec<Entity>),
    /// No cached entity fits.
    NotFound,
}

#[derive(Debug, Clone)]
struct IndexedName {
    words: Vec<String>,
    name: String,
    app: AppId,
    kind: SlotType,
}

/// Looks slot words up in the entity cache, exactly, then fuzzily.
#[derive(Clone)]
pub struct EntityResolver {
    store: Option<Arc<dyn Store>>,
    index: Vec<IndexedName>,
    margin: f32,
}

impl std::fmt::Debug for EntityResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityResolver")
            .field("names", &self.index.len())
            .field("has_store", &self.store.is_some())
            .finish()
    }
}

fn words_of(name: &str) -> Vec<String> {
    fold_numbers(raw_words(name))
}

impl EntityResolver {
    /// A resolver with no store: every lookup is `NotFound`.
    pub fn empty() -> Self {
        EntityResolver {
            store: None,
            index: Vec::new(),
            margin: 0.05,
        }
    }

    /// Reads the cached names once. Two fuzzy candidates closer than
    /// `margin` are ambiguous.
    pub fn new(store: Arc<dyn Store>, margin: f32) -> Result<Self, StoreError> {
        let mut index: Vec<IndexedName> = Vec::new();
        for e in store.entities()? {
            let words = words_of(&e.name);
            if words.is_empty() {
                continue;
            }
            let dup = index
                .iter()
                .any(|i| i.words == words && i.app == e.app && i.kind == e.kind);
            if !dup {
                index.push(IndexedName {
                    words,
                    name: e.name.clone(),
                    app: e.app.clone(),
                    kind: e.kind,
                });
            }
        }
        Ok(EntityResolver {
            store: Some(store),
            index,
            margin,
        })
    }

    /// Every distinct cached name with its kind, for the vocabulary of
    /// fuzzy names.
    pub fn names(&self) -> impl Iterator<Item = (&str, SlotType)> {
        self.index.iter().map(|i| (i.name.as_str(), i.kind))
    }

    /// Resolves heard words (already normalized) for a slot of `kind` in
    /// `app`. With `fuzzy` false only exact names count.
    pub fn resolve(
        &self,
        heard: &[String],
        app: Option<&AppId>,
        kind: SlotType,
        fuzzy: bool,
    ) -> Result<EntityLookup, StoreError> {
        let Some(store) = &self.store else {
            return Ok(EntityLookup::NotFound);
        };
        if heard.is_empty() {
            return Ok(EntityLookup::NotFound);
        }
        let text = heard.join(" ");
        let exact = store.find_entities(&text, app, Some(kind))?;
        match exact.len() {
            0 => {}
            1 => return Ok(EntityLookup::Resolved(exact[0].clone(), 1.0)),
            _ => return Ok(EntityLookup::Ambiguous(exact)),
        }
        if !fuzzy {
            return Ok(EntityLookup::NotFound);
        }

        // Fuzzy: score every cached name of the right app and kind.
        let mut scored: Vec<(f32, &IndexedName)> = Vec::new();
        for entry in self
            .index
            .iter()
            .filter(|i| i.kind == kind && app.is_none_or(|a| *a == i.app))
        {
            if let Some(s) = name_score(heard, &entry.words) {
                scored.push((s, entry));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let Some(&(top, _)) = scored.first() else {
            return Ok(EntityLookup::NotFound);
        };
        let mut found: Vec<Entity> = Vec::new();
        for (_, entry) in scored.iter().filter(|(s, _)| top - s < self.margin) {
            for e in store.find_entities(&entry.name, Some(&entry.app), Some(kind))? {
                if !found.contains(&e) {
                    found.push(e);
                }
            }
        }
        Ok(match found.len() {
            0 => EntityLookup::NotFound,
            1 => EntityLookup::Resolved(found.remove(0), top),
            _ => EntityLookup::Ambiguous(found),
        })
    }

    /// Spans of the words that name a cached entity of `kind` in `app`,
    /// longest first. Used by tier 2, where the request is a paraphrase and
    /// no trigger says where the name is.
    pub fn find_in(
        &self,
        words: &[String],
        app: Option<&AppId>,
        kind: SlotType,
    ) -> Vec<Vec<String>> {
        let mut spans: Vec<Vec<String>> = Vec::new();
        for len in (1..=3usize).rev() {
            for start in 0..words.len().saturating_sub(len - 1) {
                let span = &words[start..start + len];
                if span.iter().any(|w| is_protected(w)) {
                    continue;
                }
                let hit = self.index.iter().any(|i| {
                    i.kind == kind
                        && app.is_none_or(|a| *a == i.app)
                        && name_score(span, &i.words).is_some()
                });
                if hit && !spans.iter().any(|s| s == span) {
                    spans.push(span.to_vec());
                }
            }
        }
        spans
    }
}

/// Similarity of heard words to a cached name's words: the product of the
/// word similarities when the word counts agree, or the first word's
/// similarity times [`FIRST_NAME_FACTOR`] when one word was heard for a
/// longer name. Protected words (verbs, negations) never stand for a name.
fn name_score(heard: &[String], name: &[String]) -> Option<f32> {
    if heard.iter().any(|w| is_protected(w)) {
        return None;
    }
    if heard.len() == name.len() {
        heard
            .iter()
            .zip(name)
            .try_fold(1.0f32, |acc, (h, n)| similarity(h, n).map(|s| acc * s))
    } else if heard.len() == 1 && name.len() > 1 {
        similarity(&heard[0], &name[0]).map(|s| s * FIRST_NAME_FACTOR)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        words_of(s)
    }

    #[test]
    fn name_scores() {
        assert_eq!(name_score(&w("jack smith"), &w("Jack Smith")), Some(1.0));
        assert!(name_score(&w("jon"), &w("John")).unwrap() < 1.0);
        let first = name_score(&w("maria"), &w("Maria Garcia")).unwrap();
        assert!((first - FIRST_NAME_FACTOR).abs() < 1e-6);
        assert_eq!(name_score(&w("jack"), &w("Maria Garcia")), None);
        assert_eq!(name_score(&w("mute"), &w("Mute")), None);
        assert_eq!(name_score(&w("a b c"), &w("x y")), None);
    }
}
