//! From a path in a snapshot back to the live element it names.
//!
//! A path ([`AxNode::at_path`]) counts the children a snapshot kept. The
//! walk may have kept fewer than the app has (a row cap, a node or time
//! limit, a child whose read failed), and the app may have changed since.
//! So a path alone is not trusted: at every level the live children are read
//! again and matched against the snapshot by identity (role, identifier,
//! title).
//!
//! At each level, with the snapshot's parent `P` and path index `k`:
//! - when the live children have exactly the identities of `P`'s children,
//!   in the same order, nothing was skipped and nothing changed there: the
//!   `k`-th live child is the one;
//! - otherwise the one live child whose identity equals that of
//!   `P.children[k]` is taken. None is [`Refusal::Changed`]. Several, or one
//!   plus a child whose identity could not be read, is
//!   [`Refusal::Ambiguous`]: the target cannot be told apart from a sibling
//!   the snapshot skipped;
//! - when the target's identity is shared by a sibling (in the snapshot or
//!   live), neither the index nor the identity is enough: rows that look
//!   the same may have swapped content since the snapshot (a list
//!   re-sorted, a new message). The content of the snapshot node's subtree
//!   (roles, titles and values, at most 4 levels and 64 nodes) is then
//!   compared with the same content read live from each look-alike, and
//!   only a single match is taken; otherwise [`Refusal::Ambiguous`]. It is
//!   also refused when that content does not single the target out in the
//!   snapshot (a snapshot look-alike has the same content), or is not
//!   complete (the bound left nodes out, or a value in it was not read:
//!   secure or failed); a live look-alike whose content is incomplete is
//!   never taken. That
//!   content is compared in memory and never printed or logged. It costs up
//!   to 64 reads (plus value reads) per look-alike at that level.
//!
//! The live children of a level are listed as the walk lists them
//! (`AXChildren`, plus at the top any window the app leaves out of them), so
//! a path means the same thing here as in the snapshot.

use crate::walk::{fill_value, node_of, Element, Read};
use reflex_types::AxNode;
use std::fmt;

/// What tells an element apart from its siblings: role, identifier and
/// title, as the snapshot holds them (a title falls back to the
/// description).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Role without the platform prefix.
    pub role: String,
    /// Developer identifier, if any.
    pub identifier: Option<String>,
    /// Title, or the description when there is no title.
    pub title: Option<String>,
}

impl Identity {
    /// The identity of a snapshot node.
    pub fn of(node: &AxNode) -> Identity {
        Identity {
            role: node.role.clone(),
            identifier: node.identifier.clone(),
            title: node.title.clone(),
        }
    }
}

/// Why a path was not turned into a live element. `depth` is the level in
/// the path (0 for the application's children).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The path does not address a node of the snapshot.
    BadPath,
    /// No live child at `depth` has the identity the snapshot recorded:
    /// the app changed.
    Changed {
        /// Level in the path.
        depth: usize,
    },
    /// The target cannot be told apart at `depth`: `candidates` live
    /// children have its identity or could not be read.
    Ambiguous {
        /// Level in the path.
        depth: usize,
        /// Live children that match or are unknown.
        candidates: usize,
    },
    /// The children at `depth` could not be listed.
    Unreadable {
        /// Level in the path.
        depth: usize,
        /// The accessibility error, as a code name (no on-screen text).
        error: String,
    },
    /// Matching would read more than the allowed number of elements.
    TooLarge,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::BadPath => f.write_str("the path does not address a node of the snapshot"),
            Refusal::Changed { depth } => {
                write!(
                    f,
                    "the app changed: no live element matches at depth {depth}"
                )
            }
            Refusal::Ambiguous { depth, candidates } => write!(
                f,
                "{candidates} live elements at depth {depth} cannot be told apart from the target"
            ),
            Refusal::Unreadable { depth, error } => {
                write!(
                    f,
                    "the children at depth {depth} could not be read: {error}"
                )
            }
            Refusal::TooLarge => f.write_str("too many elements to read to match the path"),
        }
    }
}

