//! The predicate evaluator: pure functions from a [`Predicate`] and an
//! [`AxTree`] to a verdict, with no I/O and no model.

use crate::record::{hide_unsafe_identifiers, identifier_is_safe_to_record, ShownTexts};
use reflex_types::{AppId, AxNode, AxSource, AxTree, Predicate, Selector, WindowFlags};

/// Longest piece of on-screen text quoted in an [`explain`] message, in
/// characters. Longer text is cut and ends with `...`.
const MAX_QUOTE: usize = 80;

/// Evaluates `predicate` on `tree`. Pure: no I/O, no clock, no model.
///
/// Rules per variant:
///
/// - `Focused(sel)`: the tree's focused node ([`AxNode::focused_node`])
///   matches the selector. When the selector has an `index`, the focused node
///   must be that indexed match.
/// - `Exists(sel)`: [`AxNode::find`] returns a node (the index is honoured).
/// - `Frontmost(app)`: the tree is marked frontmost and its app equals `app`,
///   ignoring case.
/// - `WindowTitle`: the window title, or empty text when there is none,
///   compares true.
/// - `FocusedValue`: the focused node's value compares true. False when
///   nothing has focus or the focused node is secure.
/// - `Value`: the value of the addressed node compares true. False when the
///   node is missing or secure: a secure value is never read.
///
/// Two-valued, so a secure value's `false` turns into `true` under `!`.
/// Anything that decides (a check, a skip, a goal) must use [`judge`] or
/// [`proven`], where such a value is unknown.
/// - `Count`: the number of nodes matching the selector, index ignored.
/// - `ChildCount`: the number of children of the addressed node. **False
///   when the node is missing, whatever the comparison**: a missing element
///   satisfies nothing, so `list.count > 0` and `list.count == 0` are both
///   false when there is no list.
/// - `All` is true when every part is (an empty `All` is true), `Any` when
///   one part is (an empty `Any` is false), `Not` negates.
/// - `running(app)`: true for the tree's own app only.
/// - `hidden(..)`, `window.minimized`, `window.full_screen`: **false**. A
///   tree cannot tell; only the source can ([`judge_knowing`] with
///   [`RunningFacts::ask_about`]).
///
/// A node with no value compares as empty text. Text comparisons follow
/// [`reflex_types::TextOp::test`], so an empty right side never satisfies
/// `contains` or `starts_with`. Render a predicate
/// ([`Predicate::render`]) before evaluating it.
pub fn eval(predicate: &Predicate, tree: &AxTree) -> bool {
    match predicate {
        Predicate::Focused(sel) => focused_matches(sel, tree),
        Predicate::Exists(sel) => tree.root.find(sel).is_some(),
        Predicate::Frontmost(app) => {
            tree.frontmost && tree.app.as_str().eq_ignore_ascii_case(app.as_str())
        }
        Predicate::WindowTitle { op, text } => {
            op.test(tree.window_title.as_deref().unwrap_or(""), text)
        }
        Predicate::FocusedValue { op, text } => match tree.root.focused_node() {
            Some(node) => readable_value(node).is_some_and(|v| op.test(v, text)),
            None => false,
        },
        Predicate::Value { target, op, text } => match tree.root.find(target) {
            Some(node) => readable_value(node).is_some_and(|v| op.test(v, text)),
            None => false,
        },
        Predicate::Count { target, op, n } => op.test(tree.root.find_all(target).len(), *n),
        Predicate::ChildCount { target, op, n } => match tree.root.find(target) {
            Some(node) => op.test(node.children.len(), *n),
            None => false,
        },
        // A tree says only that its own app runs.
        Predicate::Running(app) => same_app(tree, app),
        // Answered by the source only (see `judge_knowing`).
        Predicate::Hidden(_) | Predicate::WindowMinimized | Predicate::WindowFullScreen => false,
        Predicate::All(parts) => parts.iter().all(|p| eval(p, tree)),
        Predicate::Any(parts) => parts.iter().any(|p| eval(p, tree)),
        Predicate::Not(inner) => !eval(inner, tree),
    }
}

/// True when `app` names the app `tree` was read from (case ignored).
fn same_app(tree: &AxTree, app: &AppId) -> bool {
    tree.app.as_str().eq_ignore_ascii_case(app.as_str())
}

