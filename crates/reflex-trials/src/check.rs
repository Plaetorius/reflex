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
//! Exit status, as the bench expects: 0 when the predicate holds, 1 when it
//! does not or cannot be told from what was read (a partial tree; the bench
//! polls again), 2 on an error (bad predicate, app not running, no
//! permission, a failed read).

use reflex_ax::{judge_knowing, RunningFacts, Truth};
use reflex_types::{AppId, AxError, AxSource, Predicate};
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
    /// The exit status the bench reads: 0 holds, 1 otherwise.
    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Holds => 0,
            Verdict::DoesNotHold | Verdict::Unknown => 1,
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

/// The app a `--app` value names: a trial key (`notes`, `fixture`, ...)
/// maps to its bundle identifier; anything else is taken as given (the
/// bench passes bundle identifiers).
pub fn app_id(arg: &str) -> AppId {
    match crate::apps::spec(arg) {
        Some(spec) => AppId::from(spec.bundle_id),
        None => AppId::from(arg.trim()),
    }
}

/// Parses `predicate`, reads `app` once from `source` and judges. The error
/// text holds the predicate (ours) and the app identifier, never anything
/// read from the app.
pub fn check<S: AxSource + ?Sized>(
    source: &S,
    app: &AppId,
    predicate: &str,
) -> Result<Verdict, String> {
    let p: Predicate = predicate
        .parse()
        .map_err(|e| format!("bad predicate {predicate:?}: {e}"))?;
    let tree = source.snapshot(app).map_err(|e| match e {
        AxError::AppNotFound(_) => format!("{} is not running", app.as_str()),
        other => other.to_string(),
    })?;
    let facts = RunningFacts::ask_about(app, &p, source);
    Ok(match judge_knowing(&p, &tree, &facts) {
        Truth::True => Verdict::Holds,
        Truth::False => Verdict::DoesNotHold,
        Truth::Unknown => Verdict::Unknown,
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
        assert_eq!(Verdict::Unknown.exit_code(), 1);
        // What was read still proves a presence.
        assert_eq!(run(&f, "exists(role=TextArea)"), Ok(Verdict::Holds));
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
    fn app_keys_map_to_bundle_ids() {
        assert_eq!(app_id("notes").as_str(), NOTES);
        assert_eq!(app_id("md.obsidian").as_str(), "md.obsidian");
    }
}
