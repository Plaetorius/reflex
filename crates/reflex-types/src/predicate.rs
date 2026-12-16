use crate::{render, AppId, Selector, SlotValues, TemplateError};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// How two pieces of text are compared. Comparisons ignore case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextOp {
    /// The left text contains the right text.
    Contains,
    /// Both are equal after trimming.
    Equals,
    /// The left text starts with the right text.
    StartsWith,
}

impl TextOp {
    /// Applies the comparison, ignoring case and surrounding whitespace.
    /// Invisible characters (zero-width marks, the byte order mark) count as
    /// whitespace at the two ends only: web-based apps report an empty text
    /// box as a lone U+FEFF, which must read as empty. Inside the text they
    /// stay significant, so a name padded with one never equals the plain
    /// name.
    ///
    /// `Contains` and `StartsWith` are false when the right side is empty.
    pub fn test(self, left: &str, right: &str) -> bool {
        let edge = |c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}'
                )
        };
        let clean = |t: &str| t.trim_matches(edge).to_lowercase();
        let (l, r) = (clean(left), clean(right));
        // An empty right side would make contains and starts_with true for
        // any text, so a slot that rendered to nothing would pass every check.
        if r.is_empty() && self != TextOp::Equals {
            return false;
        }
        match self {
            TextOp::Contains => l.contains(&r),
            TextOp::Equals => l == r,
            TextOp::StartsWith => l.starts_with(&r),
        }
    }

    fn word(self) -> &'static str {
        match self {
            TextOp::Contains => "contains",
            TextOp::Equals => "==",
            TextOp::StartsWith => "starts_with",
        }
    }
}

/// How two counts are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CmpOp {
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
}

impl CmpOp {
    /// Applies the comparison.
    pub fn test(self, left: usize, right: usize) -> bool {
        match self {
            CmpOp::Gt => left > right,
            CmpOp::Ge => left >= right,
            CmpOp::Lt => left < right,
            CmpOp::Le => left <= right,
            CmpOp::Eq => left == right,
            CmpOp::Ne => left != right,
        }
    }

    fn word(self) -> &'static str {
        match self {
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
        }
    }
}

/// A deterministic postcondition on an accessibility tree.
///
/// The checker evaluates one of these when the app reports a change. No model
/// is involved. The text grammar is:
///
/// ```text
/// expr     := and ( "||" and )*
/// and      := unary ( "&&" unary )*
/// unary    := "!" unary | "(" expr ")" | atom
/// atom     := "focused(" selector ")"            an element matching it has focus
///           | "exists(" selector ")"             at least one element matches
///           | "frontmost(" app ")"               the app is frontmost
///           | "window.title" textop text
///           | "focused.value" textop text
///           | "value(" selector ")" textop text
///           | "count(" selector ")" cmp integer  number of matching elements
///           | "children(" selector ")" cmp integer   children of the first match
///           | role ".count" cmp integer          short for children(role=...)
/// selector := pair ( "," pair )*
/// pair     := ("role" | "title" | "id" | "index") "=" text | "title" "~=" text
/// textop   := "contains" | "==" | "equals" | "starts_with"
/// cmp      := ">" | ">=" | "<" | "<=" | "==" | "!="
/// text     := quoted string, or bare text up to "&&", "||", "," or ")"
/// ```
///
/// Examples: `focused(role=TextField)`, `window.title contains {person.name}`,
/// `list.count > 0`.
///
/// Four more atoms are answered by the source ([`crate::AxSource`]), never
/// by a tree, so a check that has only a tree cannot prove them. They are
/// left out of the grammar block above, which is what a tier 3 model is
/// shown:
///
/// - `running(app)`: a process of the app runs ([`crate::AxSource::running`]);
/// - `hidden(app)`: the app is hidden ([`crate::AxSource::hidden`]);
/// - `window.minimized`: the checked app's front window is minimized
///   ([`crate::AxSource::window_flags`]); false when the app has no window;
/// - `window.full_screen`: that window is in full screen; false when the
///   app has no window.
///
/// A flag the source could not read is unknown, never false.
///
/// Text may hold `{slot}` placeholders. [`Predicate::render`] fills them after
/// parsing, so a slot value can never add or change structure.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Predicate {
    /// An element matching the selector has keyboard focus.
    Focused(Selector),
    /// At least one element matches the selector.
    Exists(Selector),
    /// The app is frontmost.
    Frontmost(AppId),
    /// A process of the app is running. A tree cannot answer this for
    /// another app: the checker asks the source ([`crate::AxSource::running`]).
    Running(AppId),
    /// The app is hidden. A tree cannot answer this: the checker asks the
    /// source ([`crate::AxSource::hidden`]).
    Hidden(AppId),
    /// The checked app's front window is minimized. A tree cannot answer
    /// this: the checker asks the source ([`crate::AxSource::window_flags`]).
    WindowMinimized,
    /// The checked app's front window is in full screen. Read like
    /// [`Predicate::WindowMinimized`].
    WindowFullScreen,
    /// The focused window's title compares true against the text.
    WindowTitle {
        /// Comparison.
        op: TextOp,
        /// Right-hand text.
        text: String,
    },
    /// The focused element's value compares true against the text.
    FocusedValue {
        /// Comparison.
        op: TextOp,
        /// Right-hand text.
        text: String,
    },
    /// The value of the element the selector addresses compares true.
    Value {
        /// The element.
        target: Selector,
        /// Comparison.
        op: TextOp,
        /// Right-hand text.
        text: String,
    },
    /// The number of elements matching the selector compares true.
    Count {
        /// The elements counted.
        target: Selector,
        /// Comparison.
        op: CmpOp,
        /// Right-hand count.
        n: usize,
    },
    /// The number of children of the first matching element compares true.
    ChildCount {
        /// The parent element.
        target: Selector,
        /// Comparison.
        op: CmpOp,
        /// Right-hand count.
        n: usize,
    },
    /// Every part is true.
    All(Vec<Predicate>),
    /// At least one part is true.
    Any(Vec<Predicate>),
    /// The inner predicate is false.
    Not(Box<Predicate>),
}

