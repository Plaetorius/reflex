//! Text normalization shared by utterances and trigger templates.
//!
//! Both sides of a match go through the same steps, so a trigger written as
//! `Turn Wi-Fi off!` matches the utterance `um turn wifi off please`:
//!
//! 1. Lowercase. Curly apostrophes become straight ones.
//! 2. Split into words on anything that is not a letter, a digit, an
//!    apostrophe or a hyphen between two letters.
//! 3. Apostrophes are dropped inside a word (`don't` becomes `dont`), and a
//!    hyphen between letters joins the parts (`un-mute` becomes `unmute`,
//!    `wi-fi` becomes `wifi`).
//! 4. Number words become digits: `three` is `3`, `twenty five` is `25`.
//! 5. Disfluencies (`um`, `uh`, ...) are dropped anywhere. Polite or filler
//!    phrases (`can you`, `please`, `i want to`, ...) are dropped only at the
//!    start or the end, so they are kept inside free text such as a message.

use std::ops::Range;

/// Words that negate a request. A negation word outside a trigger's own
/// literal words vetoes that trigger.
///
/// `un` is listed for transcripts that split `un mute` into two words; the
/// joined form `unmute` is a different word from `mute` and can never match
/// it, because fuzzy matching is never applied to verbs.
pub const NEGATIONS: &[&str] = &[
    "dont", "not", "never", "no", "nope", "stop", "cant", "cannot", "wont", "shouldnt", "doesnt",
    "didnt", "isnt", "arent", "neither", "nor", "without", "un",
];

/// Auxiliary verbs dropped together with a following `not` when a negation
/// is removed, so that `do not open slack` reduces to `open slack`.
const NEGATED_AUX: &[&str] = &["do", "does", "did", "please"];

/// Disfluencies, dropped wherever they appear.
const DISFLUENCIES: &[&str] = &[
    "um", "umm", "uh", "uhh", "uhm", "er", "erm", "hmm", "hm", "mm", "ah", "eh",
];

