//! Spoken forms of a term, from deterministic rules.
//!
//! Run once when a term is added; the caller stores the result in
//! [`reflex_types::Term::spoken_forms`]. Never on the request path.

/// At most this many forms are returned for one term.
pub const MAX_SPOKEN_FORMS: usize = 8;

/// A piece of a canonical name after splitting.
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    /// Letters, as written (case kept, to tell acronyms).
    Letters(String),
    /// Digits.
    Digits(String),
    /// A symbol that is said aloud: `&`, `+`, `#`, `@`, `.`.
    Symbol(char),
}

/// How each piece may be said, best first.
fn readings(piece: &Piece, next: Option<&Piece>) -> Vec<Vec<String>> {
    match piece {
        Piece::Letters(s) => {
            let lower = s.to_lowercase();
            let letters: Vec<String> = lower.chars().map(|c| c.to_string()).collect();
            let upper = s.chars().all(|c| c.is_uppercase());
            let vowel = lower.chars().any(|c| "aeiouy".contains(c));
            if s.chars().count() == 1 {
                vec![letters]
            } else if (upper && s.chars().count() <= 5) || !vowel {
                // An acronym or an unpronounceable run: spelled out first,
                // then as one word.
                vec![letters, vec![lower]]
            } else {
                vec![vec![lower]]
            }
        }
        Piece::Digits(d) => {
            let mut out = vec![number_words(d), vec![d.clone()]];
            if d.len() > 1 {
                out.push(d.chars().map(|c| digit_word(c).to_owned()).collect());
            }
            out.dedup();
            out
        }
        Piece::Symbol(c) => {
            let word = match c {
                '&' => "and",
                '+' => "plus",
                '#' => "sharp",
                '@' => "at",
                '.' if matches!(next, Some(Piece::Letters(_))) => "dot",
                '.' if matches!(next, Some(Piece::Digits(_))) => "point",
                _ => return vec![Vec::new()],
            };
            // A dot is often not said at all: `node js` for `Node.js`.
            if *c == '.' {
                vec![vec![word.to_owned()], Vec::new()]
            } else {
                vec![vec![word.to_owned()]]
            }
        }
    }
}

fn digit_word(c: char) -> &'static str {
    [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ][c.to_digit(10).unwrap_or(0) as usize]
}

