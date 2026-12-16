//! On-screen text for a tier 2 question: secure values dropped and
//! sensitive-looking spans masked before anything reaches a prompt.
//!
//! Two layers:
//!
//! 1. [`screen_text`] renders an accessibility tree with every secure
//!    field's value cleared ([`reflex_types::AxNode::scrub_secure`]), so a
//!    password value is never in the text at all.
//! 2. [`redact_sensitive`] masks spans that look like secrets or personal
//!    numbers: e-mail addresses, runs of 8 or more digits (card, account and
//!    phone numbers, one-time codes of that length), long mixed letter and
//!    digit tokens (API keys, session ids), and the value after a word like
//!    "password" or "token". Every question built by [`crate::question`]
//!    applies it to screen text, so a caller that passes raw text is covered
//!    too.
//!
//! The masks are heuristics. They do not make arbitrary screen text safe;
//! they keep the common shapes of secrets out of a prompt.

use reflex_types::AxTree;

/// Mask for an e-mail address.
pub const MASK_EMAIL: &str = "(email)";
/// Mask for a long run of digits.
pub const MASK_NUMBER: &str = "(number)";
/// Mask for a long token.
pub const MASK_TOKEN: &str = "(token)";
/// Mask for the value after a secret keyword.
pub const MASK_SECRET: &str = "(secret)";

/// Digits in a run that is masked as a number. Separators (space, dash, dot)
/// between digit groups do not break a run.
pub const MIN_DIGIT_RUN: usize = 8;
/// Length from which a word of letters and digits mixed is a token.
pub const MIN_TOKEN_LEN: usize = 20;

/// Words after which the next word is a secret value.
const SECRET_KEYS: &[&str] = &[
    "password", "passwd", "passcode", "pin", "token", "secret", "apikey", "api_key", "api-key",
    "otp", "cvv", "cvc",
];

/// Renders a tree for a tier 2 prompt: secure values cleared, then
/// [`AxTree::to_text`] with `max_nodes`, then [`redact_sensitive`]. A
/// partial tree starts with a line saying so, so a missing element is not
/// read as absent.
pub fn screen_text(tree: &AxTree, max_nodes: usize) -> String {
    let mut tree = tree.clone();
    tree.root.scrub_secure();
    let text = redact_sensitive(&tree.to_text(max_nodes));
    if tree.partial {
        format!("(partial: the tree was not fully read; an element missing here may exist)\n{text}")
    } else {
        text
    }
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '=' | '.')
}

fn looks_like_email(word: &str) -> bool {
    let Some((user, host)) = word.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || c == '.' || c == '-')
}

fn looks_like_token(word: &str) -> bool {
    word.chars().count() >= MIN_TOKEN_LEN
        && word.chars().all(is_token_char)
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
}

/// The last name-like part of `text` (after any quote, parenthesis or
/// `=`), lower-cased: `value="Password` gives `password`.
fn key_tail(text: &str) -> String {
    text.trim_end_matches(['"', '\''])
        .rsplit(['"', '\'', '(', '='])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

fn is_secret_key(text: &str) -> bool {
    SECRET_KEYS.contains(&key_tail(text).as_str())
}

/// One word, masked when it is an e-mail address, a long token, a
/// `key=value` pair with a secret key, or the value after a secret key
/// written as a label (`Password:`).
fn mask_word(word: &str, after_key: &mut bool) -> String {
    let quotes = ['"', '\''];
    // `token=abc123`, `value="pin:1234"`: mask what follows the separator.
    for (pos, sep) in word.match_indices(['=', ':']) {
        let (k, rest) = (&word[..pos], &word[pos + sep.len()..]);
        if is_secret_key(k) && !rest.trim_matches(quotes).is_empty() {
            *after_key = false;
            let close = if rest.ends_with(quotes) {
                &rest[rest.len() - 1..]
            } else {
                ""
            };
            return format!("{k}{sep}{MASK_SECRET}{close}");
        }
    }
    // `Password:` or `"token" =`: the next word is the secret.
    let label = word.trim_end_matches(quotes);
    if let Some(key) = label.strip_suffix([':', '=']) {
        if is_secret_key(key) {
            *after_key = true;
            return word.to_owned();
        }
    }
    // Keep surrounding quotes and punctuation, judge the core.
    let core = word.trim_matches(|c: char| !(c.is_alphanumeric() || c == '@' || c == '_'));
    let lead = &word[..word.find(core).unwrap_or(0)];
    let trail = &word[lead.len() + core.len()..];
    let mask = if std::mem::take(after_key) && !core.is_empty() {
        Some(MASK_SECRET)
    } else if looks_like_email(core) {
        Some(MASK_EMAIL)
    } else if looks_like_token(core) {
        Some(MASK_TOKEN)
    } else {
        None
    };
    match mask {
        Some(m) => format!("{lead}{m}{trail}"),
        None => word.to_owned(),
    }
}

/// Masks word by word; whitespace is kept as it was.
fn mask_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_key = false;
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                out.push_str(&mask_word(&word, &mut after_key));
                word.clear();
            }
            if c == '\n' {
                after_key = false;
            }
            out.push(c);
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push_str(&mask_word(&word, &mut after_key));
    }
    out
}

