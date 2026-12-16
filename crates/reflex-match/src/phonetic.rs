//! Edit distance and a phonetic key, for names only.
//!
//! The key is American Soundex (a letter, then digit codes for consonant
//! classes, vowels dropped, repeats collapsed) with two changes that matter
//! for spoken names:
//!
//! - The whole word is coded, not cut to four characters, so `slack` and
//!   `slackbot` differ.
//! - A few spellings are folded before coding so that the first letter
//!   follows the sound: `ph` is `f`, `kn` and `gn` at the start are `n`,
//!   `wr` is `r`, and `c` before `a`, `o`, `u` or a consonant is `k`
//!   (`Cate`/`Kate`, `Chris`/`Kris`).
//!
//! Written here instead of pulled from a crate: it is forty lines, and the
//! two changes above are the part that matters for this use.
//!
//! [`similarity`] combines the two. Two words are similar when the edit
//! distance is small for their length and either the first letter or the
//! phonetic key agrees. The score is below 1 for anything but an exact
//! match, so a fuzzy hit always ranks under an exact one.

/// Optimal string alignment distance (Levenshtein with adjacent
/// transpositions), on characters.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[n][m]
}

fn fold_spelling(word: &str) -> Vec<char> {
    let mut s: Vec<char> = word
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if s.len() >= 2 {
        match (s[0], s[1]) {
            ('k', 'n') | ('g', 'n') | ('w', 'r') => {
                s.remove(0);
            }
            ('p', 'h') => {
                s.splice(0..2, ['f']);
            }
            ('c', next) if !matches!(next, 'e' | 'i' | 'y') => s[0] = 'k',
            _ => {}
        }
    }
    s
}

fn code(c: char) -> Option<char> {
    Some(match c {
        'b' | 'f' | 'p' | 'v' => '1',
        'c' | 'g' | 'j' | 'k' | 'q' | 's' | 'x' | 'z' => '2',
        'd' | 't' => '3',
        'l' => '4',
        'm' | 'n' => '5',
        'r' => '6',
        _ => return None,
    })
}

/// The phonetic key of a word. Empty for a word with no ASCII letter.
pub fn phonetic_key(word: &str) -> String {
    let s = fold_spelling(word);
    let Some(&first) = s.first() else {
        return String::new();
    };
    let mut key = String::new();
    key.push(first.to_ascii_uppercase());
    let mut last = code(first);
    for &c in &s[1..] {
        match c {
            // `h` and `w` do not separate two equal codes.
            'h' | 'w' => {}
            _ => {
                let cur = code(c);
                if let Some(d) = cur {
                    if cur != last {
                        key.push(d);
                    }
                }
                last = cur;
            }
        }
    }
    key
}

