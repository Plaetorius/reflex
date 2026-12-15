//! A deterministic, dependency-free embedder.

use reflex_types::{DecideError, Embedder};

/// Cosine similarity of two vectors. Zero when either has zero length or the
/// lengths differ.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// A hashing embedder: lowercased words and character trigrams of each word,
/// hashed with signed feature hashing into a fixed-size unit vector.
///
/// It is the test double for [`Embedder`] and a usable zero-download default
/// for shortlisting. It knows spelling, not meaning: "launch" and "open" are
/// unrelated to it. Same input, same vector, on every machine.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    dim: usize,
    name: String,
}

impl HashEmbedder {
    /// Default number of dimensions.
    pub const DEFAULT_DIM: usize = 512;

    /// Weight of a whole word feature.
    const WORD_WEIGHT: f32 = 1.0;
    /// Weight of a character trigram feature.
    const TRIGRAM_WEIGHT: f32 = 0.35;

    /// An embedder with `dim` dimensions. `dim` is raised to at least 16.
    pub fn new(dim: usize) -> Self {
        let dim = dim.max(16);
        HashEmbedder {
            dim,
            name: format!("hash-embedder-{dim}"),
        }
    }

    /// Number of dimensions of every vector it returns.
    pub fn dim(&self) -> usize {
        self.dim
    }

    fn add(&self, v: &mut [f32], feature: &str, weight: f32) {
        let h = fnv1a(feature.as_bytes());
        // The low bits pick the bucket, a high bit picks the sign, so that
        // collisions cancel out on average instead of piling up.
        let bucket = (h % self.dim as u64) as usize;
        let sign = if (h >> 63) & 1 == 0 { 1.0 } else { -1.0 };
        v[bucket] += sign * weight;
    }
}

impl Default for HashEmbedder {
    fn default() -> Self {
        Self::new(Self::DEFAULT_DIM)
    }
}

/// Lowercased words: runs of letters, digits and apostrophes.
pub(crate) fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| w.replace('\u{2019}', "'").to_lowercase())
        .map(|w| w.trim_matches('\'').to_owned())
        .filter(|w| !w.is_empty())
        .collect()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // Final avalanche so that nearby inputs spread over the high bits too.
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

impl Embedder for HashEmbedder {
    fn name(&self) -> &str {
        &self.name
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>, DecideError> {
        let mut v = vec![0.0f32; self.dim];
        let ws = words(text);
        if ws.is_empty() {
            // Every empty text maps to the same unit vector.
            self.add(&mut v, "\u{0}empty", 1.0);
        }
        for w in &ws {
            self.add(&mut v, &format!("w:{w}"), Self::WORD_WEIGHT);
            let padded: Vec<char> = format!("#{w}#").chars().collect();
            for tri in padded.windows(3) {
                let tri: String = tri.iter().collect();
                self.add(&mut v, &format!("t:{tri}"), Self::TRIGRAM_WEIGHT);
            }
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm == 0.0 {
            // Every feature cancelled out. Fall back to the empty vector so
            // the result is still unit length.
            let mut e = vec![0.0f32; self.dim];
            self.add(&mut e, "\u{0}empty", 1.0);
            return Ok(e);
        }
        for x in &mut v {
            *x /= norm;
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(v: &[f32]) -> f32 {
        v.iter().map(|x| x * x).sum::<f32>().sqrt()
    }

    #[test]
    fn vectors_are_unit_length() {
        let e = HashEmbedder::default();
        for text in [
            "open slack",
            "",
            "   ",
            "Message Jack Smith on Slack!",
            "ü ß 漢字",
        ] {
            let v = e.embed(text).unwrap();
            assert_eq!(v.len(), HashEmbedder::DEFAULT_DIM);
            assert!((norm(&v) - 1.0).abs() < 1e-5, "{text:?}: {}", norm(&v));
        }
    }

    #[test]
    fn embedding_is_deterministic() {
        let a = HashEmbedder::new(128);
        let b = HashEmbedder::new(128);
        assert_eq!(
            a.embed("mute slack").unwrap(),
            b.embed("mute slack").unwrap()
        );
        assert_eq!(
            a.embed("Mute  SLACK").unwrap(),
            a.embed("mute slack").unwrap()
        );
    }

    #[test]
    fn similar_texts_are_closer_than_unrelated_ones() {
        let e = HashEmbedder::default();
        let q = e.embed("message jack on slack").unwrap();
        let near = e.embed("send a message to jack on slack").unwrap();
        let far = e.embed("scroll down the page").unwrap();
        assert!(cosine(&q, &near) > cosine(&q, &far) + 0.2);
        let typo = e.embed("mesage jack").unwrap();
        let other = e.embed("weather tomorrow").unwrap();
        let mj = e.embed("message jack").unwrap();
        assert!(cosine(&mj, &typo) > cosine(&mj, &other));
    }

    #[test]
    fn cosine_edge_cases() {
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn words_split_and_fold() {
        assert_eq!(
            words("Don’t message JACK, ok?"),
            vec!["don't", "message", "jack", "ok"]
        );
    }
}