/// Filler phrases dropped at the start of an utterance, repeatedly.
const LEADING_FILLERS: &[&[&str]] = &[
    &["hey", "reflex"],
    &["reflex"],
    &["hey"],
    &["ok"],
    &["okay"],
    &["so"],
    &["please"],
    &["just"],
    &["now"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
    &["i", "want", "to"],
    &["i", "wanna"],
    &["i", "would", "like", "to"],
    &["id", "like", "to"],
    &["go", "ahead", "and"],
    &["lets"],
    &["let", "us"],
    &["well"],
    &["alright"],
    &["all", "right"],
    &["right"],
    &["i", "need", "to"],
];

/// Negation words that, said about a command, take it back (`it's not
/// close brave`, `no not that`): a request holding one that matches no
/// trigger is no command at all. Narrower than [`NEGATIONS`]: `without`
/// or `stop` may be part of a real request.
pub const CORRECTIONS: &[&str] = &[
    "not", "no", "nope", "dont", "never", "cant", "wont", "isnt", "doesnt", "didnt",
];

/// True when `word` takes a command back ([`CORRECTIONS`]).
pub fn is_correction(word: &str) -> bool {
    CORRECTIONS.contains(&word)
}

/// Filler phrases dropped at the end of an utterance, repeatedly.
const TRAILING_FILLERS: &[&[&str]] = &[
    &["please"],
    &["now"],
    &["right", "now"],
    &["for", "me"],
    &["thanks"],
    &["thank", "you"],
    &["ok"],
    &["okay"],
];

/// Words that carry no request content of their own: articles, pronouns,
/// prepositions, conjunctions, auxiliaries and politeness. The residue rule
/// ([`crate::Tier1::residue`]) ignores them.
pub const FUNCTION_WORDS: &[&str] = &[
    "a", "an", "the", "this", "that", "these", "those", "my", "me", "i", "you", "your", "it",
    "its", "we", "our", "us", "to", "for", "in", "on", "of", "at", "with", "from", "and", "or",
    "so", "can", "could", "would", "will", "should", "do", "does", "please", "just", "now",
    "right", "some", "all", "is", "are", "be", "want", "like", "let", "lets",
];

/// True when `word` is in [`FUNCTION_WORDS`].
pub fn is_function_word(word: &str) -> bool {
    FUNCTION_WORDS.contains(&word)
}

/// Words that are never matched fuzzily, in either direction: negations and
/// verbs that have an opposite. Fuzzy matching only ever applies to names.
pub const PROTECTED: &[&str] = &[
    "open",
    "close",
    "quit",
    "launch",
    "mute",
    "unmute",
    "on",
    "off",
    "up",
    "down",
    "start",
    "stop",
    "show",
    "hide",
    "enable",
    "disable",
    "lock",
    "unlock",
    "play",
    "pause",
    "pin",
    "unpin",
    "follow",
    "unfollow",
    "archive",
    "unarchive",
    "turn",
    "next",
    "previous",
    "new",
    "delete",
    "send",
    "read",
    "unread",
    "add",
    "remove",
    "away",
    "active",
    "in",
    "out",
    "yes",
    "louder",
    "quieter",
    "resume",
    "skip",
    "undo",
    "redo",
    "set",
    "clear",
];

/// True when `word` is a negation word.
pub fn is_negation(word: &str) -> bool {
    NEGATIONS.contains(&word)
}

/// True when `word` must never be matched fuzzily.
pub fn is_protected(word: &str) -> bool {
    is_negation(word) || PROTECTED.contains(&word)
}

/// Splits text into lowercase words, before number folding and filler
/// removal.
pub fn raw_words(text: &str) -> Vec<String> {
    word_spans(text).into_iter().map(|(w, _)| w).collect()
}

/// [`raw_words`], each word with the byte range of `text` it was read
/// from.
pub fn word_spans(text: &str) -> Vec<(String, Range<usize>)> {
    let chars: Vec<(usize, char)> = text
        .char_indices()
        .map(|(i, c)| {
            let c = match c {
                '\u{2019}' | '\u{2018}' | '`' => '\'',
                '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' => '-',
                c => c,
            };
            (i, c)
        })
        .collect();
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut from = 0;
    let mut to = 0;
    for (k, &(at, c)) in chars.iter().enumerate() {
        let prev_alpha = k > 0 && chars[k - 1].1.is_alphabetic();
        let next_alpha = chars.get(k + 1).is_some_and(|n| n.1.is_alphabetic());
        let end = chars.get(k + 1).map_or(text.len(), |n| n.0);
        if c.is_alphanumeric() {
            if cur.is_empty() {
                from = at;
            }
            cur.extend(c.to_lowercase());
            to = end;
        } else if c == '\'' && prev_alpha && next_alpha {
            // Inside a word: dropped, so `don't` is `dont`.
        } else if c == '-' && prev_alpha && next_alpha {
            // Between letters: joins, so `un-mute` is `unmute`.
        } else if matches!(c, '/' | ':' | '.')
            && k > 0
            && chars[k - 1].1.is_ascii_digit()
            && chars.get(k + 1).is_some_and(|n| n.1.is_ascii_digit())
        {
            // Between digits: kept, so a date, a time or a decimal stays
            // one word with its separators (`12/25/2026`, `3:30`).
            cur.push(c);
        } else if !cur.is_empty() {
            words.push((std::mem::take(&mut cur), from..to));
        }
    }
    if !cur.is_empty() {
        words.push((cur, from..to));
    }
    words
}

fn unit(word: &str) -> Option<u32> {
    const UNITS: &[&str] = &[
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
    UNITS.iter().position(|u| *u == word).map(|p| p as u32)
}

fn tens(word: &str) -> Option<u32> {
    const TENS: &[&str] = &[
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    TENS.iter()
        .position(|t| *t == word)
        .map(|p| (p as u32 + 2) * 10)
}

/// Replaces number words with digits: `three` is `3`, `twenty five` is `25`,
/// `forty` is `40`. Other words are kept.
pub fn fold_numbers(words: Vec<String>) -> Vec<String> {
    fold_number_spans(words.into_iter().map(|w| (w, 0..0)).collect())
        .into_iter()
        .map(|(w, _)| w)
        .collect()
}

/// [`fold_numbers`] over words with their byte ranges: a folded pair
/// covers both words' ranges.
pub fn fold_number_spans(words: Vec<(String, Range<usize>)>) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let (w, r) = &words[i];
        if let Some(t) = tens(w) {
            match words
                .get(i + 1)
                .and_then(|(w, _)| unit(w))
                .filter(|u| (1..10).contains(u))
            {
                Some(u) => {
                    out.push(((t + u).to_string(), r.start..words[i + 1].1.end));
                    i += 2;
                }
                None => {
                    out.push((t.to_string(), r.clone()));
                    i += 1;
                }
            }
        } else if let Some(u) = unit(w) {
            out.push((u.to_string(), r.clone()));
            i += 1;
        } else {
            out.push((w.clone(), r.clone()));
            i += 1;
        }
    }
    out
}

/// True when `word` is a disfluency (`um`, `uh`, ...), dropped wherever it
/// appears.
pub fn is_disfluency(word: &str) -> bool {
    DISFLUENCIES.contains(&word)
}

fn starts_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(w, p)| w == p)
}

