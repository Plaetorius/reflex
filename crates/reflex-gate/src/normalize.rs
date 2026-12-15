//! Text normalization applied before any matching.
//!
// The invisible character set and the Cyrillic and Greek lookalike table below
// are ported, extended, from Freefall's `src/freefall/decide/local.py`
// (github.com/walidboulanouar/freefall):
//
//   MIT License
//
//   Copyright (c) 2026 Freefall contributors
//
//   Permission is hereby granted, free of charge, to any person obtaining a
//   copy of this software and associated documentation files (the
//   "Software"), to deal in the Software without restriction, including
//   without limitation the rights to use, copy, modify, merge, publish,
//   distribute, sublicense, and/or sell copies of the Software, and to permit
//   persons to whom the Software is furnished to do so, subject to the
//   following conditions:
//
//   The above copyright notice and this permission notice shall be included
//   in all copies or substantial portions of the Software.
//
//   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//   OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//   MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//   NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//   DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//   OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//   USE OR OTHER DEALINGS IN THE SOFTWARE.

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Invisible and zero-width characters an app or a page can hide inside a
/// word: soft hyphen, combining grapheme joiner, Arabic letter mark, Hangul
/// fillers, Khmer and Mongolian invisibles, zero-width space, non-joiner and
/// joiner, direction marks and embeddings, word joiner and invisible
/// operators, variation selectors, BOM, interlinear annotation marks, musical
/// format controls and tag characters.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Cyrillic, Greek and odd Latin letters drawn like plain Latin ones, upper
/// and lower case. Applied before case folding, because Greek `Η` looks like
/// `H` while its lowercase `η` looks like `n`.
fn lookalike(c: char) -> Option<char> {
    Some(match c {
        // Cyrillic, uppercase.
        'А' => 'A',
        'В' => 'B',
        'Е' | 'Ё' => 'E',
        'З' => '3',
        'І' | 'Ї' | 'Ӏ' => 'I',
        'Ј' => 'J',
        'К' => 'K',
        'М' => 'M',
        'Н' | 'Һ' => 'H',
        'О' => 'O',
        'Р' => 'P',
        'С' => 'C',
        'Т' => 'T',
        'У' => 'Y',
        'Х' => 'X',
        'Ѕ' => 'S',
        'Ԛ' => 'Q',
        'Ԝ' => 'W',
        'Ь' => 'b',
        // Cyrillic, lowercase.
        'а' => 'a',
        'в' => 'b',
        'е' | 'ё' => 'e',
        'з' => '3',
        'і' | 'ї' => 'i',
        'ј' => 'j',
        'к' => 'k',
        'м' => 'm',
        'н' | 'һ' => 'h',
        'о' => 'o',
        'п' => 'n',
        'р' => 'p',
        'с' => 'c',
        'т' => 't',
        'у' => 'y',
        'х' => 'x',
        'ѕ' => 's',
        'ԁ' => 'd',
        'ԛ' => 'q',
        'ԝ' => 'w',
        'ӏ' => 'l',
        'ь' => 'b',
        // Greek, uppercase.
        'Α' => 'A',
        'Β' => 'B',
        'Ε' => 'E',
        'Ζ' => 'Z',
        'Η' => 'H',
        'Ι' => 'I',
        'Κ' => 'K',
        'Μ' => 'M',
        'Ν' => 'N',
        'Ο' => 'O',
        'Ρ' => 'P',
        'Τ' => 'T',
        'Υ' => 'Y',
        'Χ' => 'X',
        'Ϲ' => 'C',
        'Ϳ' => 'J',
        // Greek, lowercase.
        'α' => 'a',
        'β' => 'b',
        'γ' => 'y',
        'ε' => 'e',
        'η' => 'n',
        'ι' => 'i',
        'κ' => 'k',
        'ν' => 'v',
        'ο' => 'o',
        'ρ' => 'p',
        'τ' => 't',
        'υ' => 'u',
        'χ' => 'x',
        'ω' => 'w',
        'ϲ' => 'c',
        'ϳ' => 'j',
        // Latin letters outside ASCII that NFKC leaves alone.
        'ı' => 'i',
        'ɑ' => 'a',
        'ɡ' => 'g',
        _ => return None,
    })
}