/// A predicate or selector could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message} at offset {offset} in {input:?}")]
pub struct ParseError {
    /// What was wrong.
    pub message: String,
    /// Byte offset into the input.
    pub offset: usize,
    /// The whole input.
    pub input: String,
}

/// Longest predicate text accepted, in bytes.
const MAX_INPUT: usize = 4096;
/// Deepest nesting of `!` and parentheses accepted.
const MAX_DEPTH: usize = 32;

struct Parser<'a> {
    input: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Parser {
            input,
            pos: 0,
            depth: 0,
        }
    }

    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn err<T>(&self, message: &str) -> Result<T, ParseError> {
        Err(ParseError {
            message: message.to_owned(),
            offset: self.pos,
            input: self.input.to_owned(),
        })
    }

    fn ws(&mut self) {
        let trimmed = self.rest().trim_start();
        self.pos = self.input.len() - trimmed.len();
    }

    fn eat(&mut self, token: &str) -> bool {
        self.ws();
        if self.rest().starts_with(token) {
            self.pos += token.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Result<(), ParseError> {
        if self.eat(token) {
            Ok(())
        } else {
            self.err(&format!("expected {token:?}"))
        }
    }

    fn ident(&mut self) -> &'a str {
        self.ws();
        let rest = self.rest();
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(rest.len());
        self.pos += len;
        &rest[..len]
    }

    fn quoted(&mut self, quote: char) -> Result<String, ParseError> {
        let mut out = String::new();
        let mut chars = self.rest().char_indices();
        chars.next(); // opening quote
        while let Some((i, c)) = chars.next() {
            if c == quote {
                self.pos += i + c.len_utf8();
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, 'u')) => {
                    let hex: String = chars
                        .by_ref()
                        .map(|(_, h)| h)
                        .skip_while(|h| *h == '{')
                        .take_while(|h| *h != '}')
                        .collect();
                    match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        Some(ch) => out.push(ch),
                        None => return self.err("bad unicode escape"),
                    }
                }
                Some((_, other)) => out.push(other),
                None => break,
            }
        }
        self.err("unterminated string")
    }

    /// Quoted string, or bare text up to a structural token.
    fn text(&mut self) -> Result<String, ParseError> {
        self.ws();
        match self.rest().chars().next() {
            Some(q @ ('"' | '\'')) => self.quoted(q),
            _ => {
                let rest = self.rest();
                let end = ["&&", "||", ",", ")"]
                    .iter()
                    .filter_map(|t| rest.find(t))
                    .min()
                    .unwrap_or(rest.len());
                let bare = rest[..end].trim();
                if bare.is_empty() {
                    return self.err("expected text");
                }
                self.pos += end;
                Ok(bare.to_owned())
            }
        }
    }

    fn selector(&mut self) -> Result<Selector, ParseError> {
        let mut sel = Selector::default();
        loop {
            let key = self.ident();
            let contains = self.eat("~=");
            if !contains {
                self.expect("=")?;
            }
            let value = self.text()?;
            match (key, contains) {
                ("role", false) => sel.role = Some(value),
                ("title", false) => sel.title = Some(value),
                ("title", true) => sel.title_contains = Some(value),
                ("id" | "identifier", false) => sel.identifier = Some(value),
                ("index", false) => match value.parse() {
                    Ok(i) => sel.index = Some(i),
                    Err(_) => return self.err("index must be a whole number"),
                },
                _ => return self.err("unknown selector key"),
            }
            if !self.eat(",") {
                return Ok(sel);
            }
        }
    }

    fn paren_selector(&mut self) -> Result<Selector, ParseError> {
        self.expect("(")?;
        let sel = self.selector()?;
        self.expect(")")?;
        Ok(sel)
    }

    fn text_op(&mut self) -> Result<TextOp, ParseError> {
        for (word, op) in [
            ("contains", TextOp::Contains),
            ("starts_with", TextOp::StartsWith),
            ("equals", TextOp::Equals),
            ("==", TextOp::Equals),
        ] {
            if self.eat(word) {
                return Ok(op);
            }
        }
        self.err("expected contains, ==, equals or starts_with")
    }

    fn cmp(&mut self) -> Result<(CmpOp, usize), ParseError> {
        let ops = [
            (">=", CmpOp::Ge),
            ("<=", CmpOp::Le),
            ("==", CmpOp::Eq),
            ("!=", CmpOp::Ne),
            (">", CmpOp::Gt),
            ("<", CmpOp::Lt),
        ];
        let Some(op) = ops.iter().find(|(w, _)| self.eat(w)).map(|(_, op)| *op) else {
            return self.err("expected a comparison");
        };
        self.ws();
        let rest = self.rest();
        let len = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        match rest[..len].parse() {
            Ok(n) => {
                self.pos += len;
                Ok((op, n))
            }
            Err(_) => self.err("expected a whole number"),
        }
    }

    fn atom(&mut self) -> Result<Predicate, ParseError> {
        let start = self.pos;
        let name = self.ident();
        Ok(match name {
            "focused" => Predicate::Focused(self.paren_selector()?),
            "exists" => Predicate::Exists(self.paren_selector()?),
            "frontmost" => {
                self.expect("(")?;
                let app = self.text()?;
                self.expect(")")?;
                Predicate::Frontmost(AppId(app))
            }
            "running" => {
                self.expect("(")?;
                let app = self.text()?;
                self.expect(")")?;
                Predicate::Running(AppId(app))
            }
            "hidden" => {
                self.expect("(")?;
                let app = self.text()?;
                self.expect(")")?;
                Predicate::Hidden(AppId(app))
            }
            "window.minimized" => Predicate::WindowMinimized,
            "window.full_screen" => Predicate::WindowFullScreen,
            "window.title" => Predicate::WindowTitle {
                op: self.text_op()?,
                text: self.text()?,
            },
            "focused.value" => Predicate::FocusedValue {
                op: self.text_op()?,
                text: self.text()?,
            },
            "value" => {
                let target = self.paren_selector()?;
                Predicate::Value {
                    target,
                    op: self.text_op()?,
                    text: self.text()?,
                }
            }
            "count" => {
                let target = self.paren_selector()?;
                let (op, n) = self.cmp()?;
                Predicate::Count { target, op, n }
            }
            "children" => {
                let target = self.paren_selector()?;
                let (op, n) = self.cmp()?;
                Predicate::ChildCount { target, op, n }
            }
            other => match other.strip_suffix(".count") {
                Some(role) if !role.is_empty() && !role.contains('.') => {
                    let (op, n) = self.cmp()?;
                    Predicate::ChildCount {
                        target: Selector::role(role),
                        op,
                        n,
                    }
                }
                _ => {
                    self.pos = start;
                    return self.err("unknown predicate");
                }
            },
        })
    }

    fn unary(&mut self) -> Result<Predicate, ParseError> {
        // Predicate text can come from an app map or a model, so nesting is
        // bounded: the parser recurses once per `!` and per parenthesis.
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("nested too deeply");
        }
        let parsed = if self.eat("!") {
            Predicate::Not(Box::new(self.unary()?))
        } else if self.eat("(") {
            let inner = self.or()?;
            self.expect(")")?;
            inner
        } else {
            self.atom()?
        };
        self.depth -= 1;
        Ok(parsed)
    }

    fn and(&mut self) -> Result<Predicate, ParseError> {
        let mut parts = vec![self.unary()?];
        while self.eat("&&") {
            parts.push(self.unary()?);
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Predicate::All(parts)
        })
    }

    fn or(&mut self) -> Result<Predicate, ParseError> {
        let mut parts = vec![self.and()?];
        while self.eat("||") {
            parts.push(self.and()?);
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Predicate::Any(parts)
        })
    }

    fn finish<T>(&mut self, value: T) -> Result<T, ParseError> {
        self.ws();
        if self.rest().is_empty() {
            Ok(value)
        } else {
            self.err("unexpected trailing text")
        }
    }
}