/// What a source answered outside any tree, for the atoms a tree cannot
/// prove: which apps run ([`AxSource::running`]), which are hidden
/// ([`AxSource::hidden`]), and the flags of one app's front window
/// ([`AxSource::window_flags`]). An app with no answer, or whose answer was
/// an error, is unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningFacts {
    answers: Vec<(AppId, bool)>,
    hidden: Vec<(AppId, bool)>,
    /// The app asked about and its front window: `None` inside when it
    /// has no window.
    window: Option<(AppId, Option<WindowFlags>)>,
}

/// Each app named by `pick` in `predicate`, once, case ignored.
fn named<'p>(
    predicate: &'p Predicate,
    pick: fn(&Predicate) -> Option<&AppId>,
    out: &mut Vec<&'p AppId>,
) {
    match predicate {
        Predicate::All(ps) | Predicate::Any(ps) => ps.iter().for_each(|p| named(p, pick, out)),
        Predicate::Not(inner) => named(inner, pick, out),
        p => {
            if let Some(app) = pick(p) {
                if !out
                    .iter()
                    .any(|a| a.as_str().eq_ignore_ascii_case(app.as_str()))
                {
                    out.push(app);
                }
            }
        }
    }
}

/// True when `predicate` has a `window.minimized` or `window.full_screen`.
fn mentions_window(predicate: &Predicate) -> bool {
    match predicate {
        Predicate::WindowMinimized | Predicate::WindowFullScreen => true,
        Predicate::All(ps) | Predicate::Any(ps) => ps.iter().any(mentions_window),
        Predicate::Not(inner) => mentions_window(inner),
        _ => false,
    }
}

fn find(list: &[(AppId, bool)], app: &AppId) -> Option<bool> {
    list.iter()
        .find(|(a, _)| a.as_str().eq_ignore_ascii_case(app.as_str()))
        .map(|(_, b)| *b)
}

fn put(list: &mut Vec<(AppId, bool)>, app: AppId, value: bool) {
    list.retain(|(a, _)| !a.as_str().eq_ignore_ascii_case(app.as_str()));
    list.push((app, value));
}

impl RunningFacts {
    /// Asks `source` once for every app a `running(..)` or `hidden(..)` in
    /// `predicate` names (each app once, case ignored). Reads the process
    /// list and the apps' own flags only; no tree. Empty when the
    /// predicate names no app that way. Window flags are not asked: they
    /// need the checked app ([`RunningFacts::ask_about`]).
    pub fn ask<S: AxSource + ?Sized>(predicate: &Predicate, source: &S) -> RunningFacts {
        let mut running = Vec::new();
        named(
            predicate,
            |p| match p {
                Predicate::Running(a) => Some(a),
                _ => None,
            },
            &mut running,
        );
        let mut hidden = Vec::new();
        named(
            predicate,
            |p| match p {
                Predicate::Hidden(a) => Some(a),
                _ => None,
            },
            &mut hidden,
        );
        RunningFacts {
            answers: running
                .into_iter()
                .filter_map(|app| source.running(app).ok().map(|b| (app.clone(), b)))
                .collect(),
            hidden: hidden
                .into_iter()
                .filter_map(|app| source.hidden(app).ok().map(|b| (app.clone(), b)))
                .collect(),
            window: None,
        }
    }

    /// [`RunningFacts::ask`], and when `predicate` has `window.minimized`
    /// or `window.full_screen`, the flags of `app`'s front window, read
    /// once. `app` is the app the predicate is checked for.
    pub fn ask_about<S: AxSource + ?Sized>(
        app: &AppId,
        predicate: &Predicate,
        source: &S,
    ) -> RunningFacts {
        let mut facts = RunningFacts::ask(predicate, source);
        if mentions_window(predicate) {
            if let Ok(flags) = source.window_flags(app) {
                facts.set_window(app.clone(), flags);
            }
        }
        facts
    }

    /// Records whether `app` runs, replacing an earlier answer.
    pub fn insert(&mut self, app: AppId, running: bool) {
        put(&mut self.answers, app, running);
    }

    /// Whether `app` runs, `None` when unknown.
    pub fn get(&self, app: &AppId) -> Option<bool> {
        find(&self.answers, app)
    }

    /// Records whether `app` is hidden, replacing an earlier answer.
    pub fn insert_hidden(&mut self, app: AppId, hidden: bool) {
        put(&mut self.hidden, app, hidden);
    }