/// Steps 1 to 5 of the pipeline, without any change to punctuation:
/// compatibility folding, invisible removal, mark stripping, lookalikes and
/// case folding.
fn fold(text: &str) -> String {
    let compat: String = text.nfkc().filter(|c| !is_invisible(*c)).collect();
    let mut out = String::with_capacity(compat.len());
    for c in compat.nfd() {
        if is_combining_mark(c) || is_invisible(c) {
            continue;
        }
        let c = lookalike(c).unwrap_or(c);
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    // Recompose what is left (Hangul, for one) so non-Latin text stays readable.
    out.nfc().collect()
}

/// Turns every character that is neither a letter nor a digit into a space,
/// collapses whitespace runs to one space and trims.
fn tokens_text(folded: &str) -> String {
    let mut out = String::with_capacity(folded.len());
    let mut pending_space = false;
    for c in folded.chars() {
        if c.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else {
            pending_space = true;
        }
    }
    out
}

/// Normalizes untrusted text for matching.
///
/// The pipeline, in order:
///
/// 1. Unicode compatibility folding (NFKC): full-width `ｓｅｎｄ`, math bold
///    letters and ligatures become plain letters.
/// 2. Invisible and zero-width characters are removed: zero-width space,
///    joiner and non-joiner, BOM, soft hyphen, word joiner, bidi controls,
///    variation selectors, tag characters and similar.
/// 3. Combining marks are stripped after canonical decomposition, so
///    `supprimér` reads `supprimer` and `löschen` reads `loschen`.
/// 4. Cyrillic and Greek letters drawn like Latin ones are mapped to their
///    Latin twins, so Cyrillic `ѕеnd` and Greek `ρay` read `send` and `pay`.
/// 5. Case folding: lowercase, with `ß` folded to `ss`.
/// 6. Every character that is not a letter or a digit (punctuation,
///    separators, symbols) becomes a space, whitespace runs collapse to one
///    space, and the ends are trimmed. Words keep their boundaries.
///
/// Separator-split words such as `s-e-n-d` are caught by a second reading,
/// [`normalize_joined`], which the gate checks as well.
pub fn normalize(text: &str) -> String {
    tokens_text(&fold(text))
}

/// The joined reading of `text`, used next to [`normalize`] so separators
/// cannot split a word past the gate.
///
/// After steps 1 to 5 of [`normalize`]:
///
/// - a run of non-space separators (hyphens, underscores, dots, slashes,
///   apostrophes and any other punctuation) with a letter or digit directly
///   on both sides is deleted, so `s-e-n-d`, `s.e.n.d` and `se_nd` read
///   `send`, while `Done. Send` keeps its space and stays two words;
/// - punctuation left over becomes a space and whitespace collapses;
/// - a run of three or more single-letter words is joined into one word, so
///   `s e n d` reads `send`. Two single letters stay apart.
///
/// The rule only ever adds a reading, so it can only add matches.
pub fn normalize_joined(text: &str) -> String {
    let folded = fold(text);
    let chars: Vec<char> = folded.chars().collect();
    let mut glued = String::with_capacity(folded.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() || c.is_whitespace() {
            glued.push(c);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_alphanumeric() && !chars[i].is_whitespace() {
            i += 1;
        }
        let before = start > 0 && chars[start - 1].is_alphanumeric();
        let after = i < chars.len() && chars[i].is_alphanumeric();
        if !(before && after) {
            glued.push(' ');
        }
    }
    let spaced = tokens_text(&glued);

    let mut out: Vec<String> = Vec::new();
    let mut run: Vec<&str> = Vec::new();
    let flush = |run: &mut Vec<&str>, out: &mut Vec<String>| {
        if run.len() >= 3 {
            out.push(run.concat());
        } else {
            out.extend(run.iter().map(|s| (*s).to_owned()));
        }
        run.clear();
    };
    for word in spaced.split(' ').filter(|w| !w.is_empty()) {
        let mut it = word.chars();
        let single = matches!((it.next(), it.next()), (Some(c), None) if c.is_alphabetic());
        if single {
            run.push(word);
        } else {
            flush(&mut run, &mut out);
            out.push(word.to_owned());
        }
    }
    flush(&mut run, &mut out);
    out.join(" ")
}

/// Splits machine identifiers at case changes and letter-digit borders, so
/// `chat.postMessage` reads `chat.post Message` and `btnDelete2` reads
/// `btn Delete 2`. Used on identifiers, call names, argument keys and URLs
/// only: in a label, `PayPal` must not become `Pay Pal`.
pub(crate) fn split_identifier(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 {
            let p = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (p.is_lowercase() && c.is_uppercase())
                || (p.is_uppercase() && c.is_uppercase() && next_lower)
                || (p.is_alphabetic() && c.is_numeric())
                || (p.is_numeric() && c.is_alphabetic());
            if boundary {
                out.push(' ');
            }
        }
        out.push(c);
    }
    out
}

/// Decodes `%XX` escapes and `+` in a URL, so `s%65nd` reads `send`.
/// Invalid escapes are kept as they are.
pub(crate) fn percent_decode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' && i + 2 < bytes.len() {
            let hex = |x: u8| (x as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(if b == b'+' { b' ' } else { b });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_steps() {
        let cases = [
            ("Send", "send"),
            ("  SEND   now ", "send now"),
            ("ｓｅｎｄ", "send"),
            ("𝐒𝐞𝐧𝐝", "send"),
            ("se\u{200B}nd", "send"),
            ("s\u{00AD}e\u{2060}n\u{FEFF}d\u{FE0F}", "send"),
            ("\u{202E}send", "send"),
            ("sénd", "send"),
            ("supprimér", "supprimer"),
            ("se\u{0301}nd", "send"),
            ("Löschen", "loschen"),
            ("Paßwort", "passwort"),
            ("ѕеnd", "send"),
            ("ρay", "pay"),
            ("ΡΑΥ", "pay"),
            ("SUBMİT", "submit"),
            ("Sign-in", "sign in"),
            ("Done. Send!", "done send"),
            ("mot de passe", "mot de passe"),
        ];
        for (input, want) in cases {
            assert_eq!(normalize(input), want, "input {input:?}");
        }
    }

    #[test]
    fn joined_reading() {
        let cases = [
            ("s-e-n-d", "send"),
            ("s.e.n.d", "send"),
            ("s_e_n_d", "send"),
            ("se--nd", "send"),
            ("s e n d", "send"),
            ("p a y now", "pay now"),
            ("a b", "a b"),
            ("Done. Send", "done send"),
            ("post-pone", "postpone"),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_joined(input), want, "input {input:?}");
        }
    }

    #[test]
    fn identifiers_split_at_case_changes() {
        assert_eq!(
            split_identifier("slack.chat.postMessage"),
            "slack.chat.post Message"
        );
        assert_eq!(split_identifier("HTMLSendButton"), "HTML Send Button");
        assert_eq!(split_identifier("btnDelete2"), "btn Delete 2");
    }

    #[test]
    fn percent_escapes_decode() {
        assert_eq!(percent_decode("x://s%65nd?a=b+c"), "x://send?a=b c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