/// Largest edit distance accepted on spelling alone, by the length of the
/// longer word.
fn max_edits(len: usize) -> usize {
    match len {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

/// How alike a heard word is to a known name, in `(0, 1]`, or `None` when
/// they are not alike.
///
/// - Exact: 1.0.
/// - Otherwise, with `d` the edit distance and `bound` 0, 1 or 2 by length:
///   accepted when `d <= bound` and the first letters agree, or when
///   `d <= bound + 1` and the phonetic keys agree. The score is
///   `1 - 0.06 d`, minus 0.04 more when the keys differ.
///
/// So `slag` for `slack` is 0.88 (two edits, same key), `jon` for `john` is
/// 0.94 (one edit, same key), `black` for `slack` is rejected (first letter
/// and key differ).
pub fn similarity(heard: &str, name: &str) -> Option<f32> {
    if heard == name {
        return Some(1.0);
    }
    if heard.is_empty() || name.is_empty() {
        return None;
    }
    let d = edit_distance(heard, name);
    let bound = max_edits(heard.chars().count().max(name.chars().count()));
    let same_key = phonetic_key(heard) == phonetic_key(name);
    let same_first = heard.chars().next() == name.chars().next();
    let ok = (d <= bound && same_first) || (same_key && d <= bound + 1);
    if !ok || d == 0 {
        return None;
    }
    let mut score = 1.0 - 0.06 * d as f32;
    if !same_key {
        score -= 0.04;
    }
    Some(score)
}

/// A coarse key of how a spoken app name sounds, for the last-resort
/// sound-alike match of app names ([`crate::Tier1`]): number words and
/// their homophones become digits (`three`, `free` and `tree` are `3`), the
/// words are joined, `ph` and `th` sound as `f`, `ck`, `q` and a hard `c`
/// as `k`, a soft `c` and `z` as `s`, `y` as `i`; an `r` after a vowel and
/// before a consonant or the end is dropped (`iterm` is `item`), so is a
/// final silent `e` and an `h` after a vowel; a final `g`, `d`, `b`, `v`
/// loses its voice (`lag` is `lak`); doubled letters count once.
pub fn sound_key(words: &[String]) -> String {
    let mut joined = String::new();
    for w in words {
        let w = match w.as_str() {
            "one" | "won" => "1",
            "two" | "too" => "2",
            "three" | "free" | "tree" => "3",
            "four" | "for" | "fore" => "4",
            "five" => "5",
            "six" => "6",
            "seven" => "7",
            "eight" | "ate" => "8",
            "nine" => "9",
            "ten" => "10",
            w => w,
        };
        joined.extend(
            w.chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_lowercase()),
        );
    }
    let c: Vec<char> = joined.chars().collect();
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let mut out: Vec<char> = Vec::with_capacity(c.len());
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied();
        match (c[i], next) {
            ('p', Some('h')) | ('t', Some('h')) => {
                out.push('f');
                i += 2;
                continue;
            }
            ('c', Some('k')) => {
                out.push('k');
                i += 2;
                continue;
            }
            ('c', Some('e' | 'i' | 'y')) => out.push('s'),
            ('c' | 'q', _) => out.push('k'),
            ('x', _) => out.extend(['k', 's']),
            ('z', _) => out.push('s'),
            ('y', _) => out.push('i'),
            ('h', _) if out.last().is_some_and(|p| vowel(*p)) => {}
            ('r', n) if out.last().is_some_and(|p| vowel(*p)) && n.is_none_or(|n| !vowel(n)) => {}
            (ch, _) => out.push(ch),
        }
        i += 1;
    }
    if out.len() > 3 && out.last() == Some(&'e') && !vowel(out[out.len() - 2]) {
        out.pop();
    }
    if let Some(last) = out.last_mut() {
        *last = match *last {
            'g' => 'k',
            'd' => 't',
            'b' => 'p',
            'v' => 'f',
            other => other,
        };
    }
    out.dedup();
    out.into_iter().collect()
}

/// The cost of turning one sound-key letter into another, for
/// [`sound_distance`]: 0.5 between two vowels and between the two sounds
/// of a voiced and voiceless pair (`b`/`p`, `d`/`t`, `g`/`k`, `v`/`f`,
/// `z`/`s`), and between `f` and `d` (a key's `f` may be a `th`, and `they`
/// is heard for `day`); infinite otherwise.
fn sound_sub(a: char, b: char) -> f32 {
    let vowel = |c: char| "aeiou".contains(c);
    let pair = |x: char, y: char| (a == x && b == y) || (a == y && b == x);
    if a == b {
        0.0
    } else if (vowel(a) && vowel(b))
        || pair('b', 'p')
        || pair('d', 't')
        || pair('g', 'k')
        || pair('v', 'f')
        || pair('z', 's')
        || pair('f', 'd')
    {
        0.5
    } else {
        f32::INFINITY
    }
}

/// How far apart two [`sound_key`]s are, counting only near edits: 0.5 for
/// a vowel added, dropped or changed and for a substitution [`sound_sub`]
/// calls close. Any other difference (a consonant added, dropped or
/// changed) makes it infinite. `slug` and `slack` are 0.5 apart, `they
/// view` and `day view` 1; `black` and `slack` are never near.
pub fn sound_distance(a: &str, b: &str) -> f32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let indel = |c: char| {
        if "aeiou".contains(c) {
            0.5
        } else {
            f32::INFINITY
        }
    };
    let mut d = vec![vec![0f32; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        d[i][0] = d[i - 1][0] + indel(a[i - 1]);
    }
    for j in 1..=b.len() {
        d[0][j] = d[0][j - 1] + indel(b[j - 1]);
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            d[i][j] = (d[i - 1][j] + indel(a[i - 1]))
                .min(d[i][j - 1] + indel(b[j - 1]))
                .min(d[i - 1][j - 1] + sound_sub(a[i - 1], b[j - 1]));
        }
    }
    d[a.len()][b.len()]
}