    /// Whether `app` is hidden, `None` when unknown.
    pub fn hidden(&self, app: &AppId) -> Option<bool> {
        find(&self.hidden, app)
    }

    /// Records the front window of `app` (`None`: it has no window),
    /// replacing the window recorded before, of any app.
    pub fn set_window(&mut self, app: AppId, flags: Option<WindowFlags>) {
        self.window = Some((app, flags));
    }

    /// The front window of `app` as recorded: `None` when unknown,
    /// `Some(None)` when the app has no window.
    pub fn window(&self, app: &AppId) -> Option<Option<WindowFlags>> {
        self.window
            .as_ref()
            .filter(|(a, _)| a.as_str().eq_ignore_ascii_case(app.as_str()))
            .map(|(_, w)| *w)
    }
}

/// No answers: every `running(..)` but the tree's own app is unknown.
pub(crate) static NO_RUNNING: RunningFacts = RunningFacts {
    answers: Vec::new(),
    hidden: Vec::new(),
    window: None,
};

/// The verdict of a predicate on a tree that may be partial.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Truth {
    /// Holds, whatever was cut away.
    True,
    /// Does not hold, whatever was cut away.
    False,
    /// Cannot be told from what was read.
    Unknown,
}

impl Truth {
    pub(crate) fn of(b: bool) -> Truth {
        if b {
            Truth::True
        } else {
            Truth::False
        }
    }
}

impl std::ops::Not for Truth {
    type Output = Truth;

    /// `True` and `False` swapped; `Unknown` kept.
    fn not(self) -> Truth {
        match self {
            Truth::True => Truth::False,
            Truth::False => Truth::True,
            Truth::Unknown => Truth::Unknown,
        }
    }
}

/// What was read about the app outside its tree of nodes. A full snapshot
/// that is partial cannot tell a failed read of these from an absent value,
/// so it knows none of them; a complete snapshot, and the targeted reads of
/// [`crate::MacAx::quick_eval`] (which fail instead of guessing), know all.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts<'a> {
    /// The frontmost process was read: `frontmost == false` is a fact.
    pub frontmost_read: bool,
    /// The window title was read: `window_title == None` means no window.
    pub title_read: bool,
    /// The focused element was read and, when there is one, is in the tree:
    /// no focused node means nothing has focus.
    pub focus_read: bool,
    /// Answers to `running(..)` and `hidden(..)`, read from the source.
    pub running: &'a RunningFacts,
    /// The checked app's front window, read from the source: `None` when
    /// not read, `Some(None)` when it has no window.
    pub window: Option<Option<WindowFlags>>,
}

impl Facts<'static> {
    /// What a tree alone says: everything when it is complete, nothing when
    /// it is partial; no answer about running apps.
    pub fn of(tree: &AxTree) -> Facts<'static> {
        let all = !tree.partial;
        Facts {
            frontmost_read: all,
            title_read: all,
            focus_read: all,
            running: &NO_RUNNING,
            window: None,
        }
    }
}

/// The three-valued verdict of `predicate` on `tree`, the one rule both
/// directions come from: a checker passes on [`Truth::True`] only, and
/// [`Truth::False`] means "certainly not yet".
///
/// `focused.value` and `value(..)` on a secure node are unknown on every
/// tree, complete or partial: its value is never read, so no check can
/// pass or fail on it (a negation included). A node is secure when it was
/// read as one, or when the read that would tell failed.
///
/// Otherwise, on a complete tree it is [`eval`]. On a partial tree
/// ([`AxTree::partial`]) only what was read decides:
///
/// - `exists(..)`: true when a match is present, unknown otherwise;
/// - `focused(..)`: decided when the focused element is present (focus is
///   unique), unknown when it is not; with an index, false when the
///   focused element does not match at all, unknown otherwise (the index
///   could shift). A mismatch on a node with a cut at its own path (some of
///   its attributes may be unread) is unknown;
/// - `focused.value`, `value(..)`: decided when the node is present and its
///   value was read (`Some`, `Some("")` meaning read and empty); a node
///   absent, or whose read failed (`None`), unknown;
/// - `window.title`: decided when read, unknown when absent;
/// - `frontmost`: true when the tree says so, unknown when it says no (a
///   failed read also says no); false for another app;
/// - `count(..)`, `children(..)`: the present matches (children) are a lower
///   bound on the real count, so `> n`, `>= n` and `!= n` can become true
///   and `< n`, `<= n` and `== n` can become false; otherwise unknown;
/// - `!` swaps true and false and keeps unknown; `&&` is false when any part
///   is false, true when all are true, else unknown; `||` dually (Kleene).
///
/// `value(..)` and `children(..)` look at the first match present; when an
/// earlier match was cut away the full tree's first match is a different
/// node. A selector that names one element (an identifier) avoids that.
pub fn judge(predicate: &Predicate, tree: &AxTree) -> Truth {
    judge_with(predicate, tree, Facts::of(tree))
}