fn ends_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len()
        && words[words.len() - phrase.len()..]
            .iter()
            .zip(phrase)
            .all(|(w, p)| w == p)
}

/// Drops filler phrases at the start and the end, repeatedly.
pub fn strip_fillers(mut words: Vec<String>) -> Vec<String> {
    loop {
        let before = words.len();
        if let Some(p) = LEADING_FILLERS.iter().find(|p| starts_with(&words, p)) {
            words.drain(..p.len());
        }
        if let Some(p) = TRAILING_FILLERS.iter().find(|p| ends_with(&words, p)) {
            words.truncate(words.len() - p.len());
        }
        if words.len() == before {
            return words;
        }
    }
}

/// The normalized words of a text: see the module documentation.
pub fn normalize(text: &str) -> Vec<String> {
    let words: Vec<String> = raw_words(text)
        .into_iter()
        .filter(|w| !DISFLUENCIES.contains(&w.as_str()))
        .collect();
    strip_fillers(fold_numbers(words))
}

/// The user's own characters for a slot value captured as normalized
/// words: the span of `text` whose normalized words are `value`, so
/// `google rust & co` gives `rust & co`, not `rust co`. Normalization is for
/// matching; the value keeps what was said.
///
/// - Punctuation glued to the span's ends is kept (`c++`, `50%`, `#rust`),
///   except sentence punctuation after it (`cats.` is `cats`).
/// - Disfluencies inside the span are dropped, as in matching.
/// - Control and invisible formatting characters (zero-width, bidi) become
///   spaces, and whitespace runs one space.
///
/// `None` when `value` is not a run of `text`'s words (a corrected or
/// sound-alike word), or when it is found more than once with different
/// characters: the caller keeps the normalized value.
pub fn literal_span(text: &str, value: &[String]) -> Option<String> {
    let n = value.len();
    if n == 0 {
        return None;
    }
    let tokens: Vec<(String, Range<usize>)> = fold_number_spans(word_spans(text))
        .into_iter()
        .filter(|(w, _)| !is_disfluency(w))
        .collect();
    let mut found: Option<String> = None;
    for i in 0..tokens.len().saturating_sub(n - 1) {
        if !tokens[i..i + n].iter().zip(value).all(|((w, _), v)| w == v) {
            continue;
        }
        let s = restore(text, tokens[i].1.start, tokens[i + n - 1].1.end);
        match &found {
            Some(f) if *f != s => return None,
            _ => found = Some(s),
        }
    }
    found.filter(|s| !s.is_empty())
}

