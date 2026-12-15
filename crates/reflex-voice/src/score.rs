//! Scoring for the speech benchmark: text normalization, word error rate,
//! trigger-phrase exact match and latency percentiles.
//!
//! Everything here is pure and needs no model or audio.
//!
//! # Normalization
//!
//! [`normalize`] is applied to both reference and hypothesis before any
//! comparison:
//!
//! 1. Lowercase (Unicode).
//! 2. Fold common Latin diacritics to ASCII (`Zoë` -> `zoe`, `Siobhán` -> `siobhan`).
//! 3. Delete apostrophes (`don't` -> `dont`, `Jack's` -> `jacks`). Contractions
//!    are not expanded, so `do not` and `don't` differ.
//! 4. `&` becomes the word `and`, `%` becomes `percent`.
//! 5. Every other character that is not a letter or digit becomes a space
//!    (punctuation, hyphens, symbols).
//! 6. Each run of digits that forms a whole word and is at most 999 is spelled
//!    out in words (`2` -> `two`, `15` -> `fifteen`, `42` -> `forty two`).
//!    Larger numbers are kept as digits.
//! 7. Split on whitespace.

/// Normalizes text into the word sequence used for scoring. See the module docs.
pub fn normalize(text: &str) -> Vec<String> {
    let mut cleaned = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            match lower {
                '\'' | '\u{2019}' | '\u{2018}' | '`' => {}
                '&' => cleaned.push_str(" and "),
                '%' => cleaned.push_str(" percent "),
                c => {
                    let folded = fold_diacritic(c);
                    if folded.is_alphanumeric() {
                        cleaned.push(folded);
                    } else {
                        cleaned.push(' ');
                    }
                }
            }
        }
    }
    let mut words = Vec::new();
    for w in cleaned.split_whitespace() {
        if w.chars().all(|c| c.is_ascii_digit()) {
            match w.parse::<u32>() {
                Ok(n) if n <= 999 => words.extend(number_words(n)),
                _ => words.push(w.to_string()),
            }
        } else {
            words.push(w.to_string());
        }
    }
    words
}

/// Normalized text joined with single spaces.
pub fn normalize_joined(text: &str) -> String {
    normalize(text).join(" ")
}

fn fold_diacritic(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ś' | 'š' | 'ş' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        'ť' => 't',
        'ğ' => 'g',
        other => other,
    }
}

fn number_words(n: u32) -> Vec<String> {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let mut out = Vec::new();
    let mut rest = n;
    if rest >= 100 {
        out.push(ONES[(rest / 100) as usize].to_string());
        out.push("hundred".to_string());
        rest %= 100;
        if rest == 0 {
            return out;
        }
    }
    if rest < 20 {
        out.push(ONES[rest as usize].to_string());
    } else {
        out.push(TENS[(rest / 10) as usize].to_string());
        if rest % 10 != 0 {
            out.push(ONES[(rest % 10) as usize].to_string());
        }
    }
    out
}

/// Edit counts from aligning a hypothesis to a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct EditCounts {
    /// Reference words replaced by another word.
    pub substitutions: usize,
    /// Reference words missing from the hypothesis.
    pub deletions: usize,
    /// Hypothesis words not in the reference.
    pub insertions: usize,
    /// Number of reference words.
    pub reference_words: usize,
}

impl EditCounts {
    /// Total edits: substitutions + deletions + insertions.
    pub fn errors(&self) -> usize {
        self.substitutions + self.deletions + self.insertions
    }

    /// Word error rate of this pair. With an empty reference it is 0.0 for an
    /// empty hypothesis and 1.0 otherwise (any insertion counts as fully wrong),
    /// so the value is always finite.
    pub fn wer(&self) -> f64 {
        if self.reference_words == 0 {
            return if self.insertions == 0 { 0.0 } else { 1.0 };
        }
        self.errors() as f64 / self.reference_words as f64
    }

    /// Adds another pair's counts, for corpus-level WER.
    pub fn add(&mut self, other: &EditCounts) {
        self.substitutions += other.substitutions;
        self.deletions += other.deletions;
        self.insertions += other.insertions;
        self.reference_words += other.reference_words;
    }
}