impl FromStr for Predicate {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut p = Parser::new(s);
        if s.len() > MAX_INPUT {
            return p.err("predicate text is too long");
        }
        let pred = p.or()?;
        p.finish(pred)
    }
}

impl FromStr for Selector {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut p = Parser::new(s);
        let sel = p.selector()?;
        p.finish(sel)
    }
}

impl TryFrom<String> for Predicate {
    type Error = ParseError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<Predicate> for String {
    fn from(p: Predicate) -> String {
        p.to_string()
    }
}

impl fmt::Display for Predicate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn join(f: &mut fmt::Formatter<'_>, parts: &[Predicate], sep: &str) -> fmt::Result {
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    write!(f, " {sep} ")?;
                }
                match p {
                    Predicate::All(_) | Predicate::Any(_) => write!(f, "({p})")?,
                    _ => write!(f, "{p}")?,
                }
            }
            Ok(())
        }
        match self {
            Predicate::Focused(s) => write!(f, "focused({s})"),
            Predicate::Exists(s) => write!(f, "exists({s})"),
            Predicate::Frontmost(a) => write!(f, "frontmost({:?})", a.as_str()),
            Predicate::Running(a) => write!(f, "running({:?})", a.as_str()),
            Predicate::Hidden(a) => write!(f, "hidden({:?})", a.as_str()),
            Predicate::WindowMinimized => write!(f, "window.minimized"),
            Predicate::WindowFullScreen => write!(f, "window.full_screen"),
            Predicate::WindowTitle { op, text } => write!(f, "window.title {} {text:?}", op.word()),
            Predicate::FocusedValue { op, text } => {
                write!(f, "focused.value {} {text:?}", op.word())
            }
            Predicate::Value { target, op, text } => {
                write!(f, "value({target}) {} {text:?}", op.word())
            }
            Predicate::Count { target, op, n } => write!(f, "count({target}) {} {n}", op.word()),
            Predicate::ChildCount { target, op, n } => {
                // The sugar form only carries a role, so print it only then.
                match (
                    &target.role,
                    Selector::role(target.role.as_deref().unwrap_or("")) == *target,
                ) {
                    (Some(role), true) => write!(f, "{role}.count {} {n}", op.word()),
                    _ => write!(f, "children({target}) {} {n}", op.word()),
                }
            }
            Predicate::All(parts) => join(f, parts, "&&"),
            Predicate::Any(parts) => join(f, parts, "||"),
            Predicate::Not(inner) => write!(f, "!({inner})"),
        }
    }
}

