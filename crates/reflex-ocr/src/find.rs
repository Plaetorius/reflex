//! Finding a description among recognised lines.
//!
//! Words on both sides are normalised the way `reflex-app`'s accessibility
//! locator does it ([`reflex_match::normalize`]): lowercase, numbers folded
//! to digits, French and Latin accents folded, stopwords dropped. A word
//! matches exactly, or fuzzily (a prefix of 3+ letters, a plural `s`, or a
//! small edit distance on words of 4+ letters, never on numbers), which also
//! absorbs OCR slips such as a dropped accent.
//!
//! Role words (`button`, `field`, `bouton`, …) describe an accessibility
//! role that a picture does not have: they need not be on screen, but count
//! when they are. Every other word must be found, all in one line.
//!
//! A line scores by tier: 3 when its words are exactly the description, 2
//! when the description is a run of its words in order, 1 otherwise; then
//! fewer fuzzy words. Only a clear lead is [`TextMatch::Found`]; a tie is
//! [`TextMatch::Ambiguous`], in reading order.

use crate::{PixelRect, TextLine};
use reflex_match::normalize::{fold_numbers, raw_words};
use reflex_match::phonetic::edit_distance;

/// The most candidates [`TextMatch::Ambiguous`] carries.
pub const MAX_CANDIDATES: usize = 5;

/// One of several equally good places.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate<R = PixelRect> {
    /// The box: the matched words when word boxes are known, else the line.
    pub bbox: R,
    /// The whole line's text.
    pub text: String,
}

/// The outcome of [`find_text`]. `R` is [`PixelRect`] from [`find_text`]
/// and [`crate::PointRect`] after [`TextMatch::map`].
#[derive(Debug, Clone, PartialEq)]
pub enum TextMatch<R = PixelRect> {
    /// One clear best place.
    Found {
        /// The box: the matched words when word boxes are known, else the
        /// line.
        bbox: R,
        /// The whole line's text.
        text: String,
    },
    /// Several places with no clear lead, at most [`MAX_CANDIDATES`], in
    /// reading order.
    Ambiguous {
        /// The places.
        candidates: Vec<Candidate<R>>,
    },
    /// No line holds the description.
    NotFound,
}

impl<R> TextMatch<R> {
    /// The same outcome with every box mapped by `f`.
    pub fn map<S>(self, f: impl Fn(R) -> S) -> TextMatch<S> {
        match self {
            TextMatch::Found { bbox, text } => TextMatch::Found {
                bbox: f(bbox),
                text,
            },
            TextMatch::Ambiguous { candidates } => TextMatch::Ambiguous {
                candidates: candidates
                    .into_iter()
                    .map(|c| Candidate {
                        bbox: f(c.bbox),
                        text: c.text,
                    })
                    .collect(),
            },
            TextMatch::NotFound => TextMatch::NotFound,
        }
    }
}

