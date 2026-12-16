//! What of a tree may be recorded: the rule for identifiers.
//!
//! An `AXIdentifier` is usually a developer constant (`search`,
//! `week-view-menu-item`), but some apps build identifiers from user content:
//! Calendar embeds calendar names in menu item identifiers. The tree keeps
//! every identifier as it is, because selectors need the real one at run
//! time. Anything that prints, logs, saves or explains a tree asks
//! [`identifier_is_safe_to_record`] first.

use reflex_types::{AxTree, Predicate, Selector};
use std::collections::BTreeSet;

/// Every text a tree shows (titles, values, descriptions, the window
/// title), held in memory only to tell an app constant from user content.
/// It has no `Debug`, `Display` or serializer, on purpose.
pub struct ShownTexts {
    lower: BTreeSet<String>,
    long: Vec<String>,
}

impl ShownTexts {
    /// Collects the texts `tree` shows. Secure values are never in a tree,
    /// so they are never here either.
    pub fn of(tree: &AxTree) -> Self {
        let mut raw = BTreeSet::new();
        if let Some(t) = &tree.window_title {
            raw.insert(t.trim().to_owned());
        }
        tree.root.walk(&mut |n| {
            for t in [&n.title, &n.value, &n.description].into_iter().flatten() {
                raw.insert(t.trim().to_owned());
            }
        });
        raw.remove("");
        ShownTexts {
            lower: raw.iter().map(|t| t.to_lowercase()).collect(),
            long: raw.into_iter().filter(|t| t.chars().count() >= 4).collect(),
        }
    }

    /// No text at all, for an identifier seen without its tree. Only the
    /// rules on the identifier's form then apply.
    pub fn none() -> Self {
        ShownTexts {
            lower: BTreeSet::new(),
            long: Vec::new(),
        }
    }

    fn is_shown(&self, s: &str) -> bool {
        self.lower.contains(&s.trim().to_lowercase())
    }

    fn is_embedded(&self, s: &str) -> bool {
        self.long.iter().any(|t| s.contains(t.as_str()))
    }
}

/// True when `id` looks like a constant chosen by a developer: 1 to 40
/// ASCII letters, digits, `.`, `_` or `-`, starting with a letter, with no
/// run of five or more digits and no run of twelve or more hexadecimal
/// digits (record ids, UUIDs).
fn is_constant_form(id: &str) -> bool {
    let ok_len = (1..=40).contains(&id.len());
    let ok_chars = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let starts = id.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let (mut digits, mut hex, mut long_run) = (0, 0, false);
    for c in id.chars() {
        digits = if c.is_ascii_digit() { digits + 1 } else { 0 };
        hex = if c.is_ascii_hexdigit() { hex + 1 } else { 0 };
        long_run |= digits >= 5 || hex >= 12;
    }
    ok_len && ok_chars && starts && !long_run
}

