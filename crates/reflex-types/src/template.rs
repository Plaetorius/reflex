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
    fn lists_placeholders_once() {
        assert_eq!(
            placeholders("message {person} on slack, {person.name}: {text}").unwrap(),
            vec!["person".to_owned(), "text".to_owned()]
        );
    }
}
