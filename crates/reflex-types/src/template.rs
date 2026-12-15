use crate::SlotValues;
use thiserror::Error;

/// One piece of a template: literal text or a slot placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// Text copied as is.
    Lit(String),
    /// A placeholder `{slot}` or `{slot.field}`.
    Slot {
        /// Slot name.
        name: String,
        /// Field of the slot value, such as `name` or `user_id`.
        field: Option<String>,
    },
}

/// A template could not be parsed or rendered.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TemplateError {
    /// A `{` was never closed, or a `}` had no opening brace.
    #[error("unbalanced brace in template {0:?}")]
    Unbalanced(String),
    /// A placeholder was empty or held characters other than letters, digits,
    /// `_` and one `.`.
    #[error("bad placeholder {{{0}}}")]
    BadPlaceholder(String),
    /// The template names a slot that has no value.
    #[error("no value for slot {0:?}")]
    MissingSlot(String),
    /// A text operand of a check is empty, in the template or after slot
    /// values were filled in. An empty operand would decide the check by
    /// itself, whatever is on screen.
    #[error("empty text in a check: {0}")]
    EmptyOperand(String),
    /// A slot that supplies a whole URL holds something other than an
    /// `http://` or `https://` address.
    #[error("slot {0:?} does not hold an http or https URL")]
    UnsafeUrl(String),
    /// The slot has a value, and that value has no such field.
    #[error("slot {slot:?} has no field {field:?}")]
    MissingField {
        /// Slot name.
        slot: String,
        /// Field asked for.
        field: String,
    },
}

/// Splits a template into literal text and placeholders.
///
/// `{{` and `}}` stand for literal braces. Used for triggers
/// (`message {person} on slack`), deep links and step text.
pub fn tokens(template: &str) -> Result<Vec<Token>, TemplateError> {
    let bad = || TemplateError::Unbalanced(template.to_owned());
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                lit.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                lit.push('}');
            }
            '}' => return Err(bad()),
            '{' => {
                let mut inner = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some('{') | None => return Err(bad()),
                        Some(ch) => inner.push(ch),
                    }
                }
                let (name, field) = match inner.split_once('.') {
                    Some((n, f)) => (n, Some(f)),
                    None => (inner.as_str(), None),
                };
                let ident = |s: &str| {
                    !s.is_empty() && s.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                };
                if !ident(name) || field.is_some_and(|f| !ident(f)) {
                    return Err(TemplateError::BadPlaceholder(inner));
                }
                if !lit.is_empty() {
                    out.push(Token::Lit(std::mem::take(&mut lit)));
                }
                out.push(Token::Slot {
                    name: name.to_owned(),
                    field: field.map(str::to_owned),
                });
            }
            other => lit.push(other),
        }
    }
    if !lit.is_empty() {
        out.push(Token::Lit(lit));
    }
    Ok(out)
}