/// Aligns two word sequences with minimum edit distance (Levenshtein over
/// words, all edits cost 1) and counts each edit type. Among alignments of
/// equal cost, substitutions are preferred over a deletion plus an insertion.
pub fn align(reference: &[String], hypothesis: &[String]) -> EditCounts {
    let n = reference.len();
    let m = hypothesis.len();
    // cost[i][j], with (subs, dels, ins) carried for the chosen path.
    let mut prev: Vec<(usize, EditCounts)> = (0..=m)
        .map(|j| {
            (
                j,
                EditCounts {
                    insertions: j,
                    ..EditCounts::default()
                },
            )
        })
        .collect();
    for i in 1..=n {
        let mut cur: Vec<(usize, EditCounts)> = Vec::with_capacity(m + 1);
        cur.push((
            i,
            EditCounts {
                deletions: i,
                ..EditCounts::default()
            },
        ));
        for j in 1..=m {
            let same = reference[i - 1] == hypothesis[j - 1];
            let (dc, de) = prev[j - 1];
            let diag_cost = dc + usize::from(!same);
            let mut diag = de;
            if !same {
                diag.substitutions += 1;
            }
            let (uc, ue) = prev[j];
            let mut up = ue;
            up.deletions += 1;
            let (lc, le) = cur[j - 1];
            let mut left = le;
            left.insertions += 1;
            let best = if diag_cost <= uc + 1 && diag_cost <= lc + 1 {
                (diag_cost, diag)
            } else if uc <= lc {
                (uc + 1, up)
            } else {
                (lc + 1, left)
            };
            cur.push(best);
        }
        prev = cur;
    }
    let mut counts = prev[m].1;
    counts.reference_words = n;
    counts
}

/// Edit counts between two texts after [`normalize`].
pub fn word_edits(reference: &str, hypothesis: &str) -> EditCounts {
    align(&normalize(reference), &normalize(hypothesis))
}

/// Word error rate between two texts after [`normalize`].
pub fn wer(reference: &str, hypothesis: &str) -> f64 {
    word_edits(reference, hypothesis).wer()
}

/// True when the normalized `trigger` occurs in the normalized `hypothesis` as
/// a contiguous run of whole words. An empty trigger never matches.
///
/// This is the "exact match on trigger phrases" metric: the trigger must be
/// transcribed exactly (after normalization), but other words around it may
/// differ.
pub fn trigger_exact_match(trigger: &str, hypothesis: &str) -> bool {
    let t = normalize(trigger);
    let h = normalize(hypothesis);
    if t.is_empty() || t.len() > h.len() {
        return false;
    }
    h.windows(t.len()).any(|w| w == t.as_slice())
}

/// True when both texts are equal after normalization.
pub fn sentence_exact_match(reference: &str, hypothesis: &str) -> bool {
    normalize(reference) == normalize(hypothesis)
}