/// Masks runs of [`MIN_DIGIT_RUN`] or more digits, allowing single spaces,
/// dashes and dots between digit groups.
fn mask_digit_runs(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // Extend the run over digits and single separators between digits.
        let start = i;
        let mut end = i;
        let mut digits = 0;
        let mut j = i;
        while j < chars.len() {
            if chars[j].is_ascii_digit() {
                digits += 1;
                j += 1;
                end = j;
            } else if matches!(chars[j], ' ' | '-' | '.')
                && chars.get(j + 1).is_some_and(|c| c.is_ascii_digit())
            {
                j += 1;
            } else {
                break;
            }
        }
        if digits >= MIN_DIGIT_RUN {
            out.push_str(MASK_NUMBER);
        } else {
            out.extend(&chars[start..end]);
        }
        i = end;
    }
    out
}

/// Masks sensitive-looking spans in screen text. See the module docs.
pub fn redact_sensitive(text: &str) -> String {
    mask_digit_runs(&mask_words(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::AxNode;

    #[test]
    fn secure_values_never_reach_the_text() {
        let mut pw = AxNode::new("TextField");
        pw.identifier = Some("password".into());
        pw.secure = true;
        pw.value = Some("correct horse battery".into());
        let mut name = AxNode::new("TextField");
        name.value = Some("hello".into());
        let mut root = AxNode::new("Window");
        root.children = vec![pw, name];
        let tree = AxTree {
            app: "notes".into(),
            captured_unix_ms: 0,
            partial: true,
            cuts: Vec::new(),
            pid: None,
            frontmost: true,
            window_title: None,
            root,
        };
        let text = screen_text(&tree, 50);
        assert!(!text.contains("correct horse"), "{text}");
        assert!(text.contains("secure"));
        assert!(text.contains("hello"));
        assert!(text.starts_with("(partial"), "{text}");
    }

    #[test]
    fn sensitive_shapes_are_masked() {
        let t = redact_sensitive(
            "Contact jane.doe@example.com now\ncard 4111 1111 1111 1111 exp 12/29\n\
             key sk_live_abcdef0123456789XYZ ok\npassword: hunter2 and then\ntoken=abc123",
        );
        assert!(!t.contains("jane.doe"), "{t}");
        assert!(t.contains(MASK_EMAIL));
        assert!(!t.contains("4111"), "{t}");
        assert!(t.contains(MASK_NUMBER));
        assert!(t.contains("12/29"), "short numbers stay: {t}");
        assert!(!t.contains("sk_live"), "{t}");
        assert!(t.contains(MASK_TOKEN));
        assert!(!t.contains("hunter2"), "{t}");
        assert!(t.contains("password: (secret) and then"), "{t}");
        assert!(!t.contains("abc123"), "{t}");
        assert!(t.contains("token=(secret)"), "{t}");
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for s in [
            "Button title=\"Send\" id=\"send\"",
            "open Slack and message Jack at 9:30",
            "Window title=\"Fixture - Maria Garcia\"",
            "version 1.2.3 build 4567",
            "",
        ] {
            assert_eq!(redact_sensitive(s), s);
        }
    }

    #[test]
    fn digit_runs_need_eight_digits() {
        assert_eq!(redact_sensitive("1234567"), "1234567");
        assert_eq!(redact_sensitive("12345678"), MASK_NUMBER);
        assert_eq!(redact_sensitive("call 555-123-4567."), "call (number).");
        assert_eq!(redact_sensitive("a 1234 5678 b"), "a (number) b");
    }

    #[test]
    fn a_prompt_never_holds_raw_secrets_from_the_screen() {
        use crate::question::{build_prompt, slot_question, PromptStyle};
        use reflex_types::DecideContext;
        let ctx = DecideContext {
            request: "message jack".into(),
            tree_text: Some(
                "StaticText value=\"reach me at jack@example.org\"\n\
                 StaticText value=\"Password: s3cr3t-Value\"\n\
                 StaticText value=\"IBAN 1234 5678 9012 3456\""
                    .into(),
            ),
            ..Default::default()
        };
        let q = slot_question(
            "message jack",
            "contact",
            &["Jack Smith", "Jack Jones"],
            &ctx,
        );
        for style in [PromptStyle::Letter, PromptStyle::AnswerSlot] {
            let text = build_prompt(&q, &["A", "B"], style).text();
            for secret in ["jack@example.org", "s3cr3t", "9012"] {
                assert!(!text.contains(secret), "{style:?}: {text}");
            }
            assert!(text.contains("Jack Smith"));
        }
    }
}