/// The live element at `path`, matched level by level against `snapshot`
/// (the root node of the snapshot the path comes from). Reads at most
/// `max_reads` elements.
pub(crate) fn locate<E: Element>(
    root: E,
    snapshot: &AxNode,
    path: &[usize],
    max_reads: usize,
) -> Result<E, Refusal> {
    // Check the whole path against the snapshot before touching the app.
    let mut expected = Vec::with_capacity(path.len());
    let mut node = snapshot;
    for &k in path {
        node = node.children.get(k).ok_or(Refusal::BadPath)?;
        expected.push(node);
    }
    let unreadable = |depth, e: String| Refusal::Unreadable { depth, error: e };
    let read = root.read().map_err(|e| unreadable(0, e.to_string()))?;
    let mut children = read.children.map_err(|e| unreadable(0, e))?;
    match root.windows() {
        Ok(windows) => {
            for w in windows {
                if !children.iter().any(|c| c.same(&w)) {
                    children.push(w);
                }
            }
        }
        Err(e) => return Err(unreadable(0, format!("AXWindows: {e}"))),
    }
    let mut reads = 1;
    let mut parent = snapshot;
    let mut current = root;
    for (depth, (&k, &target)) in path.iter().zip(&expected).enumerate() {
        reads += children.len();
        if reads > max_reads {
            return Err(Refusal::TooLarge);
        }
        let live: Vec<Result<Read<E>, E::Error>> = children.iter().map(Element::read).collect();
        let ids: Vec<Option<Identity>> = live
            .iter()
            .map(|r| r.as_ref().ok().map(|r| Identity::of(&node_of(r))))
            .collect();
        let same_list = ids.len() == parent.children.len()
            && ids
                .iter()
                .zip(&parent.children)
                .all(|(id, n)| id.as_ref() == Some(&Identity::of(n)));
        let want = Identity::of(target);
        let matches: Vec<usize> = (0..ids.len())
            .filter(|&i| ids[i].as_ref() == Some(&want))
            .collect();
        // Siblings that look the same as the target, in the snapshot or live.
        let shared = matches.len() > 1
            || parent
                .children
                .iter()
                .filter(|n| Identity::of(n) == want)
                .count()
                > 1;
        let chosen = if same_list && !shared {
            k
        } else {
            let unknown = ids.iter().filter(|id| id.is_none()).count();
            match (matches.as_slice(), unknown) {
                ([], 0) => return Err(Refusal::Changed { depth }),
                ([i], 0) if !shared => *i,
                (m, 0) => {
                    // Look-alikes: the index alone could name a sibling whose
                    // content moved. The snapshot's content must single the
                    // target out among its own look-alikes, be complete, and
                    // match exactly one live child.
                    let want_fp = snapshot_fingerprint(target);
                    let alike_in_snapshot = parent
                        .children
                        .iter()
                        .filter(|n| !std::ptr::eq(*n, target) && Identity::of(n) == want)
                        .any(|n| snapshot_fingerprint(n).prints == want_fp.prints);
                    if !want_fp.complete || alike_in_snapshot {
                        return Err(Refusal::Ambiguous {
                            depth,
                            candidates: m.len(),
                        });
                    }
                    let mut fitting = Vec::new();
                    for &i in m {
                        let Ok(read) = &live[i] else { continue };
                        let mut fp = Fingerprint::default();
                        live_fingerprint(&children[i], read, 0, &mut fp, &mut reads);
                        if reads > max_reads {
                            return Err(Refusal::TooLarge);
                        }
                        if fp.complete && fp.prints == want_fp.prints {
                            fitting.push(i);
                        }
                    }
                    match fitting.as_slice() {
                        [i] => *i,
                        _ => {
                            return Err(Refusal::Ambiguous {
                                depth,
                                candidates: m.len(),
                            })
                        }
                    }
                }
                (m, u) => {
                    return Err(Refusal::Ambiguous {
                        depth,
                        candidates: m.len() + u,
                    })
                }
            }
        };
        let mut live = live;
        let read = live
            .swap_remove(chosen)
            .map_err(|e| unreadable(depth, e.to_string()))?;
        current = children.swap_remove(chosen);
        if depth + 1 < path.len() {
            children = read.children.map_err(|e| unreadable(depth + 1, e))?;
        }
        parent = target;
    }
    Ok(current)
}

/// Deepest level, below the node itself, a content fingerprint covers.
const FP_DEPTH: usize = 4;
/// Most nodes a content fingerprint covers.
const FP_NODES: usize = 64;

/// One node of a content fingerprint: depth, role, title, value. Compared in
/// memory only; never printed, logged or saved.
type Print = (usize, String, Option<String>, Option<String>);