/// Lowercase letters with French and other Latin accents removed (the same
/// folding as `reflex-app`'s locator).
fn fold(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' => out.push('a'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' | 'í' | 'ì' => out.push('i'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => out.push('o'),
            'ù' | 'û' | 'ü' | 'ú' => out.push('u'),
            'ç' => out.push('c'),
            'ñ' => out.push('n'),
            'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Words that carry no description of their own, in both languages.
const STOPWORDS: &[&str] = &[
    "the", "a", "an", "my", "your", "our", "this", "that", "these", "those", "it", "its", "of",
    "with", "called", "named", "labeled", "labelled", "saying", "says", "which", "is", "are", "le",
    "la", "les", "l", "un", "une", "mon", "ma", "mes", "ton", "ta", "tes", "votre", "vos", "notre",
    "de", "du", "des", "d", "avec", "nomme", "nommee", "appele", "appelee", "qui", "est", "sont",
    "ce", "cet", "cette", "ces", "sur", "au", "aux", "in", "dans", "text", "texte", "word",
    "words", "mot", "mots",
];

/// Accessibility role words: a picture has no roles, so these are optional.
const ROLE_WORDS: &[&str] = &[
    "button",
    "buttons",
    "field",
    "box",
    "input",
    "bar",
    "link",
    "links",
    "tab",
    "tabs",
    "icon",
    "label",
    "title",
    "heading",
    "header",
    "checkbox",
    "row",
    "cell",
    "item",
    "option",
    "menu",
    "bouton",
    "boutons",
    "champ",
    "zone",
    "barre",
    "lien",
    "liens",
    "onglet",
    "onglets",
    "icone",
    "etiquette",
    "titre",
    "case",
    "ligne",
    "cellule",
    "element",
];

/// Normalised words of a piece of text: [`raw_words`], numbers folded,
/// accents folded, stopwords dropped.
fn norm_words(text: &str) -> Vec<String> {
    fold_numbers(raw_words(text))
        .into_iter()
        .map(|w| fold(&w))
        .filter(|w| !w.is_empty() && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// Light fuzzy match of a described word against an on-screen word.
fn similar(said: &str, shown: &str) -> bool {
    let (a, b) = (said.chars().count(), shown.chars().count());
    if a >= 3 && shown.starts_with(said) {
        return true;
    }
    if shown.strip_suffix('s') == Some(said) || said.strip_suffix('s') == Some(shown) {
        return true;
    }
    if a < 4 || b < 4 || said.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let limit = if a.max(b) >= 8 { 2 } else { 1 };
    edit_distance(said, shown) <= limit
}

/// A normalised word of a line and the box of the token it came from.
struct LineWord {
    word: String,
    bbox: PixelRect,
}

fn line_words(line: &TextLine) -> Vec<LineWord> {
    let mut out = Vec::new();
    if line.words.is_empty() {
        for word in norm_words(&line.text) {
            out.push(LineWord {
                word,
                bbox: line.bbox,
            });
        }
    } else {
        for tok in &line.words {
            for word in norm_words(&tok.text) {
                out.push(LineWord {
                    word,
                    bbox: tok.bbox,
                });
            }
        }
    }
    out
}

/// Score key: higher is better.
type Key = (u8, i32);

struct Scored {
    key: Key,
    bbox: PixelRect,
    line: usize,
}

/// Matches `required` (and optional `roles`) in one line.
fn score_line(
    words: &[LineWord],
    required: &[String],
    roles: &[String],
) -> Option<(Key, PixelRect)> {
    let mut used = vec![false; words.len()];
    let mut positions = Vec::with_capacity(required.len());
    let mut fuzzy = 0;
    for w in required {
        let exact = (0..words.len()).find(|&i| !used[i] && words[i].word == *w);
        let pos = match exact {
            Some(i) => i,
            None => {
                let i = (0..words.len()).find(|&i| !used[i] && similar(w, &words[i].word))?;
                fuzzy += 1;
                i
            }
        };
        used[pos] = true;
        positions.push(pos);
    }
    for r in roles {
        if let Some(i) = (0..words.len()).find(|&i| !used[i] && words[i].word == *r) {
            used[i] = true;
            positions.push(i);
        }
    }
    let in_order_run = positions.windows(2).all(|p| p[1] == p[0] + 1);
    let tier = if positions.len() == words.len() && in_order_run {
        3
    } else if in_order_run {
        2
    } else {
        1
    };
    let bbox = positions
        .iter()
        .map(|&i| words[i].bbox)
        .reduce(|a, b| a.union(&b))?;
    Some(((tier, -fuzzy), bbox))
}

/// Finds the place of `description_words` among `lines`. The words may be
/// raw (`["Envoyer", "le", "message"]`) or already normalised by the
/// caller; they are normalised again here.
pub fn find_text(lines: &[TextLine], description_words: &[String]) -> TextMatch {
    // Joined first, so `twenty five` folds to `25`.
    let all = norm_words(&description_words.join(" "));
    let (roles, mut required): (Vec<String>, Vec<String>) = all
        .iter()
        .cloned()
        .partition(|w| ROLE_WORDS.contains(&w.as_str()));
    let roles = if required.is_empty() {
        required = roles;
        Vec::new()
    } else {
        roles
    };
    if required.is_empty() {
        return TextMatch::NotFound;
    }

    let mut scored: Vec<Scored> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let (key, bbox) = score_line(&line_words(line), &required, &roles)?;
            Some(Scored { key, bbox, line: i })
        })
        .collect();
    if scored.is_empty() {
        return TextMatch::NotFound;
    }
    scored.sort_by_key(|s| std::cmp::Reverse(s.key));
    let best = scored[0].key;
    let mut top: Vec<&Scored> = scored.iter().filter(|s| s.key == best).collect();
    if top.len() == 1 {
        let s = top[0];
        return TextMatch::Found {
            bbox: s.bbox,
            text: lines[s.line].text.clone(),
        };
    }
    // Reading order: rows of similar height top to bottom, then left to
    // right.
    top.sort_by(|a, b| {
        let row = |s: &Scored| (s.bbox.y / s.bbox.height.max(1.0)).round() as i64;
        row(a).cmp(&row(b)).then(a.bbox.x.total_cmp(&b.bbox.x))
    });
    TextMatch::Ambiguous {
        candidates: top
            .into_iter()
            .take(MAX_CANDIDATES)
            .map(|s| Candidate {
                bbox: s.bbox,
                text: lines[s.line].text.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextWord;

    fn line(text: &str, x: f64, y: f64) -> TextLine {
        // Words laid out 10 px per character plus a space.
        let mut words = Vec::new();
        let mut cx = x;
        for t in text.split_whitespace() {
            let w = t.chars().count() as f64 * 10.0;
            words.push(TextWord {
                text: t.into(),
                bbox: PixelRect::new(cx, y, w, 20.0),
            });
            cx += w + 10.0;
        }
        TextLine {
            text: text.into(),
            bbox: PixelRect::new(x, y, cx - 10.0 - x, 20.0),
            confidence: 1.0,
            words,
        }
    }

    fn ws(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn screen() -> Vec<TextLine> {
        vec![
            line("Inbox", 10.0, 10.0),
            line("Send message", 10.0, 40.0),
            line("Préférences système", 10.0, 70.0),
            line("Open recent file", 200.0, 10.0),
            line("Open file", 200.0, 40.0),
            line("Draft", 10.0, 100.0),
            line("Draft", 200.0, 100.0),
            line("Total 42 items", 10.0, 130.0),
        ]
    }

    #[test]
    fn exact_line_is_found() {
        match find_text(&screen(), &ws("inbox")) {
            TextMatch::Found { text, bbox } => {
                assert_eq!(text, "Inbox");
                assert_eq!(bbox, PixelRect::new(10.0, 10.0, 50.0, 20.0));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn role_word_is_optional() {
        let TextMatch::Found { text, .. } = find_text(&screen(), &ws("the send button")) else {
            panic!("not found");
        };
        assert_eq!(text, "Send message");
    }

    #[test]
    fn match_inside_a_line_gets_the_word_box() {
        let TextMatch::Found { bbox, .. } = find_text(&screen(), &ws("message")) else {
            panic!("not found");
        };
        // "Send " is 50 px; "message" starts at 10 + 40 + 10.
        assert_eq!(bbox, PixelRect::new(60.0, 40.0, 70.0, 20.0));
    }

    #[test]
    fn accents_and_case_fold_both_ways() {
        for q in ["preferences systeme", "Préférences", "PREFERENCES"] {
            let TextMatch::Found { text, .. } = find_text(&screen(), &ws(q)) else {
                panic!("{q} not found");
            };
            assert_eq!(text, "Préférences système");
        }
    }

    #[test]
    fn ocr_slip_is_absorbed() {
        let lines = vec![line("Settmgs", 0.0, 0.0), line("Help", 0.0, 30.0)];
        let TextMatch::Found { text, .. } = find_text(&lines, &ws("settings")) else {
            panic!("not found");
        };
        assert_eq!(text, "Settmgs");
    }

    #[test]
    fn exact_line_leads_over_longer_line() {
        // Both lines hold "open" and "file"; the line that is exactly the
        // description wins.
        let TextMatch::Found { text, .. } = find_text(&screen(), &ws("open file")) else {
            panic!("not found");
        };
        assert_eq!(text, "Open file");
    }

    #[test]
    fn number_words_fold() {
        let TextMatch::Found { text, .. } = find_text(&screen(), &ws("forty two items")) else {
            panic!("not found");
        };
        assert_eq!(text, "Total 42 items");
    }

    #[test]
    fn same_text_twice_is_ambiguous_in_reading_order() {
        match find_text(&screen(), &ws("draft")) {
            TextMatch::Ambiguous { candidates } => {
                assert_eq!(candidates.len(), 2);
                assert_eq!(candidates[0].bbox.x, 10.0);
                assert_eq!(candidates[1].bbox.x, 200.0);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ambiguous_is_capped() {
        let lines: Vec<TextLine> = (0..9)
            .map(|i| line("Reply", 0.0, i as f64 * 30.0))
            .collect();
        let TextMatch::Ambiguous { candidates } = find_text(&lines, &ws("reply")) else {
            panic!("not ambiguous");
        };
        assert_eq!(candidates.len(), MAX_CANDIDATES);
        assert_eq!(candidates[0].bbox.y, 0.0);
    }

    #[test]
    fn missing_word_is_not_found() {
        assert_eq!(find_text(&screen(), &ws("archive")), TextMatch::NotFound);
        assert_eq!(
            find_text(&screen(), &ws("send archive")),
            TextMatch::NotFound
        );
        assert_eq!(find_text(&screen(), &ws("the")), TextMatch::NotFound);
        assert_eq!(find_text(&[], &ws("inbox")), TextMatch::NotFound);
    }

    #[test]
    fn phrase_does_not_span_two_lines() {
        // "Inbox" and "Send message" are separate lines.
        assert_eq!(find_text(&screen(), &ws("inbox send")), TextMatch::NotFound);
    }

    #[test]
    fn short_words_and_numbers_are_not_fuzzy() {
        let lines = vec![line("Tab 3", 0.0, 0.0)];
        assert_eq!(find_text(&lines, &ws("tab 8")), TextMatch::NotFound);
        assert_eq!(
            find_text(&[line("Cut", 0.0, 0.0)], &ws("cat")),
            TextMatch::NotFound
        );
    }

    #[test]
    fn line_without_word_boxes_uses_line_box() {
        let mut l = line("Send message", 5.0, 5.0);
        l.words.clear();
        let TextMatch::Found { bbox, .. } = find_text(&[l.clone()], &ws("message")) else {
            panic!("not found");
        };
        assert_eq!(bbox, l.bbox);
    }

    #[test]
    fn map_keeps_the_outcome() {
        let m = find_text(&screen(), &ws("draft")).map(|r| r.x as i64);
        let TextMatch::Ambiguous { candidates } = m else {
            panic!("not ambiguous");
        };
        assert_eq!(candidates[0].bbox, 10);
    }
}