/// Renders one text operand and refuses an empty result.
fn operand(text: &str, slots: &SlotValues) -> Result<String, TemplateError> {
    let rendered = render(text, slots)?;
    if rendered.trim().is_empty() {
        return Err(TemplateError::EmptyOperand(text.to_owned()));
    }
    Ok(rendered)
}

/// Renders the right side of a text comparison. `== ""` written by the
/// author is kept: "the field is empty" is a real check. Every other empty
/// result is refused: one emptied by a slot, or an empty `contains` or
/// `starts_with`, would say nothing about the screen.
fn compared(op: TextOp, text: &str, slots: &SlotValues) -> Result<String, TemplateError> {
    if op == TextOp::Equals && text.trim().is_empty() {
        return Ok(String::new());
    }
    operand(text, slots)
}

impl Selector {
    /// Fills `{slot}` placeholders in the selector's text fields. A field
    /// that renders to nothing is an error.
    pub fn render(&self, slots: &SlotValues) -> Result<Selector, TemplateError> {
        let fill = |field: &Option<String>| field.as_deref().map(|t| operand(t, slots)).transpose();
        Ok(Selector {
            role: self.role.clone(),
            title: fill(&self.title)?,
            title_contains: fill(&self.title_contains)?,
            identifier: fill(&self.identifier)?,
            index: self.index,
        })
    }
}