/// The content of a subtree, in document order, bounded by [`FP_DEPTH`] and
/// [`FP_NODES`].
struct Fingerprint {
    prints: Vec<Print>,
    /// False when the bound left nodes out, or a value in it was not read
    /// (secure or failed), or (live) a child could not be read. An
    /// incomplete fingerprint is not evidence of which element is which.
    complete: bool,
}

impl Default for Fingerprint {
    fn default() -> Self {
        Fingerprint {
            prints: Vec::new(),
            complete: true,
        }
    }
}

impl Fingerprint {
    fn push(&mut self, depth: usize, role: String, title: Option<String>, value: Option<String>) {
        self.complete &= value.is_some();
        self.prints.push((depth, role, title, value));
    }
}

/// The fingerprint of a snapshot node. A secure node's value is never
/// there (so its fingerprint is incomplete).
fn snapshot_fingerprint(node: &AxNode) -> Fingerprint {
    fn go(n: &AxNode, depth: usize, out: &mut Fingerprint) {
        out.push(depth, n.role.clone(), n.title.clone(), n.value.clone());
        if depth >= FP_DEPTH {
            out.complete &= n.children.is_empty();
            return;
        }
        for c in &n.children {
            if out.prints.len() >= FP_NODES {
                out.complete = false;
                return;
            }
            go(c, depth + 1, out);
        }
    }
    let mut out = Fingerprint::default();
    go(node, 0, &mut out);
    out
}