/// True when `tree` proves `predicate`: [`judge`] gives [`Truth::True`].
pub fn proven(predicate: &Predicate, tree: &AxTree) -> bool {
    judge(predicate, tree) == Truth::True
}

/// [`judge`], with the atoms a tree cannot prove answered from `running`
/// (see [`RunningFacts::ask_about`]):
///
/// - `running(app)`: as the source answered; with no answer, true when it
///   is the tree's own app and unknown otherwise;
/// - `hidden(app)`: as the source answered; unknown with no answer;
/// - `window.minimized`, `window.full_screen`: the flag of the front window
///   of the tree's app as the source read it; false when the app has no
///   window; unknown when the flag, or the window, was not read.
pub fn judge_knowing(predicate: &Predicate, tree: &AxTree, running: &RunningFacts) -> Truth {
    judge_with(
        predicate,
        tree,
        Facts {
            running,
            window: running.window(&tree.app),
            ..Facts::of(tree)
        },
    )
}

/// True when [`judge_knowing`] gives [`Truth::True`].
pub fn proven_knowing(predicate: &Predicate, tree: &AxTree, running: &RunningFacts) -> bool {
    judge_knowing(predicate, tree, running) == Truth::True
}

/// [`judge`] with what is known outside the node tree given explicitly.
pub(crate) fn judge_with(predicate: &Predicate, tree: &AxTree, facts: Facts) -> Truth {
    use Truth::Unknown;
    match predicate {
        Predicate::Not(inner) => return !judge_with(inner, tree, facts),
        Predicate::All(parts) => {
            let mut all = Truth::True;
            for p in parts {
                match judge_with(p, tree, facts) {
                    Truth::False => return Truth::False,
                    Unknown => all = Unknown,
                    Truth::True => {}
                }
            }
            return all;
        }
        Predicate::Any(parts) => {
            let mut any = Truth::False;
            for p in parts {
                match judge_with(p, tree, facts) {
                    Truth::True => return Truth::True,
                    Unknown => any = Unknown,
                    Truth::False => {}
                }
            }
            return any;
        }
        _ => {}
    }
    // A secure node's value is withheld (never read), on any tree and
    // whether the node is known secure or only may be: nothing about the
    // value follows, in either direction.
    let valued = match predicate {
        Predicate::FocusedValue { .. } => tree.root.focused_node(),
        Predicate::Value { target, .. } => tree.root.find(target),
        _ => None,
    };
    if valued.is_some_and(|n| n.secure) {
        return Unknown;
    }
    // Read from the process list, never from a tree: a tree says only
    // that its own app ran when it was read.
    if let Predicate::Running(app) = predicate {
        return match facts.running.get(app) {
            Some(b) => Truth::of(b),
            None if same_app(tree, app) => Truth::True,
            None => Unknown,
        };
    }
    // Read from the source only. A failed read is unknown, never absent.
    let flag = |pick: fn(&WindowFlags) -> Option<bool>| match facts.window {
        Some(Some(w)) => pick(&w).map_or(Unknown, Truth::of),
        // No window: none is minimized or in full screen.
        Some(None) => Truth::False,
        None => Unknown,
    };
    match predicate {
        Predicate::Hidden(app) => return facts.running.hidden(app).map_or(Unknown, Truth::of),
        Predicate::WindowMinimized => return flag(|w| w.minimized),
        Predicate::WindowFullScreen => return flag(|w| w.full_screen),
        _ => {}
    }
    if !tree.partial {
        return Truth::of(eval(predicate, tree));
    }
    // A read value, compared; not read is unknown.
    let compare = |node: &AxNode, op: &reflex_types::TextOp, text: &str| {
        node.value
            .as_deref()
            .map_or(Unknown, |v| Truth::of(op.test(v, text)))
    };
    match predicate {
        Predicate::Exists(sel) => {
            if tree.root.find(sel).is_some() {
                Truth::True
            } else {
                Unknown
            }
        }
        // A match is read evidence; a mismatch on a node whose own read
        // failed in part (a title, a role) may come from the missing data.
        Predicate::Focused(sel) => match tree.root.focused_node() {
            Some(node) if sel.matches(node) && sel.index.is_none() => Truth::True,
            Some(node) if !sel.matches(node) && !cut_at(tree, node) => Truth::False,
            Some(_) => Unknown,
            None if facts.focus_read => Truth::False,
            None => Unknown,
        },
        Predicate::FocusedValue { op, text } => match tree.root.focused_node() {
            Some(node) => compare(node, op, text),
            None if facts.focus_read => Truth::False,
            None => Unknown,
        },
        Predicate::Value { target, op, text } => match tree.root.find(target) {
            Some(node) => compare(node, op, text),
            None => Unknown,
        },
        Predicate::WindowTitle { op, text } => match &tree.window_title {
            Some(title) => Truth::of(op.test(title, text)),
            None if facts.title_read => Truth::of(op.test("", text)),
            None => Unknown,
        },
        Predicate::Frontmost(app) => {
            if !tree.app.as_str().eq_ignore_ascii_case(app.as_str()) {
                Truth::False
            } else if tree.frontmost {
                Truth::True
            } else if facts.frontmost_read {
                Truth::False
            } else {
                Unknown
            }
        }
        Predicate::Count { target, op, n } => at_least(tree.root.find_all(target).len(), *op, *n),
        Predicate::ChildCount { target, op, n } => match tree.root.find(target) {
            Some(node) => at_least(node.children.len(), *op, *n),
            None => Unknown,
        },
        // Handled above.
        Predicate::Not(_)
        | Predicate::All(_)
        | Predicate::Any(_)
        | Predicate::Running(_)
        | Predicate::Hidden(_)
        | Predicate::WindowMinimized
        | Predicate::WindowFullScreen => Unknown,
    }
}