/// A control character or an invisible formatting one (zero-width, bidi
/// controls, word joiner, byte order mark).
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
}

/// Glued punctuation: not a letter, a digit, whitespace or invisible.
fn glued(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace() && !invisible(c)
}

/// `text[start..end]` widened over punctuation glued to its ends, cleaned:
/// see [`literal_span`].
fn restore(text: &str, start: usize, end: usize) -> String {
    let before = &text[..start];
    let lead: usize = before
        .chars()
        .rev()
        .take_while(|&c| glued(c))
        .map(char::len_utf8)
        .sum();
    // Only punctuation that starts a word: `rust&co` gives `co`.
    let start = match before[..start - lead].chars().next_back() {
        Some(c) if !c.is_whitespace() && !invisible(c) => start,
        _ => start - lead,
    };
    let after = &text[end..];
    let tail: String = after.chars().take_while(|&c| glued(c)).collect();
    let next = after[tail.len()..].chars().next();
    let tail = match next {
        Some(c) if !c.is_whitespace() && !invisible(c) => "",
        _ => tail.trim_end_matches(['.', ',', '!', '?', ';', ':', '\u{2026}']),
    };
    let span = format!("{}{tail}", &text[start..end]);
    let span: String = span
        .chars()
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    span.split_whitespace()
        .filter(|chunk| {
            let w = raw_words(chunk);
            w.is_empty() || !w.iter().all(|w| is_disfluency(w))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words with every negation removed, together with an auxiliary right
/// before a `not` (`do not` goes as a whole), and fillers stripped again.
/// Used to find which trigger a negated utterance negates.
pub fn without_negations(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for w in words {
        if is_negation(w) {
            if w == "not"
                && out
                    .last()
                    .is_some_and(|l| NEGATED_AUX.contains(&l.as_str()))
            {
                out.pop();
            }
            continue;
        }
        out.push(w.clone());
    }
    strip_fillers(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> Vec<String> {
        normalize(text)
    }

    #[test]
    fn case_punctuation_and_whitespace() {
        assert_eq!(n("  Open   SLACK!! "), ["open", "slack"]);
        assert_eq!(n("Open, slack."), ["open", "slack"]);
        assert_eq!(n("open\tslack\n"), ["open", "slack"]);
        assert!(n("").is_empty());
        assert!(n("?!.").is_empty());
    }

    #[test]
    fn apostrophes_and_hyphens() {
        assert_eq!(n("Don't open Slack"), ["dont", "open", "slack"]);
        assert_eq!(n("Don\u{2019}t open Slack"), ["dont", "open", "slack"]);
        assert_eq!(n("un-mute"), ["unmute"]);
        assert_eq!(n("turn wi-fi off"), ["turn", "wifi", "off"]);
        assert_eq!(n("turn wi\u{2011}fi off"), ["turn", "wifi", "off"]);
        // A hyphen that is not between letters splits.
        assert_eq!(n("scroll - down"), ["scroll", "down"]);
        // A quote that is not inside a word splits.
        assert_eq!(n("search for 'cats'"), ["search", "for", "cats"]);
    }

    #[test]
    fn numbers() {
        assert_eq!(
            n("scroll down three times"),
            ["scroll", "down", "3", "times"]
        );
        assert_eq!(n("twenty five"), ["25"]);
        assert_eq!(n("forty"), ["40"]);
        assert_eq!(n("twenty"), ["20"]);
        assert_eq!(n("ninety nine"), ["99"]);
        // `twenty twelve` is not a number word pair.
        assert_eq!(n("twenty twelve"), ["20", "12"]);
        assert_eq!(n("volume 7"), ["volume", "7"]);
    }

    #[test]
    fn fillers() {
        assert_eq!(n("um open uh slack"), ["open", "slack"]);
        assert_eq!(n("could you please open slack"), ["open", "slack"]);
        assert_eq!(n("hey reflex, open slack now please"), ["open", "slack"]);
        assert_eq!(n("I want to open Slack"), ["open", "slack"]);
        assert_eq!(n("open slack for me thanks"), ["open", "slack"]);
        assert_eq!(n("ok so go ahead and mute"), ["mute"]);
        // Inside free text a filler phrase is kept.
        assert_eq!(
            n("search the web for can you hear me"),
            ["search", "the", "web", "for", "can", "you", "hear", "me"]
        );
        assert!(n("please").is_empty());
        assert!(n("um uh").is_empty());
    }

    #[test]
    fn negation_removal() {
        let w = |t: &str| without_negations(&normalize(t));
        assert_eq!(w("don't open slack"), ["open", "slack"]);
        assert_eq!(w("do not open slack"), ["open", "slack"]);
        assert_eq!(w("please do not open slack"), ["open", "slack"]);
        assert_eq!(w("never mute"), ["mute"]);
        assert_eq!(w("I don't want to open slack"), ["open", "slack"]);
        assert_eq!(w("open slack"), ["open", "slack"]);
        assert!(is_negation("dont") && is_negation("un") && !is_negation("unmute"));
        assert!(is_protected("mute") && is_protected("not") && !is_protected("slack"));
    }

    fn lit(text: &str) -> Option<String> {
        // The value as tier 1 captures it: the normalized words after
        // the verb.
        let words = normalize(text);
        literal_span(text, &words[1..])
    }

    #[test]
    fn literal_spans_keep_the_users_characters() {
        assert_eq!(lit("google rust & co").as_deref(), Some("rust & co"));
        assert_eq!(lit("google c++").as_deref(), Some("c++"));
        assert_eq!(lit("google C++ vs C#").as_deref(), Some("C++ vs C#"));
        assert_eq!(lit("google 1+1").as_deref(), Some("1+1"));
        assert_eq!(lit("google #rustlang").as_deref(), Some("#rustlang"));
        assert_eq!(lit("google 50% off").as_deref(), Some("50% off"));
        assert_eq!(
            lit("google O'Reilly's books").as_deref(),
            Some("O'Reilly's books")
        );
        assert_eq!(
            lit("google cr\u{e8}me br\u{fb}l\u{e9}e").as_deref(),
            Some("cr\u{e8}me br\u{fb}l\u{e9}e")
        );
        assert_eq!(lit("google Z\u{fc}rich").as_deref(), Some("Z\u{fc}rich"));
        assert_eq!(
            lit("google \u{65e5}\u{672c}").as_deref(),
            Some("\u{65e5}\u{672c}")
        );
        // Sentence punctuation after the value is not part of it.
        assert_eq!(lit("google cats.").as_deref(), Some("cats"));
        assert_eq!(lit("google c++?").as_deref(), Some("c++"));
        // Number words are kept as said.
        assert_eq!(
            lit("google twenty five cats").as_deref(),
            Some("twenty five cats")
        );
    }

    #[test]
    fn literal_spans_drop_control_characters_and_disfluencies() {
        assert_eq!(
            lit("google rust\u{7}\u{1b}[31m co").as_deref(),
            Some("rust [31m co")
        );
        assert_eq!(lit("google rust\u{202e}oc").as_deref(), Some("rust oc"));
        assert_eq!(lit("google rust\n\tco").as_deref(), Some("rust co"));
        assert_eq!(
            lit("google rust um tutorials").as_deref(),
            Some("rust tutorials")
        );
        // Punctuation glued to an earlier word stays with it.
        assert_eq!(
            literal_span("rust&co", &["co".to_owned()]).as_deref(),
            Some("co")
        );
        // Not in the text, or found twice with different characters.
        assert_eq!(literal_span("google rust", &["go".to_owned()]), None);
        assert_eq!(literal_span("Rust rust", &["rust".to_owned()]), None);
        assert_eq!(
            literal_span("rust rust", &["rust".to_owned()]).as_deref(),
            Some("rust")
        );
        assert_eq!(literal_span("rust", &[]), None);
    }
}