/// The same fingerprint read live, with the walk's rules (a secure value is
/// never requested). A read that fails makes it incomplete, so the child is
/// not taken.
fn live_fingerprint<E: Element>(
    el: &E,
    read: &Read<E>,
    depth: usize,
    out: &mut Fingerprint,
    reads: &mut usize,
) {
    let mut node = node_of(read);
    // A failed value read leaves `None`, as in a snapshot.
    let _ = fill_value(el, &mut node);
    out.push(depth, node.role, node.title, node.value);
    let Ok(kids) = &read.children else {
        out.complete = false;
        return;
    };
    if depth >= FP_DEPTH {
        out.complete &= kids.is_empty();
        return;
    }
    for k in kids {
        if out.prints.len() >= FP_NODES {
            out.complete = false;
            return;
        }
        *reads += 1;
        match k.read() {
            Ok(r) => live_fingerprint(k, &r, depth + 1, out, reads),
            Err(_) => {
                out.complete = false;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{el, register, Fake};
    use crate::walk::{walk, Focus, Limits};
    use std::time::{Duration, Instant};

    fn limits(max_rows: usize) -> Limits {
        Limits {
            max_depth: 40,
            max_nodes: 1000,
            max_rows,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    const NO_FOCUS: Focus<'static, Fake> = Focus {
        element: None,
        window: None,
    };

    fn snap(root: &Fake, max_rows: usize) -> AxNode {
        walk(register(root.clone()), NO_FOCUS, limits(max_rows))
            .unwrap()
            .0
    }

    /// App(0) > Window(1) > [Button(2), Group(3) > [Button(4), Button(5)]].
    fn app() -> Fake {
        let group = el(
            3,
            "AXGroup",
            vec![el(4, "AXButton", vec![]), el(5, "AXButton", vec![])],
        );
        el(
            0,
            "AXApplication",
            vec![el(1, "AXWindow", vec![el(2, "AXButton", vec![]), group])],
        )
    }

    fn row(id: usize, title: Option<&'static str>) -> Fake {
        Fake {
            anon: true,
            title,
            ..el(id, "AXRow", vec![])
        }
    }

    #[test]
    fn an_unchanged_tree_gives_the_element_at_the_path() {
        let root = app();
        let tree = snap(&root, 50);
        let found = locate(register(root), &tree, &[0, 1, 1], 1000).unwrap();
        assert_eq!(found.id, 5);
        assert_eq!(
            locate(app(), &tree, &[0, 9], 1000).unwrap_err(),
            Refusal::BadPath
        );
    }

    #[test]
    fn a_sibling_inserted_before_the_target_is_skipped_by_identity() {
        let root = app();
        let tree = snap(&root, 50);
        // Live, a new button comes first in the window: index 1 is now
        // button 2, but identities still name the group and button 5.
        let mut live = app();
        live.children[0]
            .children
            .insert(0, el(20, "AXButton", vec![]));
        let found = locate(register(live), &tree, &[0, 1, 1], 1000).unwrap();
        assert_eq!(found.id, 5);

        // The same with rows alike in everything: refused, not guessed.
        let list = |rows: Vec<Fake>| el(0, "AXApplication", vec![el(1, "AXList", rows)]);
        let before = list(vec![row(10, None), row(11, None)]);
        let tree = snap(&before, 50);
        let after = list(vec![row(9, None), row(10, None), row(11, None)]);
        assert_eq!(
            locate(register(after), &tree, &[0, 1], 1000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 3
            }
        );
    }

    #[test]
    fn a_capped_list_with_an_earlier_failed_row() {
        // Six rows, the snapshot reads the first four of which row 1 fails:
        // it keeps rows 0, 2, 3, and path [0, 2] means row 3.
        let rows = |fail: bool, titles: [Option<&'static str>; 6]| {
            let mut r: Vec<Fake> = (0..6).map(|i| row(10 + i, titles[i])).collect();
            r[1].fail_read = fail;
            el(0, "AXApplication", vec![el(1, "AXList", r)])
        };
        let alike = [None; 6];
        let tree = snap(&rows(true, alike), 4);
        assert_eq!(tree.children[0].children.len(), 3);
        // Live, row 1 reads fine: index 2 would now be row 2. Rows alike
        // cannot be told apart, so it is refused.
        let err = locate(register(rows(false, alike)), &tree, &[0, 2], 1000).unwrap_err();
        assert!(
            matches!(err, Refusal::Ambiguous { depth: 1, .. }),
            "{err:?}"
        );
        // Rows with distinct titles are found by identity: row 3.
        let named = [
            Some("a"),
            Some("b"),
            Some("c"),
            Some("d"),
            Some("e"),
            Some("f"),
        ];
        let tree = snap(&rows(true, named), 4);
        let found = locate(register(rows(false, named)), &tree, &[0, 2], 1000).unwrap();
        assert_eq!(found.id, 13);
        // Live, the earlier row still fails: unknown, so refused even when
        // only one readable row matches.
        let err = locate(register(rows(true, named)), &tree, &[0, 2], 1000).unwrap_err();
        assert_eq!(
            err,
            Refusal::Ambiguous {
                depth: 1,
                candidates: 2
            }
        );
    }

    /// A list of two rows alike in identity, each holding one text.
    fn two_rows(first: (usize, &'static str), second: (usize, &'static str)) -> Fake {
        let row = |(id, text): (usize, &'static str)| Fake {
            anon: true,
            ..el(
                id,
                "AXRow",
                vec![Fake {
                    anon: true,
                    title: Some(text),
                    ..el(id + 100, "AXStaticText", vec![])
                }],
            )
        };
        el(
            0,
            "AXApplication",
            vec![el(1, "AXList", vec![row(first), row(second)])],
        )
    }

    #[test]
    fn look_alike_rows_are_told_apart_by_their_content() {
        // Snapshot: row 10 holds "a", row 11 holds "b"; the target is the
        // first row, the one holding "a".
        let tree = snap(&two_rows((10, "a"), (11, "b")), 50);
        // Live, the list was re-sorted: the same identities in the same
        // order, but the row holding "a" is now second.
        let found = locate(
            register(two_rows((11, "b"), (10, "a"))),
            &tree,
            &[0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 10);
        // Unchanged, the first row is still the one.
        let found = locate(
            register(two_rows((10, "a"), (11, "b"))),
            &tree,
            &[0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 10);
        // Both rows now hold "a": refused.
        assert_eq!(
            locate(
                register(two_rows((10, "a"), (11, "a"))),
                &tree,
                &[0, 0],
                1000
            )
            .unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 2
            }
        );
        // Neither holds "a" any more: refused too.
        assert!(matches!(
            locate(
                register(two_rows((10, "c"), (11, "b"))),
                &tree,
                &[0, 0],
                1000
            )
            .unwrap_err(),
            Refusal::Ambiguous { depth: 1, .. }
        ));
    }

    #[test]
    fn look_alike_rows_with_the_same_content_are_refused() {
        let tree = snap(&two_rows((10, "a"), (11, "a")), 50);
        assert_eq!(
            locate(
                register(two_rows((10, "a"), (11, "a"))),
                &tree,
                &[0, 1],
                1000
            )
            .unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 2
            }
        );
    }

    #[test]
    fn one_live_match_is_refused_when_snapshot_look_alikes_share_its_content() {
        // Snapshot: both rows hold "a"; the target is the second. Live, the
        // second now holds "b": the one live row holding "a" is the first,
        // which is not the target.
        let tree = snap(&two_rows((10, "a"), (11, "a")), 50);
        for k in [0, 1] {
            assert_eq!(
                locate(
                    register(two_rows((10, "a"), (11, "b"))),
                    &tree,
                    &[0, k],
                    1000
                )
                .unwrap_err(),
                Refusal::Ambiguous {
                    depth: 1,
                    candidates: 2
                }
            );
        }
    }

    #[test]
    fn a_truncated_fingerprint_is_not_evidence() {
        // Rows alike in identity whose content differs only below the bound:
        // too deep, or past the node count.
        let deep = |id: usize, text: &'static str| {
            let mut n = Fake {
                anon: true,
                title: Some(text),
                ..el(id + 100, "AXStaticText", vec![])
            };
            for d in 0..FP_DEPTH {
                n = Fake {
                    anon: true,
                    ..el(id + 200 + d, "AXGroup", vec![n])
                };
            }
            Fake {
                anon: true,
                ..el(id, "AXRow", vec![n])
            }
        };
        let wide = |id: usize, text: &'static str| {
            let mut kids: Vec<Fake> = (0..FP_NODES)
                .map(|i| Fake {
                    anon: true,
                    ..el(id * 1000 + i, "AXCell", vec![])
                })
                .collect();
            kids.push(Fake {
                anon: true,
                title: Some(text),
                ..el(id * 1000 + 999, "AXStaticText", vec![])
            });
            Fake {
                anon: true,
                ..el(id, "AXRow", kids)
            }
        };
        let shallow = |id: usize| Fake {
            anon: true,
            ..el(id, "AXRow", vec![])
        };
        let list = |rows| el(0, "AXApplication", vec![el(1, "AXList", rows)]);
        for make in [deep as fn(usize, &'static str) -> Fake, wide] {
            // The target's content past the bound changed from "a" to "c":
            // what the fingerprint covers still matches one live row only.
            let tree = snap(&list(vec![make(10, "a"), shallow(11)]), 50);
            let after = list(vec![make(10, "c"), shallow(11)]);
            assert_eq!(
                locate(register(after), &tree, &[0, 0], 100_000).unwrap_err(),
                Refusal::Ambiguous {
                    depth: 1,
                    candidates: 2
                }
            );
        }
    }

    #[test]
    fn an_unread_value_in_the_fingerprint_is_not_evidence() {
        // The text in the target row has a value that cannot be read: the
        // snapshot holds `None` there, which says nothing about the content.
        let rows = || {
            let mut r = two_rows((10, "a"), (11, "b"));
            r.children[0].children[0].children[0].fail_value = true;
            r
        };
        let tree = snap(&rows(), 50);
        assert_eq!(tree.children[0].children[0].children[0].value, None);
        assert_eq!(
            locate(register(rows()), &tree, &[0, 0], 1000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 2
            }
        );
        // The other row's content is complete and found as before.
        assert_eq!(
            locate(register(rows()), &tree, &[0, 1], 1000).unwrap().id,
            11
        );
    }

    #[test]
    fn an_identity_mismatch_is_a_changed_tree() {
        let root = app();
        let tree = snap(&root, 50);
        // The group became a toolbar: nothing at depth 1 matches.
        let mut live = app();
        live.children[0].children[1].role = "AXToolbar";
        assert_eq!(
            locate(register(live), &tree, &[0, 1, 1], 1000).unwrap_err(),
            Refusal::Changed { depth: 1 }
        );
        // The target itself was retitled.
        let mut live = app();
        live.children[0].children[1].children[1].title = Some("Other");
        assert_eq!(
            locate(register(live), &tree, &[0, 1, 1], 1000).unwrap_err(),
            Refusal::Changed { depth: 2 }
        );
        // Too many elements to read.
        assert_eq!(
            locate(register(app()), &tree, &[0, 1, 1], 3).unwrap_err(),
            Refusal::TooLarge
        );
    }
}
