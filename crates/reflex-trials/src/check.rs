//! `check`: one read-only verdict on one app, for `reflex-bench compare
//! run --check-cmd`.
//!
//! It reads the app's accessibility tree once ([`AxSource::snapshot`]),
//! asks the source the few facts a tree cannot hold (`running(..)`,
//! `hidden(..)`, window flags; [`RunningFacts::ask_about`]) and judges the
//! predicate with `reflex-ax`'s [`judge_knowing`]. The predicate is parsed
//! by `reflex-types`' [`Predicate`] parser, the same one `reflex-bench`
//! validates its task file with. Nothing here posts input, launches an app
//! or brings a window forward, and a secure field's value is never read by
//! the source; a predicate on one is unknown.
//!
//! Reading a whole tree is slow for big apps (Notes did not fit in 20,000
//! nodes and 10 s), so a check answers in steps and stops at the first one
//! that decides:
//!
//! 1. on macOS, a targeted read (`MacAx::quick_eval`) for the predicates it
//!    supports: it stops once every named element is found (`cli.rs`);
//! 2. the snapshot judged as a whole;
//! 3. when that is unknown, the snapshot judged on the front window only
//!    ([`front_window_view`]): the app element, its windows as single
//!    nodes, and the front window's subtree. The menu bar and other
//!    windows' contents are left out of the question, so a cut there no
//!    longer makes the answer unknown. A predicate on an element outside
//!    the front window is then judged as if it were absent.
//!
//! Exit status, as the bench expects: 0 when the predicate holds, 1 when it
//! does not, 3 when it cannot be told from what was read (a partial tree;
//! the bench records it as unknown and polls again), 2 on an error (bad
//! predicate, app not running, no permission, a failed read).

use reflex_ax::{judge_knowing, RunningFacts, Truth};
use reflex_types::{AppId, AxError, AxSource, AxTree, Predicate};
use std::time::Duration;

/// Most elements one check reads. Notes needs this many: under the default
/// limit of 3000 its editor is never reached (see the crate README; a whole
/// Notes tree was 4430 nodes).
pub const MAX_NODES: usize = 20_000;

/// Longest time one check's read may walk. Below `reflex-bench`'s 15 s
/// check timeout, above the 3.4 s p50 of a whole Notes tree.
pub const SNAPSHOT_BUDGET: Duration = Duration::from_secs(10);

/// The verdict of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The predicate holds.
    Holds,
    /// The predicate does not hold.
    DoesNotHold,
    /// The tree read was partial and what was left out could decide it.
    Unknown,
}

impl Verdict {
    /// The exit status the bench reads: 0 holds, 1 does not, 3 unknown.
    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Holds => 0,
            Verdict::DoesNotHold => 1,
            Verdict::Unknown => UNKNOWN_EXIT,
        }
    }

    fn of(t: Truth) -> Verdict {
        match t {
            Truth::True => Verdict::Holds,
            Truth::False => Verdict::DoesNotHold,
            Truth::Unknown => Verdict::Unknown,
        }
    }

    /// One word for the terminal. Holds no on-screen text.
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Holds => "holds",
            Verdict::DoesNotHold => "does not hold",
            Verdict::Unknown => "unknown (partial read)",
        }
    }
}

/// Exit status of an error.
pub const ERROR_EXIT: u8 = 2;

/// Exit status of an unknown answer (a partial read that could not decide).
pub const UNKNOWN_EXIT: u8 = 3;

/// The app a `--app` value names: a trial key (`notes`, `fixture`, ...)
/// maps to its bundle identifier; anything else is taken as given (the
/// bench passes bundle identifiers).
pub fn app_id(arg: &str) -> AppId {
    match crate::apps::spec(arg) {
        Some(spec) => AppId::from(spec.bundle_id),
        None => AppId::from(arg.trim()),
    }
}