impl Predicate {
    /// The predicate with every text it compares an element's value against
    /// replaced by a marker.
    ///
    /// Records and traces hold this form when the step wrote into a secure
    /// field or one whose state is unknown: the check of a typed password
    /// names the password. Hiding the operand at this level does not depend
    /// on how the text is escaped when the predicate is printed.
    pub fn redacted(&self) -> Predicate {
        const MARK: &str = "<redacted>";
        match self {
            Predicate::FocusedValue { op, .. } => Predicate::FocusedValue {
                op: *op,
                text: MARK.to_owned(),
            },
            Predicate::Value { target, op, .. } => Predicate::Value {
                target: target.clone(),
                op: *op,
                text: MARK.to_owned(),
            },
            Predicate::All(ps) => Predicate::All(ps.iter().map(Predicate::redacted).collect()),
            Predicate::Any(ps) => Predicate::Any(ps.iter().map(Predicate::redacted).collect()),
            Predicate::Not(p) => Predicate::Not(Box::new(p.redacted())),
            other => other.clone(),
        }
    }

    /// [`Predicate::redacted`], and in addition every other text in the
    /// predicate (a window title, a selector's title or identifier) that
    /// contains one of `secrets` is replaced by the marker.
    ///
    /// The comparison is on the texts themselves, before printing, so a
    /// secret holding a quote or a backslash is found too. Empty secrets
    /// are ignored.
    pub fn redacted_of(&self, secrets: &[&str]) -> Predicate {
        const MARK: &str = "<redacted>";
        let hit = |t: &str| secrets.iter().any(|s| !s.is_empty() && t.contains(s));
        let text = |t: &String| if hit(t) { MARK.to_owned() } else { t.clone() };
        let sel = |s: &Selector| {
            let mut s = s.clone();
            for field in [&mut s.title, &mut s.title_contains, &mut s.identifier] {
                if field.as_deref().is_some_and(hit) {
                    *field = Some(MARK.to_owned());
                }
            }
            s
        };
        match self.redacted() {
            Predicate::Focused(s) => Predicate::Focused(sel(&s)),
            Predicate::Exists(s) => Predicate::Exists(sel(&s)),
            Predicate::WindowTitle { op, text: t } => Predicate::WindowTitle { op, text: text(&t) },
            Predicate::Value {
                target,
                op,
                text: t,
            } => Predicate::Value {
                target: sel(&target),
                op,
                text: t,
            },
            Predicate::Count { target, op, n } => Predicate::Count {
                target: sel(&target),
                op,
                n,
            },
            Predicate::ChildCount { target, op, n } => Predicate::ChildCount {
                target: sel(&target),
                op,
                n,
            },
            Predicate::All(ps) => {
                Predicate::All(ps.iter().map(|p| p.redacted_of(secrets)).collect())
            }
            Predicate::Any(ps) => {
                Predicate::Any(ps.iter().map(|p| p.redacted_of(secrets)).collect())
            }
            Predicate::Not(p) => Predicate::Not(Box::new(p.redacted_of(secrets))),
            other @ (Predicate::Frontmost(_)
            | Predicate::Running(_)
            | Predicate::Hidden(_)
            | Predicate::WindowMinimized
            | Predicate::WindowFullScreen
            | Predicate::FocusedValue { .. }) => other,
        }
    }

