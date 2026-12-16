//! What the fake helper (`reflex-voice-fake-helper`) answers, so tests of
//! this crate and of the app can predict it. No model is involved.

/// Encoder name in the fake helper's sound lines, unless `--encoder-id` is given.
pub const ENCODER: &str = "fake-encoder-v1";

/// Dimension of the fake sound vectors.
pub const DIM: usize = 8;

/// The fake vector of a word: depends only on the word (case-insensitive),
/// values in [-1, 1]. The fake utterance vector is the mean of its words'.
pub fn word_vector(word: &str) -> Vec<f32> {
    // FNV-1a over the word, then one LCG step per dimension.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in word.to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    (0..DIM)
        .map(|_| {
            h = h
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((h >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_vectors_are_deterministic_and_distinct() {
        assert_eq!(word_vector("Slack"), word_vector("slack"));
        assert_ne!(word_vector("slack"), word_vector("open"));
        assert_eq!(word_vector("open").len(), DIM);
        assert!(word_vector("open").iter().all(|v| (-1.0..=1.0).contains(v)));
    }
}