/// Whether `predicate` is a conjunction whose first term is
/// `frontmost(<app>)`: judged on the text, which has already parsed.
fn requires_front(predicate: &str, app: &AppId) -> bool {
    let text = predicate.trim();
    !text.contains("||") && text.starts_with(&format!("frontmost({})", app.as_str()))
}

/// Parses `predicate`, reads `app` once from `source` and judges: the whole
/// tree first, then, when that is unknown, the front window only
/// ([`front_window_view`]). The error text holds the predicate (ours) and
/// the app identifier, never anything read from the app.
pub fn check<S: AxSource + ?Sized>(
    source: &S,
    app: &AppId,
    predicate: &str,
) -> Result<Verdict, String> {
    let p = parse(predicate)?;
    let tree = match source.snapshot(app) {
        Ok(tree) => tree,
        // An app that is not running is not in front: a predicate that
        // requires it in front (`frontmost(app) && ...`, no `||`) is false,
        // not an error. Anything else stays an error.
        Err(AxError::AppNotFound(_)) if requires_front(predicate, app) => {
            return Ok(Verdict::DoesNotHold);
        }
        Err(AxError::AppNotFound(_)) => return Err(format!("{} is not running", app.as_str())),
        Err(other) => return Err(other.to_string()),
    };
    let facts = RunningFacts::ask_about(app, &p, source);
    Ok(judge_scoped(&p, &tree, &facts))
}

/// Parses a predicate; the error names it.
pub fn parse(predicate: &str) -> Result<Predicate, String> {
    predicate
        .parse()
        .map_err(|e| format!("bad predicate {predicate:?}: {e}"))
}

/// The whole tree's verdict, or the front window's when the whole is
/// unknown.
pub fn judge_scoped(p: &Predicate, tree: &AxTree, facts: &RunningFacts) -> Verdict {
    match Verdict::of(judge_knowing(p, tree, facts)) {
        Verdict::Unknown => match front_window_view(tree) {
            Some(view) => Verdict::of(judge_knowing(p, &view, facts)),
            None => Verdict::Unknown,
        },
        v => v,
    }
}