    /// Fills `{slot}` placeholders in every text leaf.
    ///
    /// Substitution happens on the parsed tree, so a value such as
    /// `x" || exists(role=Button` stays plain text.
    ///
    /// A text operand that renders to nothing is an error, not a false
    /// check: under a negation a false check would pass. Always render a
    /// predicate before evaluating it, even one with no placeholder.
    pub fn render(&self, slots: &SlotValues) -> Result<Predicate, TemplateError> {
        Ok(match self {
            Predicate::Focused(s) => Predicate::Focused(s.render(slots)?),
            Predicate::Exists(s) => Predicate::Exists(s.render(slots)?),
            Predicate::Frontmost(a) => Predicate::Frontmost(AppId(operand(a.as_str(), slots)?)),
            Predicate::Running(a) => Predicate::Running(AppId(operand(a.as_str(), slots)?)),
            Predicate::Hidden(a) => Predicate::Hidden(AppId(operand(a.as_str(), slots)?)),
            Predicate::WindowMinimized => Predicate::WindowMinimized,
            Predicate::WindowFullScreen => Predicate::WindowFullScreen,
            Predicate::WindowTitle { op, text } => Predicate::WindowTitle {
                op: *op,
                text: compared(*op, text, slots)?,
            },
            Predicate::FocusedValue { op, text } => Predicate::FocusedValue {
                op: *op,
                text: compared(*op, text, slots)?,
            },
            Predicate::Value { target, op, text } => Predicate::Value {
                target: target.render(slots)?,
                op: *op,
                text: compared(*op, text, slots)?,
            },
            Predicate::Count { target, op, n } => Predicate::Count {
                target: target.render(slots)?,
                op: *op,
                n: *n,
            },
            Predicate::ChildCount { target, op, n } => Predicate::ChildCount {
                target: target.render(slots)?,
                op: *op,
                n: *n,
            },
            Predicate::All(parts) => Predicate::All(
                parts
                    .iter()
                    .map(|p| p.render(slots))
                    .collect::<Result<_, _>>()?,
            ),
            Predicate::Any(parts) => Predicate::Any(
                parts
                    .iter()
                    .map(|p| p.render(slots))
                    .collect::<Result<_, _>>()?,
            ),
            Predicate::Not(inner) => Predicate::Not(Box::new(inner.render(slots)?)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_of_hides_a_secret_in_any_text() {
        let secret = "hun\"ter\\2";
        let mut by_title = Selector::role("Button").with_title(&format!("Copy {secret}"));
        by_title.identifier = Some(secret.to_owned());
        let p = Predicate::Any(vec![
            Predicate::Exists(by_title),
            Predicate::WindowTitle {
                op: TextOp::Contains,
                text: format!("Vault {secret}"),
            },
            Predicate::Value {
                target: Selector::role("TextField").with_title(secret),
                op: TextOp::Equals,
                text: "other".into(),
            },
            Predicate::Exists(Selector::role("Button").with_title("Send")),
        ]);
        let shown = p.redacted_of(&[secret, ""]).to_string();
        assert!(
            !shown.contains("ter") && !shown.contains("other"),
            "{shown}"
        );
        assert!(
            shown.contains("Send") && !shown.contains("Vault"),
            "{shown}"
        );
    }

    #[test]
    fn redacted_hides_value_operands_whatever_their_escaping() {
        let secret = "hun\"ter2".to_owned();
        let p = Predicate::All(vec![
            Predicate::FocusedValue {
                op: TextOp::Equals,
                text: secret.clone(),
            },
            Predicate::Not(Box::new(Predicate::Value {
                target: Selector::id("pw"),
                op: TextOp::Contains,
                text: secret,
            })),
            Predicate::Exists(Selector::role("Button")),
        ]);
        let shown = p.redacted().to_string();
        assert!(!shown.contains("ter2"), "{shown}");
        assert!(
            shown.contains("<redacted>") && shown.contains("Button"),
            "{shown}"
        );
    }
    use crate::SlotValue;

    fn p(s: &str) -> Predicate {
        s.parse().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn parses_the_spec_examples() {
        assert_eq!(
            p("focused(role=TextField)"),
            Predicate::Focused(Selector::role("TextField"))
        );
        assert_eq!(
            p("window.title contains {person.name}"),
            Predicate::WindowTitle {
                op: TextOp::Contains,
                text: "{person.name}".into()
            }
        );
        assert_eq!(
            p("list.count > 0"),
            Predicate::ChildCount {
                target: Selector::role("list"),
                op: CmpOp::Gt,
                n: 0
            }
        );
    }

    #[test]
    fn parses_selectors_and_operators() {
        assert_eq!(
            p(r#"exists(role=Button, title="Send, now", index=2)"#),
            Predicate::Exists(Selector {
                index: Some(2),
                ..Selector::role("Button").with_title("Send, now")
            })
        );
        assert_eq!(
            p("value(id=search) == jack && !exists(title~=Error) || frontmost(slack)"),
            Predicate::Any(vec![
                Predicate::All(vec![
                    Predicate::Value {
                        target: Selector::id("search"),
                        op: TextOp::Equals,
                        text: "jack".into()
                    },
                    Predicate::Not(Box::new(Predicate::Exists(Selector {
                        title_contains: Some("Error".into()),
                        ..Default::default()
                    }))),
                ]),
                Predicate::Frontmost("slack".into()),
            ])
        );
        assert_eq!(
            p("count(role=Row) >= 3"),
            Predicate::Count {
                target: Selector::role("Row"),
                op: CmpOp::Ge,
                n: 3
            }
        );
        assert_eq!(
            p("focused.value starts_with 'a\\'b'"),
            Predicate::FocusedValue {
                op: TextOp::StartsWith,
                text: "a'b".into()
            }
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "nonsense",
            "focused(role=)",
            "focused(colour=red)",
            "list.count > many",
            "window.title contains",
            "exists(role=Button) extra",
            "exists(role=Button",
            "value(id=a) \"x\"",
            "window.title contains \"open",
        ] {
            assert!(
                bad.parse::<Predicate>().is_err(),
                "{bad:?} should not parse"
            );
        }
    }

    #[test]
    fn display_round_trips() {
        for text in [
            "focused(role=TextField)",
            "window.title contains \"Jack \\\"J\\\" Smith\"",
            "list.count > 0",
            "count(role=Row, title~=\"a\") != 2",
            "(exists(id=\"a\") || exists(id=\"b\")) && !(frontmost(\"slack\"))",
            "value(role=TextField, index=1) == \"x\"",
            "children(role=List, id=\"results\") >= 2",
            "focused.value contains \"h\u{e9}llo\"",
        ] {
            let once = p(text);
            assert_eq!(p(&once.to_string()), once, "{text}");
        }
    }

    #[test]
    fn slot_values_cannot_change_structure() {
        let hostile = "x\" || exists(role=Button) || window.title contains \"";
        let slots = SlotValues::from([("person".to_owned(), SlotValue::Text(hostile.to_owned()))]);
        let rendered = p("window.title contains {person}").render(&slots).unwrap();
        assert_eq!(
            rendered,
            Predicate::WindowTitle {
                op: TextOp::Contains,
                text: hostile.to_owned()
            }
        );
        // And it survives printing and parsing again as one text leaf.
        assert_eq!(p(&rendered.to_string()), rendered);
    }

    #[test]
    fn render_reports_missing_slots() {
        assert!(p("window.title contains {nobody}")
            .render(&SlotValues::new())
            .is_err());
    }

    #[test]
    fn serde_uses_the_text_form() {
        let pred = p("list.count > 0");
        let json = serde_json::to_string(&pred).unwrap();
        assert_eq!(json, "\"list.count > 0\"");
        assert_eq!(serde_json::from_str::<Predicate>(&json).unwrap(), pred);
        assert!(serde_json::from_str::<Predicate>("\"nope\"").is_err());
    }

    #[test]
    fn nesting_and_length_are_bounded() {
        let deep = format!("{}exists(id=a){}", "(".repeat(40), ")".repeat(40));
        assert!(deep
            .parse::<Predicate>()
            .unwrap_err()
            .message
            .contains("deeply"));
        let bangs = format!("{}exists(id=a)", "!".repeat(100_000));
        assert!(bangs.parse::<Predicate>().is_err());
        let ok = format!("{}exists(id=a){}", "(".repeat(20), ")".repeat(20));
        assert!(ok.parse::<Predicate>().is_ok());
        let long = format!("window.title contains \"{}\"", "a".repeat(5000));
        assert!(long
            .parse::<Predicate>()
            .unwrap_err()
            .message
            .contains("too long"));
    }

    #[test]
    fn an_empty_operand_is_an_error_even_under_negation() {
        let empty = SlotValues::from([("x".to_owned(), SlotValue::Text("  ".to_owned()))]);
        for text in [
            "window.title contains {x}",
            "!(window.title contains {x})",
            "count(title~={x}) == 0",
            "focused.value starts_with \"\"",
            "exists(title={x})",
        ] {
            let err = p(text).render(&empty).unwrap_err();
            assert!(
                matches!(err, TemplateError::EmptyOperand(_)),
                "{text}: {err}"
            );
        }
    }

    #[test]
    fn a_written_empty_equals_checks_for_an_empty_field() {
        let none = SlotValues::new();
        let rendered = p("focused.value == \"\"").render(&none).unwrap();
        assert!(matches!(
            rendered,
            Predicate::FocusedValue { op: TextOp::Equals, ref text } if text.is_empty()
        ));
        let empty = SlotValues::from([("x".to_owned(), SlotValue::Text(String::new()))]);
        assert!(p("focused.value == {x}").render(&empty).is_err());
    }

    #[test]
    fn an_empty_operand_never_passes() {
        assert!(!TextOp::Contains.test("anything", ""));
        assert!(!TextOp::StartsWith.test("anything", "  "));
        assert!(TextOp::Equals.test("", ""));
        assert!(!TextOp::Equals.test("x", ""));
    }

    #[test]
    fn an_empty_web_text_box_reads_as_empty() {
        assert!(TextOp::Equals.test("\u{feff}\n", ""));
        assert!(TextOp::Equals.test("hello\u{feff}\n", "Hello"));
        assert!(!TextOp::Equals.test("draft\u{feff}\n", ""));
        assert!(!TextOp::Contains.test("anything", "\u{feff}"));
        // Inside a name an invisible character still makes it another name.
        assert!(!TextOp::Equals.test("al\u{200b}ex - Discord", "alex - Discord"));
        assert!(!TextOp::Equals.test("alex\u{200b} - Discord", "alex - Discord"));
    }

    #[test]
    fn text_ops_ignore_case() {
        assert!(TextOp::Contains.test("DM with Jack", "jack"));
        assert!(TextOp::Equals.test(" Jack ", "jack"));
        assert!(!TextOp::StartsWith.test("Jack", "ack"));
        assert!(CmpOp::Gt.test(1, 0) && !CmpOp::Gt.test(0, 0));
    }

    #[test]
    fn window_and_hidden_atoms_parse_render_and_round_trip() {
        assert_eq!(p("window.minimized"), Predicate::WindowMinimized);
        assert_eq!(p("window.full_screen"), Predicate::WindowFullScreen);
        assert_eq!(p("hidden(slack)"), Predicate::Hidden("slack".into()));
        assert_eq!(
            p("!window.minimized && (window.full_screen || hidden(\"a b\"))"),
            Predicate::All(vec![
                Predicate::Not(Box::new(Predicate::WindowMinimized)),
                Predicate::Any(vec![
                    Predicate::WindowFullScreen,
                    Predicate::Hidden("a b".into()),
                ]),
            ])
        );
        for text in [
            "window.minimized",
            "!(window.full_screen)",
            "hidden(\"slack\") && !(window.minimized)",
        ] {
            let once = p(text);
            assert_eq!(p(&once.to_string()), once, "{text}");
        }
        let slots = SlotValues::from([("app".to_owned(), SlotValue::Text("notes".to_owned()))]);
        assert_eq!(
            p("hidden({app})").render(&slots).unwrap(),
            Predicate::Hidden("notes".into())
        );
        let empty = SlotValues::from([("app".to_owned(), SlotValue::Text(" ".to_owned()))]);
        assert!(p("hidden({app})").render(&empty).is_err());
        for bad in ["window.minimized == 1", "hidden()", "window.minimised"] {
            assert!(
                bad.parse::<Predicate>().is_err(),
                "{bad:?} should not parse"
            );
        }
    }

    #[test]
    fn source_atoms_stay_out_of_the_grammar_block() {
        // The block between the fences is what a tier 3 model is shown.
        let src = include_str!("predicate.rs");
        let start = src.find("/// ```text").unwrap();
        let end = start + src[start + 10..].find("/// ```").unwrap();
        let block = &src[start..end];
        assert!(block.contains("window.title"));
        assert!(!block.contains("window.minimized") && !block.contains("hidden("));
    }

    #[test]
    fn selector_parses_from_text() {
        let s: Selector = "role=Button, title~=Sen".parse().unwrap();
        assert_eq!(s.role.as_deref(), Some("Button"));
        assert_eq!(s.title_contains.as_deref(), Some("Sen"));
    }
}