/// Names of the slots a template uses, in order of first use, without repeats.
pub fn placeholders(template: &str) -> Result<Vec<String>, TemplateError> {
    let mut names: Vec<String> = Vec::new();
    for token in tokens(template)? {
        if let Token::Slot { name, .. } = token {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// Substitutes slot values into a template.
///
/// `{person}` renders the text or the entity name. `{person.user_id}` renders
/// that identifier of the entity. Values are inserted as is, with no escaping:
/// callers that build a URL or a predicate must not rely on this to keep
/// structure. Predicates render through [`crate::Predicate::render`], which
/// substitutes after parsing.
pub fn render(template: &str, slots: &SlotValues) -> Result<String, TemplateError> {
    let mut out = String::new();
    for token in tokens(template)? {
        match token {
            Token::Lit(l) => out.push_str(&l),
            Token::Slot { name, field } => {
                let value = slots
                    .get(&name)
                    .ok_or_else(|| TemplateError::MissingSlot(name.clone()))?;
                match field {
                    None => out.push_str(value.display()),
                    Some(f) => {
                        out.push_str(value.field(&f).ok_or(TemplateError::MissingField {
                            slot: name,
                            field: f,
                        })?)
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Schemes a slot may supply when it holds a whole URL.
const WHOLE_URL_SCHEMES: &[&str] = &["http://", "https://"];

fn percent_encode(value: &str, out: &mut String) {
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
}

/// Substitutes slot values into a URL template.
///
/// Every slot value is percent-encoded as one URI component, so a value can
/// fill a path segment or a query value and cannot add a parameter, change
/// the host or change the scheme. The scheme and the authority always come
/// from the template: a slot before the end of the authority is refused, and
/// so is a value that is empty, `.` or `..`.
///
/// One exception: a template that is exactly one placeholder, as in
/// `open: "{url}"`, takes the value whole. That value must start with
/// `http://` or `https://`, so a slot can never produce a `file:`,
/// `javascript:` or app-scheme URL on its own.
pub fn render_url(template: &str, slots: &SlotValues) -> Result<String, TemplateError> {
    let parts = tokens(template)?;
    let lookup = |name: &str, field: &Option<String>| -> Result<String, TemplateError> {
        let value = slots
            .get(name)
            .ok_or_else(|| TemplateError::MissingSlot(name.to_owned()))?;
        match field {
            None => Ok(value.display().to_owned()),
            Some(f) => {
                value
                    .field(f)
                    .map(str::to_owned)
                    .ok_or_else(|| TemplateError::MissingField {
                        slot: name.to_owned(),
                        field: f.clone(),
                    })
            }
        }
    };
    if let [Token::Slot { name, field }] = parts.as_slice() {
        let whole = lookup(name, field)?;
        let lower = whole.trim().to_lowercase();
        if !WHOLE_URL_SCHEMES.iter().any(|s| lower.starts_with(s)) {
            return Err(TemplateError::UnsafeUrl(name.clone()));
        }
        return Ok(whole.trim().to_owned());
    }
    let mut out = String::new();
    for token in &parts {
        match token {
            Token::Lit(l) => out.push_str(l),
            Token::Slot { name, field } => {
                if !past_authority(&out) {
                    return Err(TemplateError::UnsafeUrl(name.clone()));
                }
                let value = lookup(name, field)?;
                // An empty value or a dot segment would change which path the
                // URL names, since a URL parser resolves "." and "..".
                if matches!(value.trim(), "" | "." | "..") {
                    return Err(TemplateError::UnsafeUrl(name.clone()));
                }
                percent_encode(&value, &mut out);
            }
        }
    }
    Ok(out)
}

/// True when the text so far fixes the scheme and, for a `scheme://` URL,
/// the whole authority, so a slot placed after it cannot change either.
fn past_authority(so_far: &str) -> bool {
    let Some((scheme, rest)) = so_far.split_once(':') else {
        return false;
    };
    let scheme_ok = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    match rest.strip_prefix("//") {
        Some(after) => scheme_ok && after.contains(['/', '?', '#']),
        None => scheme_ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entity, ResolvedBy, SlotType, SlotValue};

    fn slots() -> SlotValues {
        let jack = Entity {
            name: "Jack".into(),
            app: "slack".into(),
            kind: SlotType::Contact,
            ids: [("team_id", "T123"), ("user_id", "U456")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            resolved_by: ResolvedBy::User,
            last_used: None,
        };
        SlotValues::from([
            ("person".to_owned(), SlotValue::Entity(jack)),
            ("text".to_owned(), SlotValue::Text("on my way".into())),
        ])
    }

    #[test]
    fn renders_text_names_and_ids() {
        let s = slots();
        assert_eq!(
            render("slack://user?team={person.team_id}&id={person.user_id}", &s).unwrap(),
            "slack://user?team=T123&id=U456"
        );
        assert_eq!(render("{person}: {text}", &s).unwrap(), "Jack: on my way");
        assert_eq!(render("{person.name}", &s).unwrap(), "Jack");
        assert_eq!(render("a {{b}} c", &s).unwrap(), "a {b} c");
    }

    #[test]
    fn reports_missing_values() {
        let s = slots();
        assert_eq!(
            render("{nobody}", &s),
            Err(TemplateError::MissingSlot("nobody".into()))
        );
        assert!(matches!(
            render("{person.email}", &s),
            Err(TemplateError::MissingField { .. })
        ));
        assert!(matches!(
            render("{text.name}", &s),
            Err(TemplateError::MissingField { .. })
        ));
    }

    #[test]
    fn rejects_malformed_templates() {
        assert!(matches!(
            tokens("open {app"),
            Err(TemplateError::Unbalanced(_))
        ));
        assert!(matches!(
            tokens("open app}"),
            Err(TemplateError::Unbalanced(_))
        ));
        assert!(matches!(
            tokens("{}"),
            Err(TemplateError::BadPlaceholder(_))
        ));
        assert!(matches!(
            tokens("{a b}"),
            Err(TemplateError::BadPlaceholder(_))
        ));
        assert!(matches!(
            tokens("{a.b.c}"),
            Err(TemplateError::BadPlaceholder(_))
        ));
    }

    #[test]
    fn url_slots_are_encoded_as_one_component() {
        let mut s = slots();
        assert_eq!(
            render_url("slack://user?team={person.team_id}&id={person.user_id}", &s).unwrap(),
            "slack://user?team=T123&id=U456"
        );
        s.insert("q".into(), SlotValue::Text("a b&admin=1#x/../y".into()));
        assert_eq!(
            render_url("https://example.com/search?q={q}", &s).unwrap(),
            "https://example.com/search?q=a%20b%26admin%3D1%23x%2F..%2Fy"
        );
    }

    #[test]
    fn a_slot_cannot_set_the_scheme_or_the_authority() {
        let mut s = slots();
        s.insert("x".into(), SlotValue::Text("evil.example".into()));
        for template in [
            "https://{x}",
            "https://{x}/path",
            "https://a.{x}/",
            "{x}://host/",
            "{x}/a",
        ] {
            assert_eq!(
                render_url(template, &s),
                Err(TemplateError::UnsafeUrl("x".into())),
                "{template}"
            );
        }
        assert_eq!(render_url("mailto:{x}", &s).unwrap(), "mailto:evil.example");
        assert_eq!(
            render_url("https://host/{x}", &s).unwrap(),
            "https://host/evil.example"
        );
    }

    #[test]
    fn empty_and_dot_values_are_refused_in_a_url() {
        let mut s = slots();
        for bad in ["", " ", ".", ".."] {
            s.insert("x".into(), SlotValue::Text(bad.into()));
            assert_eq!(
                render_url("https://host/a/{x}/b", &s),
                Err(TemplateError::UnsafeUrl("x".into()))
            );
        }
    }

    #[test]
    fn a_whole_url_slot_must_be_http_or_https() {
        let mut s = slots();
        s.insert(
            "url".into(),
            SlotValue::Text(" https://example.com/a?b=c ".into()),
        );
        assert_eq!(
            render_url("{url}", &s).unwrap(),
            "https://example.com/a?b=c"
        );
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "slack://x",
            "example.com",
        ] {
            s.insert("url".into(), SlotValue::Text(bad.into()));
            assert_eq!(
                render_url("{url}", &s),
                Err(TemplateError::UnsafeUrl("url".into()))
            );
        }
    }

    #[test]
    fn lists_placeholders_once() {
        assert_eq!(
            placeholders("message {person} on slack, {person.name}: {text}").unwrap(),
            vec!["person".to_owned(), "text".to_owned()]
        );
    }
}