/// The tree cut down to its front window: the application element, every
/// window as a node without children, and the front window (the one titled
/// as the tree's `window_title`, else the only window) with its subtree.
/// It is partial only when the walk left something out inside the front
/// window or at the application element itself. `None` when the front
/// window cannot be told, or the tree is partial without saying where.
pub fn front_window_view(tree: &AxTree) -> Option<AxTree> {
    if tree.partial && tree.cuts.is_empty() {
        return None;
    }
    let windows: Vec<usize> = tree
        .root
        .children
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == "Window")
        .map(|(i, _)| i)
        .collect();
    let front = match &tree.window_title {
        Some(t) => {
            let titled: Vec<usize> = windows
                .iter()
                .copied()
                .filter(|&i| tree.root.children[i].title.as_deref() == Some(t.as_str()))
                .collect();
            match titled.as_slice() {
                [one] => *one,
                _ => return None,
            }
        }
        None => match windows.as_slice() {
            [one] => *one,
            _ => return None,
        },
    };
    let mut root = tree.root.clone();
    let mut kept = Vec::new();
    let mut front_at = 0;
    for (i, child) in std::mem::take(&mut root.children).into_iter().enumerate() {
        if i == front {
            front_at = kept.len();
            kept.push(child);
        } else if child.role == "Window" {
            let mut shallow = child;
            shallow.children.clear();
            kept.push(shallow);
        }
    }
    root.children = kept;
    // Cuts inside the front window move with it; a cut at the application
    // element itself (a failed read of the focus or of the frontmost app)
    // stays. Every other cut is outside the question.
    let cuts: Vec<Vec<usize>> = tree
        .cuts
        .iter()
        .filter_map(|c| match c.split_first() {
            None => Some(Vec::new()),
            Some((&i, rest)) if i == front => {
                let mut v = vec![front_at];
                v.extend_from_slice(rest);
                Some(v)
            }
            Some(_) => None,
        })
        .collect();
    Some(AxTree {
        partial: !cuts.is_empty(),
        cuts,
        root,
        ..tree.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::{AxEvent, AxNode, AxTree};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;

    /// One app's tree, or none running. Counts reads; refuses everything
    /// that is not a read.
    struct Fake {
        tree: Option<AxTree>,
        reads: AtomicUsize,
    }

    impl Fake {
        fn new(tree: Option<AxTree>) -> Fake {
            Fake {
                tree,
                reads: AtomicUsize::new(0),
            }
        }
        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl AxSource for Fake {
        fn trusted(&self) -> bool {
            true
        }
        fn frontmost(&self) -> Result<AppId, AxError> {
            Err(AxError::Platform("not asked".into()))
        }
        fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            match &self.tree {
                Some(t) if t.app.as_str() == app.as_str() => Ok(t.clone()),
                _ => Err(AxError::AppNotFound(app.clone())),
            }
        }
        fn subscribe(&self, _app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
            Err(AxError::Platform("a check never subscribes".into()))
        }
        fn running(&self, app: &AppId) -> Result<bool, AxError> {
            Ok(self
                .tree
                .as_ref()
                .is_some_and(|t| t.app.as_str() == app.as_str()))
        }
    }

    const NOTES: &str = "com.apple.Notes";

    fn tree(partial: bool) -> AxTree {
        let mut area = AxNode::new("TextArea");
        area.value = Some("Bench note 1 m1".into());
        area.focused = true;
        let mut pw = AxNode::new("TextField");
        pw.secure = true;
        let mut window = AxNode::new("Window");
        window.children = vec![area, pw];
        let mut root = AxNode::new("Application");
        root.children = vec![window];
        AxTree {
            app: AppId::from(NOTES),
            captured_unix_ms: 0,
            partial,
            cuts: Vec::new(),
            pid: None,
            frontmost: true,
            window_title: Some("Notes".into()),
            root,
        }
    }

    fn run(fake: &Fake, p: &str) -> Result<Verdict, String> {
        check(fake, &app_id(NOTES), p)
    }

    #[test]
    fn holds() {
        let f = Fake::new(Some(tree(false)));
        assert_eq!(
            run(&f, r#"value(role=TextArea) contains "Bench note 1 m1""#),
            Ok(Verdict::Holds)
        );
        assert_eq!(
            run(
                &f,
                "frontmost(com.apple.Notes) && focused(role=TextArea) && running(com.apple.Notes)"
            ),
            Ok(Verdict::Holds)
        );
        assert_eq!(Verdict::Holds.exit_code(), 0);
        assert_eq!(f.reads(), 2, "one read per check");
    }

    #[test]
    fn does_not_hold() {
        let f = Fake::new(Some(tree(false)));
        assert_eq!(
            run(&f, r#"value(role=TextArea) contains "Bench note 2""#),
            Ok(Verdict::DoesNotHold)
        );
        assert_eq!(run(&f, "exists(role=Outline)"), Ok(Verdict::DoesNotHold));
        assert_eq!(Verdict::DoesNotHold.exit_code(), 1);
    }

    #[test]
    fn partial_tree_is_unknown_not_false() {
        let f = Fake::new(Some(tree(true)));
        assert_eq!(run(&f, "!exists(role=Outline)"), Ok(Verdict::Unknown));
        assert_eq!(Verdict::Unknown.exit_code(), 3);
        // What was read still proves a presence.
        assert_eq!(run(&f, "exists(role=TextArea)"), Ok(Verdict::Holds));
    }

    /// Notes-like: the front window read whole, the menu bar and a second
    /// window cut by the limits.
    fn cut_outside_front() -> AxTree {
        let mut t = tree(false);
        t.root.children[0].title = Some("Notes".into());
        let mut other = AxNode::new("Window");
        other.title = Some("Other".into());
        other.children = vec![AxNode::new("Outline")];
        t.root.children.push(other);
        t.root.children.push(AxNode::new("MenuBar"));
        t.partial = true;
        t.cuts = vec![vec![2]];
        t
    }

    #[test]
    fn a_cut_outside_the_front_window_does_not_make_it_unknown() {
        let f = Fake::new(Some(cut_outside_front()));
        assert_eq!(
            run(&f, r#"value(role=TextArea) contains "Bench note 2""#),
            Ok(Verdict::DoesNotHold)
        );
        // What the whole tree decides stands (the other window's Outline
        // was read); what only the cut could decide is judged on the front
        // window.
        assert_eq!(run(&f, "!exists(role=Outline)"), Ok(Verdict::DoesNotHold));
        assert_eq!(
            run(&f, "!exists(role=Table)"),
            Ok(Verdict::Holds),
            "the menu bar's cut is out of scope"
        );
        assert_eq!(
            run(&f, "count(role=Window) == 2"),
            Ok(Verdict::Holds),
            "windows stay as nodes"
        );
        assert_eq!(
            run(&f, r#"exists(role=Window, title="Other")"#),
            Ok(Verdict::Holds)
        );
        // A cut inside the front window still leaves it unknown.
        let mut t = cut_outside_front();
        t.cuts.push(vec![0]);
        let f = Fake::new(Some(t));
        assert_eq!(run(&f, "!exists(role=Table)"), Ok(Verdict::Unknown));
        // A cut at the application element stays too.
        let mut t = cut_outside_front();
        t.cuts.push(Vec::new());
        assert_eq!(front_window_view(&t).map(|v| v.partial), Some(true));
    }

    #[test]
    fn no_view_when_the_front_window_is_unclear() {
        let mut t = cut_outside_front();
        t.window_title = Some("Nope".into());
        assert!(front_window_view(&t).is_none());
        t.window_title = None;
        assert!(front_window_view(&t).is_none(), "two windows, no title");
        let mut t = cut_outside_front();
        t.cuts.clear();
        assert!(
            front_window_view(&t).is_none(),
            "partial without saying where"
        );
    }

    #[test]
    fn secure_value_is_never_decided() {
        let f = Fake::new(Some(tree(false)));
        assert_eq!(
            run(&f, r#"value(role=TextField) == """#),
            Ok(Verdict::Unknown)
        );
        assert_eq!(
            run(&f, r#"!(value(role=TextField) == "x")"#),
            Ok(Verdict::Unknown)
        );
    }

    #[test]
    fn bad_predicate_is_an_error_before_any_read() {
        let f = Fake::new(Some(tree(false)));
        let e = run(&f, "value(role=TextArea contains").unwrap_err();
        assert!(e.starts_with("bad predicate"), "{e}");
        assert_eq!(f.reads(), 0);
    }

    #[test]
    fn app_not_running_is_an_error() {
        let f = Fake::new(None);
        let e = run(&f, "exists(role=TextArea)").unwrap_err();
        assert_eq!(e, "com.apple.Notes is not running");
        // Even a negation is not judged on an app that is not there.
        assert!(run(&f, "!exists(role=TextArea)").is_err());
    }

    #[test]
    fn an_app_not_running_is_not_in_front() {
        let f = Fake::new(None);
        let v = run(&f, "frontmost(com.apple.Notes) && exists(role=TextArea)").unwrap();
        assert_eq!(v, Verdict::DoesNotHold);
        assert!(run(&f, "frontmost(com.apple.Notes) || exists(role=TextArea)").is_err());
        assert!(run(&f, "!frontmost(com.apple.Notes)").is_err());
    }

    #[test]
    fn app_keys_map_to_bundle_ids() {
        assert_eq!(app_id("notes").as_str(), NOTES);
        assert_eq!(app_id("md.obsidian").as_str(), "md.obsidian");
    }
}