/// Percentile by the nearest-rank method: sort ascending, take the value at
/// rank `ceil(p / 100 * n)` (1-based). `p` is clamped to 0..=100, and p = 0
/// returns the minimum. Returns `None` for an empty input. NaN values are
/// ignored.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().filter(|x| !x.is_nan()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let p = p.clamp(0.0, 100.0);
    let rank = ((p / 100.0) * v.len() as f64).ceil() as usize;
    Some(v[rank.max(1) - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn normalize_lowercases_and_strips_punctuation() {
        assert_eq!(normalize("Open Slack, please!"), w("open slack please"));
        assert_eq!(normalize("  new   tab. "), w("new tab"));
        assert_eq!(
            normalize("Search for \"invoices\"?"),
            w("search for invoices")
        );
    }

    #[test]
    fn normalize_apostrophes_hyphens_symbols() {
        assert_eq!(normalize("Don't message Jack"), w("dont message jack"));
        assert_eq!(normalize("don’t"), w("dont"));
        assert_eq!(normalize("do-not-disturb"), w("do not disturb"));
        assert_eq!(normalize("Tom & Jerry"), w("tom and jerry"));
        assert_eq!(normalize("50%"), w("fifty percent"));
    }

    #[test]
    fn normalize_diacritics() {
        assert_eq!(normalize("Zoë"), w("zoe"));
        assert_eq!(normalize("Siobhán Nguyễn"), normalize("siobhan nguyễn"));
        assert_eq!(normalize("Siobhán"), w("siobhan"));
    }

    #[test]
    fn normalize_numbers() {
        assert_eq!(normalize("2"), w("two"));
        assert_eq!(normalize("15 tabs"), w("fifteen tabs"));
        assert_eq!(normalize("42"), w("forty two"));
        assert_eq!(normalize("100"), w("one hundred"));
        assert_eq!(normalize("305"), w("three hundred five"));
        assert_eq!(normalize("0"), w("zero"));
        assert_eq!(normalize("2026"), w("2026"));
        assert_eq!(normalize("tab3"), w("tab3"));
    }

    #[test]
    fn normalize_empty() {
        assert!(normalize("").is_empty());
        assert!(normalize(" ,.!? ").is_empty());
    }

    #[test]
    fn wer_identical_is_zero() {
        assert_eq!(wer("open Slack", "Open slack."), 0.0);
    }

    #[test]
    fn wer_substitution() {
        let e = word_edits("open slack", "open slag");
        assert_eq!(
            e,
            EditCounts {
                substitutions: 1,
                deletions: 0,
                insertions: 0,
                reference_words: 2
            }
        );
        assert_eq!(e.wer(), 0.5);
    }

    #[test]
    fn wer_deletion() {
        let e = word_edits("message jack on slack", "message jack slack");
        assert_eq!(e.deletions, 1);
        assert_eq!(e.substitutions, 0);
        assert_eq!(e.insertions, 0);
        assert_eq!(e.wer(), 0.25);
    }

    #[test]
    fn wer_insertion() {
        let e = word_edits("open slack", "please open slack now");
        assert_eq!(e.insertions, 2);
        assert_eq!(e.errors(), 2);
        assert_eq!(e.wer(), 1.0);
    }

    #[test]
    fn wer_mixed() {
        // ref: message jack on slack  hyp: message jacques slack please
        // Minimum cost is 3. S+D+I and S+S+S tie; the tie-break picks
        // substitutions, so this is three substitutions.
        let e = word_edits("message jack on slack", "message jacques slack please");
        assert_eq!(e.errors(), 3);
        assert_eq!(e.substitutions, 3);
        assert_eq!(e.wer(), 0.75);
        // Deletion and insertion together where no substitution path is as
        // cheap: ref "a b c d e", hyp "b c d e f" costs D(a) + I(f) = 2,
        // while substituting all five would cost 5.
        let e = align(&w("a b c d e"), &w("b c d e f"));
        assert_eq!(
            (e.substitutions, e.deletions, e.insertions),
            (0, 1, 1),
            "{e:?}"
        );
        assert_eq!(e.wer(), 0.4);
    }

    #[test]
    fn wer_empty_hypothesis_is_all_deletions() {
        let e = word_edits("turn on do not disturb", "");
        assert_eq!(e.deletions, 5);
        assert_eq!(e.wer(), 1.0);
    }

    #[test]
    fn wer_empty_reference() {
        assert_eq!(wer("", ""), 0.0);
        assert_eq!(wer("", "hello"), 1.0);
    }

    #[test]
    fn wer_prefers_substitution_over_del_ins() {
        let e = word_edits("a b c", "a x c");
        assert_eq!(e.substitutions, 1);
        assert_eq!(e.deletions + e.insertions, 0);
    }

    #[test]
    fn corpus_wer_sums_counts() {
        let mut total = EditCounts::default();
        total.add(&word_edits("open slack", "open slag")); // 1 of 2
        total.add(&word_edits("go back", "go back")); // 0 of 2
        total.add(&word_edits("new tab", "")); // 2 of 2
        assert_eq!(total.reference_words, 6);
        assert_eq!(total.errors(), 3);
        assert_eq!(total.wer(), 0.5);
    }

    #[test]
    fn trigger_match_contiguous_words() {
        assert!(trigger_exact_match(
            "open Slack",
            "Open Slack and message Jack."
        ));
        assert!(trigger_exact_match(
            "message Jack",
            "please message jack now"
        ));
        assert!(!trigger_exact_match("open Slack", "open slag"));
        assert!(!trigger_exact_match("message Jack", "message the jack"));
        // Whole words only: "slack" must not match inside "slacker".
        assert!(!trigger_exact_match("open slack", "open slacker"));
        assert!(!trigger_exact_match("", "anything"));
        assert!(!trigger_exact_match("open slack", ""));
        assert!(trigger_exact_match(
            "Don't message Jack",
            "dont message jack"
        ));
        assert!(!trigger_exact_match("don't message Jack", "message jack"));
        assert!(trigger_exact_match("message Zoë", "message Zoe"));
    }

    #[test]
    fn sentence_match() {
        assert!(sentence_exact_match("Scroll down.", "scroll down"));
        assert!(!sentence_exact_match("scroll down", "scroll down please"));
    }

    #[test]
    fn percentile_nearest_rank() {
        let v = [15.0, 20.0, 35.0, 40.0, 50.0];
        assert_eq!(percentile(&v, 5.0), Some(15.0));
        assert_eq!(percentile(&v, 30.0), Some(20.0));
        assert_eq!(percentile(&v, 40.0), Some(20.0));
        assert_eq!(percentile(&v, 50.0), Some(35.0));
        assert_eq!(percentile(&v, 95.0), Some(50.0));
        assert_eq!(percentile(&v, 100.0), Some(50.0));
        assert_eq!(percentile(&v, 0.0), Some(15.0));
    }

    #[test]
    fn percentile_unsorted_and_edge_cases() {
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 50.0), Some(2.0));
        assert_eq!(percentile(&[], 50.0), None);
        assert_eq!(percentile(&[7.0], 95.0), Some(7.0));
        assert_eq!(percentile(&[f64::NAN, 4.0], 50.0), Some(4.0));
        let hundred: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&hundred, 50.0), Some(50.0));
        assert_eq!(percentile(&hundred, 95.0), Some(95.0));
        assert_eq!(percentile(&hundred, 99.5), Some(100.0));
    }
}