/// The largest [`sound_distance`] accepted for a heard sound key of this
/// many letters: none below 2, 0.5 up to 3 (`d3` for `t3`), 1 from 4 on.
pub fn sound_tolerance(len: usize) -> f32 {
    match len {
        0..=1 => 0.0,
        2..=3 => 0.5,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_distances() {
        let k = |t: &str| sound_key(&t.split(' ').map(str::to_owned).collect::<Vec<_>>());
        let d = |a: &str, b: &str| sound_distance(&k(a), &k(b));
        assert_eq!(d("slack", "slack"), 0.0);
        assert_eq!(d("slug", "slack"), 0.5);
        assert_eq!(d("d3", "t3"), 0.5);
        assert_eq!(d("thay view", "day view"), 1.0);
        assert_eq!(d("eye turn", "iterm"), 1.0);
        assert!(d("z3", "t3") > sound_tolerance(2));
        assert!(d("week", "week view") > 1.0);
        assert!(d("loose slick", "close slack") >= 1.0);
        assert!(d("the view", "day view") > 1.0);
        assert!(d("yore view", "day view") > 1.0);
        assert_eq!(d("open black", "open slack"), f32::INFINITY);
        assert_eq!(d("black", "slack"), f32::INFINITY);
    }

    #[test]
    fn sound_keys_of_misheard_app_names() {
        let k = |t: &str| sound_key(&t.split(' ').map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(k("item"), k("iterm"));
        assert_eq!(k("t tree"), k("t3"));
        assert_eq!(k("t three"), "t3");
        assert_eq!(k("lag"), "lak");
        assert_eq!(k("slack"), "slak");
        assert_ne!(k("cal"), k("cap"));
        assert_ne!(k("item"), k("terminal"));
    }

    #[test]
    fn distance() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("slag", "slack"), 2);
        assert_eq!(edit_distance("jon", "john"), 1);
        assert_eq!(edit_distance("teh", "the"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn keys() {
        assert_eq!(phonetic_key("slack"), phonetic_key("slag"));
        assert_eq!(phonetic_key("john"), phonetic_key("jon"));
        assert_eq!(phonetic_key("sean"), phonetic_key("shawn"));
        assert_eq!(phonetic_key("kate"), phonetic_key("cate"));
        assert_eq!(phonetic_key("phil"), phonetic_key("fill"));
        assert_eq!(phonetic_key("knight"), phonetic_key("night"));
        assert_eq!(phonetic_key("robert"), "R163");
        assert_eq!(phonetic_key("tymczak"), "T522");
        assert_ne!(phonetic_key("slack"), phonetic_key("black"));
        assert_ne!(phonetic_key("slack"), phonetic_key("slackbot"));
        assert_eq!(phonetic_key("123"), "");
    }

    #[test]
    fn similar_names() {
        assert_eq!(similarity("slack", "slack"), Some(1.0));
        let slag = similarity("slag", "slack").unwrap();
        assert!((slag - 0.88).abs() < 1e-6);
        let jon = similarity("jon", "john").unwrap();
        assert!((jon - 0.94).abs() < 1e-6);
        assert!(similarity("shawn", "sean").is_some());
        assert!(similarity("marya", "maria").is_some());
        assert!(similarity("saffari", "safari").is_some());
        // A fuzzy hit is always below an exact one.
        assert!(slag < 1.0 && jon < 1.0);
    }

    #[test]
    fn dissimilar_names() {
        assert_eq!(similarity("black", "slack"), None);
        assert_eq!(similarity("mail", "slack"), None);
        assert_eq!(similarity("jack", "john"), None);
        assert_eq!(similarity("wei", "maria"), None);
        // Two-letter words only match exactly.
        assert_eq!(similarity("on", "of"), None);
        assert_eq!(similarity("", "slack"), None);
    }
}
