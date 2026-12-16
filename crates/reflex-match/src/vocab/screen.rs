//! Terms visible in the frontmost window. Memory only.

use super::spoken::spoken_forms;
use crate::normalize::is_function_word;
use reflex_types::{AxNode, AxTree, Term, TermSource};
use std::collections::HashSet;

/// At most this many on-screen terms.
pub const MAX_SCREEN_TERMS: usize = 200;
/// Longest on-screen term, in characters.
pub const MAX_SCREEN_TERM_CHARS: usize = 40;
/// Texts longer than this are prose: only identifier-like tokens are taken
/// from them.
const PROSE_CHARS: usize = 80;

/// Roles whose value is something the user typed. Their value is never
/// read; their title or label is.
fn is_field(role: &str) -> bool {
    let r = role.strip_prefix("AX").unwrap_or(role);
    [
        "TextField",
        "TextArea",
        "SearchField",
        "ComboBox",
        "SecureTextField",
        "TextView",
        "WebArea",
    ]
    .iter()
    .any(|f| f.eq_ignore_ascii_case(r))
}

fn role_is(node: &AxNode, role: &str) -> bool {
    node.role
        .strip_prefix("AX")
        .unwrap_or(&node.role)
        .eq_ignore_ascii_case(role)
}

/// Like an identifier: letters with digits, an inner capital, or an inner
/// `_`, `.` or `-` between letters or digits.
fn identifier_like(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    let letters = cs.iter().any(|c| c.is_alphabetic());
    let digits = cs.iter().any(|c| c.is_ascii_digit());
    let inner_cap = cs
        .windows(2)
        .any(|w| w[0].is_lowercase() && w[1].is_uppercase());
    let inner_sep = cs
        .windows(3)
        .any(|w| w[0].is_alphanumeric() && "_.-".contains(w[1]) && w[2].is_alphanumeric());
    letters && cs.len() >= 2 && (digits || inner_cap || inner_sep)
}

fn capitalized(w: &str) -> bool {
    let mut cs = w.chars();
    cs.next().is_some_and(|c| c.is_uppercase()) && !is_function_word(&w.to_lowercase())
}

fn trim(t: &str) -> &str {
    t.trim_matches(|c: char| !c.is_alphanumeric() && c != '#' && c != '+')
}

/// Candidate terms in one text, with a preference: 2 for identifier-like,
/// 1 for proper-noun-like.
fn candidates(text: &str, out: &mut Vec<(u8, String)>) {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(trim)
        .filter(|w| !w.is_empty())
        .collect();
    let prose = text.chars().count() > PROSE_CHARS;
    for w in &words {
        if identifier_like(w) {
            out.push((2, (*w).to_owned()));
        }
    }
    if prose {
        return;
    }
    // Runs of capitalized words, up to three. In a short label the first
    // word counts too ("Maria Garcia"); in a sentence it does not.
    let short = words.len() <= 4;
    let mut i = 0;
    while i < words.len() {
        if capitalized(words[i]) && (short || i > 0) && !identifier_like(words[i]) {
            let mut j = i;
            while j + 1 < words.len() && j + 1 - i < 3 && capitalized(words[j + 1]) {
                j += 1;
            }
            out.push((1, words[i..=j].join(" ")));
            i = j + 1;
        } else {
            i += 1;
        }
    }
}

fn collect(node: &AxNode, out: &mut Vec<(u8, String)>) {
    // A secure field and everything in it is skipped.
    if node.secure {
        return;
    }
    for text in [&node.title, &node.description].into_iter().flatten() {
        candidates(text, out);
    }
    // Static text shows its text as its value; no other value is read, and
    // never the value of a field the user types in.
    if role_is(node, "StaticText") && !is_field(&node.role) {
        if let Some(v) = &node.value {
            candidates(v, out);
        }
    }
    for c in &node.children {
        collect(c, out);
    }
}

/// Terms from the titles and labels of the frontmost window, source
/// `OnScreen`, with their spoken forms. Identifier-like tokens come first,
/// then proper-noun-like runs; prose gives only identifiers. At most
/// [`MAX_SCREEN_TERMS`], each at most [`MAX_SCREEN_TERM_CHARS`] characters.
///
/// Never reads the value of a text field, search field or any other input,
/// nor anything inside a secure element. Empty when the tree's app is not
/// frontmost. Keep the result in memory only
/// ([`TermSource::may_be_stored`] is false for it).
pub fn terms_on_screen(tree: &AxTree) -> Vec<Term> {
    if !tree.frontmost {
        return Vec::new();
    }
    let mut windows: Vec<&AxNode> = Vec::new();
    tree.root.walk(&mut |n| {
        if role_is(n, "Window") {
            windows.push(n);
        }
    });
    let window = windows
        .iter()
        .find(|w| w.title.is_some() && w.title == tree.window_title)
        .or_else(|| windows.iter().find(|w| w.focused))
        .or_else(|| windows.first())
        .copied()
        .unwrap_or(&tree.root);
    let mut found: Vec<(u8, String)> = Vec::new();
    if let Some(t) = &tree.window_title {
        candidates(t, &mut found);
    }
    collect(window, &mut found);
    // Stable: identifiers first, then proper nouns, each in screen order.
    found.sort_by_key(|(p, _)| std::cmp::Reverse(*p));
    let mut seen = HashSet::new();
    found
        .into_iter()
        .map(|(_, t)| t)
        .filter(|t| t.chars().count() <= MAX_SCREEN_TERM_CHARS)
        .filter(|t| seen.insert(t.to_lowercase()))
        .take(MAX_SCREEN_TERMS)
        .map(|t| {
            let mut term = Term::new(&t, TermSource::OnScreen);
            term.spoken_forms = spoken_forms(&t);
            term
        })
        .collect()
}

/// The on-screen terms after the window changed. A complete tree replaces
/// the previous terms. A partial tree only adds: a term missing from a
/// partial tree may sit in the part that was not read, so its absence
/// removes nothing.
pub fn refresh_on_screen(previous: &[Term], tree: &AxTree) -> Vec<Term> {
    let fresh = terms_on_screen(tree);
    if !tree.partial {
        return fresh;
    }
    let mut out = previous.to_vec();
    for t in fresh {
        if !out
            .iter()
            .any(|p| p.canonical.eq_ignore_ascii_case(&t.canonical))
        {
            out.push(t);
        }
    }
    out.truncate(MAX_SCREEN_TERMS);
    out
}