/// True when `node` (a node of `tree`) may have lost some of its own
/// attributes: a cut at its own path ([`AxTree::cuts`]), or a partial tree
/// that records no cut paths. The walk puts a cut at every node whose role,
/// subrole, title, value or other attribute could not be read.
fn cut_at(tree: &AxTree, node: &AxNode) -> bool {
    fn path_to(n: &AxNode, target: &AxNode, path: &mut Vec<usize>) -> bool {
        if std::ptr::eq(n, target) {
            return true;
        }
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            if path_to(c, target, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    if !tree.partial {
        return false;
    }
    if tree.cuts.is_empty() {
        return true;
    }
    let mut path = Vec::new();
    // A node not found in the tree is treated as cut.
    !path_to(&tree.root, node, &mut path) || tree.cuts.contains(&path)
}

/// A comparison whose left side is only known to be at least `k`.
fn at_least(k: usize, op: reflex_types::CmpOp, n: usize) -> Truth {
    use reflex_types::CmpOp;
    match op {
        CmpOp::Gt if k > n => Truth::True,
        CmpOp::Ge if k >= n => Truth::True,
        CmpOp::Ne if k > n => Truth::True,
        CmpOp::Lt if k >= n => Truth::False,
        CmpOp::Le | CmpOp::Eq if k > n => Truth::False,
        _ => Truth::Unknown,
    }
}

/// The value a predicate may compare: `None` for a secure node, whatever it
/// holds, and the empty text for a node with no value.
fn readable_value(node: &AxNode) -> Option<&str> {
    if node.secure {
        None
    } else {
        Some(node.value.as_deref().unwrap_or(""))
    }
}

fn focused_matches(sel: &Selector, tree: &AxTree) -> bool {
    let Some(focused) = tree.root.focused_node() else {
        return false;
    };
    if sel.index.is_some() {
        // The focused node must be the very node the indexed selector
        // addresses, not merely another match.
        tree.root
            .find(sel)
            .is_some_and(|target| std::ptr::eq(target, focused))
    } else {
        sel.matches(focused)
    }
}

/// A short account of a predicate's verdict on `tree`: what was expected and
/// what was seen, for failure reports.
///
/// When the predicate is false the text says why; when it is true the text
/// says so. For `All` only the failing parts are described, for `Any` every
/// part is. Long on-screen text is shortened.
///
/// Nothing secret is written:
/// - the value of a secure node never appears, even if a source failed to
///   scrub it;
/// - the text a value comparison expects (`value(...) == x`,
///   `focused.value == x`) never appears either, whatever the element is in
///   this tree: the operand may be a typed password, and the element may be
///   missing or have lost focus by the time the check fails. The printed form
///   is [`Predicate::redacted`].
///
/// The verdict itself is always computed on the original predicate.
pub fn explain(predicate: &Predicate, tree: &AxTree) -> String {
    explain_redacting(predicate, tree, &[])
}

/// [`explain`], and in addition every text that contains one of `secrets`
/// is replaced by `<redacted>`: in the printed predicate (see
/// [`Predicate::redacted_of`]) and in text read from the screen (a window
/// title, a title, a non-secure value). Use it when the step typed a secret,
/// which may have landed in an ordinary field.
pub fn explain_redacting(predicate: &Predicate, tree: &AxTree, secrets: &[&str]) -> String {
    let texts = ShownTexts::of(tree);
    let shown = hide_unsafe_identifiers(&predicate.redacted_of(secrets), &texts);
    let x = Explainer {
        tree,
        secrets,
        shown: texts,
    };
    if eval(predicate, tree) {
        return format!("{shown}: holds");
    }
    x.why_false(predicate, &shown)
}

/// Placeholder for hidden text.
const REDACTED: &str = "<redacted>";

struct Explainer<'a> {
    tree: &'a AxTree,
    secrets: &'a [&'a str],
    /// The tree's texts, to keep identifiers built from them out.
    shown: ShownTexts,
}