/// A number as words: up to 999 the usual way, longer numbers digit by
/// digit, and four-digit numbers as two pairs (`2024` is `twenty twenty
/// four`).
fn number_words(d: &str) -> Vec<String> {
    const UNITS: [&str; 20] = [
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
    fn below_100(n: usize, out: &mut Vec<String>) {
        if n < 20 {
            out.push(UNITS[n].to_owned());
        } else {
            out.push(TENS[n / 10].to_owned());
            if n % 10 != 0 {
                out.push(UNITS[n % 10].to_owned());
            }
        }
    }
    let mut out = Vec::new();
    match d.parse::<usize>() {
        Ok(n) if d.len() <= 3 && !(d.len() > 1 && d.starts_with('0')) => {
            if n >= 100 {
                out.push(UNITS[n / 100].to_owned());
                out.push("hundred".to_owned());
                if n % 100 != 0 {
                    below_100(n % 100, &mut out);
                }
            } else {
                below_100(n, &mut out);
            }
        }
        Ok(n) if d.len() == 4 && !d.starts_with('0') && n % 100 >= 10 => {
            below_100(n / 100, &mut out);
            below_100(n % 100, &mut out);
        }
        _ => out.extend(d.chars().map(|c| digit_word(c).to_owned())),
    }
    out
}

/// Splits a canonical name at separators, case changes, letter/digit
/// boundaries and spoken symbols.
fn pieces(canonical: &str) -> Vec<Piece> {
    let chars: Vec<char> = canonical.chars().collect();
    let mut out: Vec<Piece> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<Piece>| {
        if cur.is_empty() {
            return;
        }
        let s = std::mem::take(cur);
        if s.chars().all(|c| c.is_ascii_digit()) {
            out.push(Piece::Digits(s));
        } else {
            out.push(Piece::Letters(s));
        }
    };
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        if c.is_alphanumeric() {
            let boundary = match prev {
                Some(p) if p.is_alphanumeric() => {
                    (p.is_ascii_digit() != c.is_ascii_digit())
                        // fooBar
                        || (p.is_lowercase() && c.is_uppercase())
                        // HTTPServer: the last capital starts the next word
                        || (p.is_uppercase()
                            && c.is_uppercase()
                            && next.is_some_and(|n| n.is_lowercase()))
                }
                _ => false,
            };
            if boundary {
                flush(&mut cur, &mut out);
            }
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
            if matches!(c, '&' | '+' | '#' | '@' | '.') {
                out.push(Piece::Symbol(c));
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// The ways a term may be spoken, in lower case words, best first:
/// deduplicated, at most [`MAX_SPOKEN_FORMS`].
///
/// The canonical name is split on separators (space, `-`, `_`, `/`), case
/// changes (`NextJS` is `Next` `JS`; `HTTPServer` is `HTTP` `Server`),
/// letter/digit boundaries and spoken symbols (`&` and, `+` plus, `#`
/// sharp, `@` at, `.` dot before letters or point before digits, or
/// nothing). Acronyms and runs without a vowel are
/// spelled out and also kept as one word; numbers are said as words and
/// kept as digits. The compact form (all pieces joined) comes last.
///
/// `NextJS`: `next j s`, `next js`, `nextjs`. `k8s`: `k eight s`, `k 8 s`,
/// `k8s`. `gRPC`: `g r p c`, `g rpc`, `grpc`.
pub fn spoken_forms(canonical: &str) -> Vec<String> {
    let ps = pieces(canonical);
    if ps.is_empty() {
        return Vec::new();
    }
    let options: Vec<Vec<Vec<String>>> = ps
        .iter()
        .enumerate()
        .map(|(i, p)| readings(p, ps.get(i + 1)))
        .collect();
    let mut forms: Vec<String> = Vec::new();
    let push = |words: Vec<String>, forms: &mut Vec<String>| {
        let f = words
            .into_iter()
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !f.is_empty() && !forms.contains(&f) {
            forms.push(f);
        }
    };
    // Every piece read its preferred way, then one piece at a time switched
    // to its next reading: a bounded walk instead of the full product.
    let first: Vec<String> = options.iter().flat_map(|o| o[0].clone()).collect();
    push(first, &mut forms);
    let all_second: Vec<String> = options
        .iter()
        .flat_map(|o| o.get(1).unwrap_or(&o[0]).clone())
        .collect();
    push(all_second, &mut forms);
    for (i, o) in options.iter().enumerate() {
        for alt in o.iter().skip(1) {
            let words: Vec<String> = options
                .iter()
                .enumerate()
                .flat_map(|(j, oj)| if j == i { alt.clone() } else { oj[0].clone() })
                .collect();
            push(words, &mut forms);
        }
    }
    // Compact: every piece as written, lower case, joined.
    let compact: String = ps
        .iter()
        .map(|p| match p {
            Piece::Letters(s) | Piece::Digits(s) => s.to_lowercase(),
            Piece::Symbol(_) => String::new(),
        })
        .collect();
    push(vec![compact], &mut forms);
    forms.truncate(MAX_SPOKEN_FORMS);
    forms
}

#[cfg(test)]
mod tests {
    use super::spoken_forms;

    fn has(c: &str, f: &str) -> bool {
        spoken_forms(c).iter().any(|x| x == f)
    }

    #[test]
    fn splits_and_spells() {
        assert_eq!(spoken_forms("NextJS"), ["next j s", "next js", "nextjs"]);
        assert!(has("k8s", "k eight s") && has("k8s", "k 8 s") && has("k8s", "k8s"));
        assert!(has("gRPC", "g r p c") && has("gRPC", "grpc"));
        assert!(has("v2", "v two") && has("v2", "v2"));
        assert!(has("Node.js", "node dot js") && has("Node.js", "node js"));
        assert!(has("C#", "c sharp"));
        assert!(has("AT&T", "a t and t"));
        assert!(has("HTTPServer", "h t t p server") && has("HTTPServer", "http server"));
        assert!(has("react-native", "react native"));
        assert!(has("python3.12", "python three point twelve"));
        assert!(has("Windows 2024", "windows twenty twenty four"));
        assert_eq!(spoken_forms("Slack"), ["slack"]);
        assert_eq!(
            spoken_forms("Maria Garcia"),
            ["maria garcia", "mariagarcia"]
        );
        assert!(spoken_forms("").is_empty());
        assert!(spoken_forms("A1B2C3D4E5F6G7H8").len() <= super::MAX_SPOKEN_FORMS);
    }
}