/// True for lowercase segments with a segment that starts with a capital
/// appended (`merge-calendar-with-Somename`): a constant prefix plus a name.
fn has_mixed_segments(id: &str) -> bool {
    let segs: Vec<&str> = id
        .split(['-', '_', '.'])
        .filter(|x| !x.is_empty())
        .collect();
    segs.len() > 1
        && segs
            .iter()
            .any(|x| x.starts_with(|c: char| c.is_ascii_lowercase()))
        && segs
            .iter()
            .any(|x| x.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// True when the identifier `id` may be printed, logged or saved.
///
/// All of these must hold:
/// - it has the form of a developer constant (see above);
/// - it equals no text the tree shows, ignoring case;
/// - it contains no shown text of four or more characters;
/// - it is not lowercase segments with a capitalized segment appended (the
///   shape of `prefix-<SomeName>`).
///
/// `shown` is [`ShownTexts::of`] the tree the identifier came from. This
/// rule decides what is recorded only; the tree keeps every identifier.
pub fn identifier_is_safe_to_record(id: &str, shown: &ShownTexts) -> bool {
    is_constant_form(id) && !shown.is_shown(id) && !has_mixed_segments(id) && !shown.is_embedded(id)
}

/// What replaces an identifier that may not be recorded.
pub const HIDDEN_IDENTIFIER: &str = "<redacted>";

/// `selector` with its identifier replaced by [`HIDDEN_IDENTIFIER`] when
/// [`identifier_is_safe_to_record`] refuses it. For printing, logging or
/// saving a selector; act with the original.
pub fn hide_unsafe_identifier(selector: &Selector, shown: &ShownTexts) -> Selector {
    let mut sel = selector.clone();
    if let Some(id) = &sel.identifier {
        if !identifier_is_safe_to_record(id, shown) {
            sel.identifier = Some(HIDDEN_IDENTIFIER.to_owned());
        }
    }
    sel
}

/// `predicate` with every selector passed through
/// [`hide_unsafe_identifier`]. For printing, logging or saving a predicate
/// (its `Display` gives the text); evaluate the original. Compose with
/// [`Predicate::redacted`] to hide compared values as well.
pub fn hide_unsafe_identifiers(predicate: &Predicate, shown: &ShownTexts) -> Predicate {
    let hide = |sel: &Selector| hide_unsafe_identifier(sel, shown);
    match predicate {
        Predicate::Focused(sel) => Predicate::Focused(hide(sel)),
        Predicate::Exists(sel) => Predicate::Exists(hide(sel)),
        Predicate::Value { target, op, text } => Predicate::Value {
            target: hide(target),
            op: *op,
            text: text.clone(),
        },
        Predicate::Count { target, op, n } => Predicate::Count {
            target: hide(target),
            op: *op,
            n: *n,
        },
        Predicate::ChildCount { target, op, n } => Predicate::ChildCount {
            target: hide(target),
            op: *op,
            n: *n,
        },
        Predicate::All(ps) => Predicate::All(
            ps.iter()
                .map(|p| hide_unsafe_identifiers(p, shown))
                .collect(),
        ),
        Predicate::Any(ps) => Predicate::Any(
            ps.iter()
                .map(|p| hide_unsafe_identifiers(p, shown))
                .collect(),
        ),
        Predicate::Not(inner) => Predicate::Not(Box::new(hide_unsafe_identifiers(inner, shown))),
        Predicate::Frontmost(_)
        | Predicate::Running(_)
        | Predicate::Hidden(_)
        | Predicate::WindowMinimized
        | Predicate::WindowFullScreen
        | Predicate::WindowTitle { .. }
        | Predicate::FocusedValue { .. } => predicate.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::AxNode;

    fn tree(nodes: Vec<AxNode>) -> AxTree {
        let mut root = AxNode::new("Application");
        root.children = nodes;
        AxTree {
            app: "x".into(),
            captured_unix_ms: 0,
            partial: false,
            pid: None,
            frontmost: false,
            window_title: None,
            root,
            cuts: Vec::new(),
        }
    }

    fn item(title: &str, id: &str) -> AxNode {
        let mut n = AxNode::new("MenuItem");
        if !title.is_empty() {
            n.title = Some(title.into());
        }
        n.identifier = Some(id.into());
        n
    }

    #[test]
    fn identifiers_built_from_names_are_not_recorded() {
        let t = tree(vec![
            item("Homebase", "merge-calendar-with-Homebase"),
            item("", "merge-with-Otherplace"),
            item("Week", "week-view-menu-item"),
            item("Groceries", "groceries"),
            item("Groceries", "list-groceries-row"),
        ]);
        let shown = ShownTexts::of(&t);
        let ok: Vec<bool> = t
            .root
            .children
            .iter()
            .map(|n| identifier_is_safe_to_record(n.identifier.as_deref().unwrap(), &shown))
            .collect();
        // Embedded name, appended capitalized name, a constant, equal to a
        // shown title (any case), and holding a shown title.
        assert_eq!(ok, [false, false, true, false, true]);
        // The last one holds "Groceries" only lowercased: not as written.
        assert!(!identifier_is_safe_to_record("list-Groceries-row", &shown));
    }

    #[test]
    fn predicates_print_without_unsafe_identifiers() {
        let t = tree(vec![item("Homebase", "merge-calendar-with-Homebase")]);
        let shown = ShownTexts::of(&t);
        let p: Predicate = "exists(id=merge-calendar-with-Homebase) && !focused(id=search) && count(id=Homebase) > 1"
            .parse()
            .unwrap();
        let text = hide_unsafe_identifiers(&p, &shown).to_string();
        assert!(!text.contains("Homebase"), "{text}");
        assert!(text.contains("search"), "{text}");
        assert_eq!(text.matches(HIDDEN_IDENTIFIER).count(), 2, "{text}");
    }

    #[test]
    fn only_constant_forms_are_recorded() {
        let none = ShownTexts::none();
        for (id, ok) in [
            ("search", true),
            ("_NS:12", false),
            ("note-1234567", false),
            ("a1b2c3d4e5f6a7b8", false),
            ("has space", false),
            ("", false),
            ("1abc", false),
            (&"x".repeat(41), false),
        ] {
            assert_eq!(identifier_is_safe_to_record(id, &none), ok, "{id}");
        }
    }
}