impl Explainer<'_> {
    /// On-screen text, quoted, with any secret hidden.
    fn screen(&self, text: &str) -> String {
        if self
            .secrets
            .iter()
            .any(|s| !s.is_empty() && text.contains(s))
        {
            REDACTED.to_owned()
        } else {
            quote(text)
        }
    }

    /// Role, identifier and title of a node. Never its value, and the
    /// identifier only when [`identifier_is_safe_to_record`] allows it.
    fn describe(&self, node: &AxNode) -> String {
        let mut out = node.role.clone();
        if let Some(id) = &node.identifier {
            if identifier_is_safe_to_record(id, &self.shown) {
                out.push_str(&format!(" id={}", self.screen(id)));
            }
        }
        if let Some(title) = &node.title {
            out.push_str(&format!(" title={}", self.screen(title)));
        }
        if node.secure {
            out.push_str(" (secure)");
        }
        out
    }

    /// Why `orig` is false. `shown` is the same predicate redacted for
    /// printing: lookups use `orig`, text uses `shown`.
    fn why_false(&self, orig: &Predicate, shown: &Predicate) -> String {
        let tree = self.tree;
        match (orig, shown) {
            (Predicate::Focused(_), Predicate::Focused(sel)) => {
                let seen = match tree.root.focused_node() {
                    Some(node) => format!("focus is on {}", self.describe(node)),
                    None => "nothing has focus".to_owned(),
                };
                format!("expected focus on ({sel}), but {seen}")
            }
            (Predicate::Exists(target), Predicate::Exists(sel)) => {
                let all = tree.root.find_all(target).len();
                match target.index {
                    Some(i) if all > 0 => {
                        format!("expected a match at index {i} for ({sel}), but only {all} match")
                    }
                    _ => format!("expected an element matching ({sel}), but none matches"),
                }
            }
            (Predicate::Frontmost(app), _) => {
                if !tree.app.as_str().eq_ignore_ascii_case(app.as_str()) {
                    format!(
                        "expected {app} to be frontmost, but the tree belongs to {}",
                        tree.app
                    )
                } else {
                    format!("expected {app} to be frontmost, but it is not")
                }
            }
            (Predicate::Running(app), _) => format!(
                "expected {app} to be running, but a tree of {} cannot tell (only the process \
                 list can)",
                tree.app
            ),
            (Predicate::Hidden(app), _) => format!(
                "expected {app} to be hidden, but a tree of {} cannot tell (only the app's own \
                 flag can)",
                tree.app
            ),
            (Predicate::WindowMinimized | Predicate::WindowFullScreen, _) => format!(
                "expected the front window of {} to be {}, but a tree cannot tell (only the \
                 window's own flag can)",
                tree.app,
                if *orig == Predicate::WindowMinimized {
                    "minimized"
                } else {
                    "in full screen"
                }
            ),
            (Predicate::WindowTitle { .. }, Predicate::WindowTitle { op, text }) => {
                let expected = format!(
                    "expected window title {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match &tree.window_title {
                    Some(title) => format!("{expected}, but it is {}", self.screen(title)),
                    None => format!("{expected}, but there is no window title"),
                }
            }
            (Predicate::FocusedValue { .. }, Predicate::FocusedValue { op, text }) => {
                let expected = format!(
                    "expected the focused value {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match tree.root.focused_node() {
                    None => format!("{expected}, but nothing has focus"),
                    Some(node) if node.secure => format!(
                        "{expected}, but the focused element {} is secure and its value is never read",
                        self.describe(node)
                    ),
                    Some(node) => format!(
                        "{expected}, but {} has value {}",
                        self.describe(node),
                        self.screen(node.value.as_deref().unwrap_or(""))
                    ),
                }
            }
            (
                Predicate::Value { target, .. },
                Predicate::Value {
                    target: sel,
                    op,
                    text,
                },
            ) => {
                let expected = format!(
                    "expected the value of ({sel}) {} {}",
                    op_word(*op),
                    shown_text(text)
                );
                match tree.root.find(target) {
                    None => format!("{expected}, but no element matches"),
                    Some(node) if node.secure => format!(
                        "{expected}, but {} is secure and its value is never read",
                        self.describe(node)
                    ),
                    Some(node) => format!(
                        "{expected}, but it is {}",
                        self.screen(node.value.as_deref().unwrap_or(""))
                    ),
                }
            }
            (Predicate::Count { target, .. }, Predicate::Count { target: sel, op, n }) => format!(
                "expected the number of elements matching ({sel}) {} {n}, but it is {}",
                cmp_word(*op),
                tree.root.find_all(target).len()
            ),
            (
                Predicate::ChildCount { target, .. },
                Predicate::ChildCount { target: sel, op, n },
            ) => {
                let expected = format!("expected the child count of ({sel}) {} {n}", cmp_word(*op));
                match tree.root.find(target) {
                    None => format!(
                        "{expected}, but no element matches (a missing element satisfies nothing)"
                    ),
                    Some(node) => format!("{expected}, but it is {}", node.children.len()),
                }
            }
            (Predicate::All(parts), Predicate::All(shown_parts)) => {
                let failing: Vec<String> = parts
                    .iter()
                    .zip(shown_parts)
                    .filter(|(p, _)| !eval(p, tree))
                    .map(|(p, s)| self.why_false(p, s))
                    .collect();
                format!("not all of: {}", failing.join("; "))
            }
            (Predicate::Any(parts), _) if parts.is_empty() => {
                "an empty 'any' is never true".to_owned()
            }
            (Predicate::Any(parts), Predicate::Any(shown_parts)) => {
                let all: Vec<String> = parts
                    .iter()
                    .zip(shown_parts)
                    .map(|(p, s)| self.why_false(p, s))
                    .collect();
                format!("none of: {}", all.join("; "))
            }
            (Predicate::Not(_), Predicate::Not(inner)) => {
                format!("expected not ({inner}), but it holds")
            }
            // `redacted_of` keeps the shape, so the arms above cover every
            // pair; this only guards against a future change there.
            (_, shown) => format!("{shown} is false"),
        }
    }
}

/// An operand from the printed predicate: the marker as it is, other text
/// quoted.
fn shown_text(text: &str) -> String {
    if text == REDACTED {
        REDACTED.to_owned()
    } else {
        quote(text)
    }
}

fn quote(text: &str) -> String {
    if text.chars().count() > MAX_QUOTE {
        let cut: String = text.chars().take(MAX_QUOTE).collect();
        format!("{:?}", format!("{cut}..."))
    } else {
        format!("{text:?}")
    }
}

fn op_word(op: reflex_types::TextOp) -> &'static str {
    match op {
        reflex_types::TextOp::Contains => "contains",
        reflex_types::TextOp::Equals => "==",
        reflex_types::TextOp::StartsWith => "starts_with",
    }
}

fn cmp_word(op: reflex_types::CmpOp) -> &'static str {
    use reflex_types::CmpOp;
    match op {
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
    }
}
