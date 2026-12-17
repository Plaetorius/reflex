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
//!   secure or failed). Incomplete content never excludes a look-alike
//!   either: one whose content was not fully read, in the snapshot or live,
//!   is a possible match and causes a refusal unless a part read on both
//!   sides differs. A node the walk cut ([`AxTree::cuts`]) inside a row
//!   ends that row's content at its place, so a missing node never makes
//!   rows "differ"; rows no cut touched compare exactly.
//! - attributes whose live read failed are unknown, never "absent": a live
//!   child whose role, identifier or title could not be read counts as a
//!   possible match unless a part that was read tells it apart, and a live
//!   node whose role or title could not be read (or a web area with no
//!   children yet) ends its content as a cut does. A snapshot target whose
//!   own identity read failed ([`AxNode::identity_unread`], or a partial
//!   tree that does not say where) may have lost attributes, so its
//!   recorded identity is only a lower bound: every live child agreeing
//!   with it where it says something could be it, and it is taken only
//!   when that is exactly one child, which also matches it exactly. A cut
//!   that only left children or a value out (a node, time or row limit)
//!   leaves the identity exact. Content is compared in memory and never
//!   printed or logged. It costs up to 64 reads (plus value reads) per
//!   look-alike at that level, fewer when the look-alike differs early
//!   (the live read stops once the answer is settled).
//!
//! - a level above the target that stays ambiguous by these rules (groups
//!   alike in identity and content, windows with the same title) is not
//!   final yet: each candidate there is followed and the rest of the path
//!   matched below it by the same rules. Exactly one candidate must lead to
//!   the target and every other must certainly not; none certainly is
//!   [`Refusal::Changed`]; else the refusal stands (bounded by [`MAX_BRANCHES`] and the read budget; see
//!   [`locate`]). A refusal that comes out of this is final.
//!
//! The live children of a level are listed as the walk lists them
//! (`AXChildren`, plus at the top any window the app leaves out of them), so
//! a path means the same thing here as in the snapshot.

use crate::walk::{fill_value, node_of, Chain, Element, Read};
use reflex_types::{AxNode, AxTree};
use std::fmt;
use std::rc::Rc;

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

/// A live child's identity as far as it was read: a field is `None` when
/// the read that gives it failed.
struct Seen {
    role: Option<String>,
    identifier: Option<Option<String>>,
    title: Option<Option<String>>,
}

impl Seen {
    fn of<E>(read: &Read<E>) -> Seen {
        let node = node_of(read);
        // The title falls back to the description: known when the title
        // was read and present, or both were read.
        let title_known =
            !read.unread("AXTitle") && (read.title.is_some() || !read.unread("AXDescription"));
        Seen {
            role: (!read.unread("AXRole")).then_some(node.role),
            identifier: (!read.unread("AXIdentifier")).then_some(node.identifier),
            title: title_known.then_some(node.title),
        }
    }

    /// The identity, when every part of it was read.
    fn known(&self) -> Option<Identity> {
        Some(Identity {
            role: self.role.clone()?,
            identifier: self.identifier.clone()?,
            title: self.title.clone()?,
        })
    }

    /// False only when a part that was read differs from `want`.
    fn could_be(&self, want: &Identity) -> bool {
        self.role.as_ref().is_none_or(|r| *r == want.role)
            && self
                .identifier
                .as_ref()
                .is_none_or(|i| *i == want.identifier)
            && self.title.as_ref().is_none_or(|t| *t == want.title)
    }
}

/// True when a live child could be the element a cut snapshot node
/// recorded as `want`: the record may have lost the role (`Unknown`), the
/// identifier (`None`) or the title (`None`, or the description in its
/// place), so only what it does say must agree, and a part not read live
/// agrees with anything.
fn degraded_match<E>(seen: &Seen, read: &Read<E>, want: &Identity) -> bool {
    let role = want.role == "Unknown" || seen.role.as_ref().is_none_or(|r| *r == want.role);
    let identifier = want.identifier.is_none()
        || seen
            .identifier
            .as_ref()
            .is_none_or(|i| *i == want.identifier);
    let title = want.title.is_none()
        || seen.title.as_ref().is_none_or(|t| *t == want.title)
        || read.description == want.title;
    role && identifier && title
}

/// [`degraded_match`] for a sibling in the snapshot itself.
fn snapshot_degraded_match(n: &AxNode, want: &Identity) -> bool {
    (want.role == "Unknown" || n.role == want.role)
        && (want.identifier.is_none() || n.identifier == want.identifier)
        && (want.title.is_none() || n.title == want.title || n.description == want.title)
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

/// Where a snapshot is incomplete: the paths of its cuts
/// ([`AxTree::cuts`]), or everywhere when a partial tree records none.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cuts<'a> {
    paths: &'a [Vec<usize>],
    everywhere: bool,
}

impl<'a> Cuts<'a> {
    /// The cuts of a tree.
    pub(crate) fn of(tree: &'a AxTree) -> Cuts<'a> {
        Cuts {
            paths: &tree.cuts,
            everywhere: tree.partial && tree.cuts.is_empty(),
        }
    }

    /// No cut: a complete snapshot.
    #[cfg(test)]
    pub(crate) const NONE: Cuts<'static> = Cuts {
        paths: &[],
        everywhere: false,
    };

    /// True when the node at `path` itself lost children or attributes.
    fn at(&self, path: &[usize]) -> bool {
        self.everywhere || self.paths.iter().any(|c| c.as_slice() == path)
    }
}

/// Most candidates tried at one ambiguous level of the path (see
/// [`locate`]); more is refused as ambiguous.
pub(crate) const MAX_BRANCHES: usize = 8;

/// What every level of one [`locate`] shares: the snapshot, the path and
/// the read budget, spent across every branch tried.
struct Ctx<'a> {
    snapshot: &'a AxNode,
    cuts: Cuts<'a>,
    path: &'a [usize],
    /// The snapshot node at each level of the path.
    expected: Vec<&'a AxNode>,
    max_reads: usize,
    reads: usize,
}

impl<'a> Ctx<'a> {
    /// The snapshot parent of the level at `depth`.
    fn parent(&self, depth: usize) -> &'a AxNode {
        match depth {
            0 => self.snapshot,
            d => self.expected[d - 1],
        }
    }
}

/// The live element at `path`, matched level by level against `snapshot`
/// (the root node of the snapshot the path comes from, whose cuts are
/// `cuts`). Reads at most `max_reads` elements.
///
/// When a level above the target is ambiguous (look-alike groups, windows
/// with the same title), each candidate there, at most [`MAX_BRANCHES`], is
/// followed and the rest of the path matched below it by the same rules.
/// It is taken only when exactly one candidate leads to the target and
/// every other one certainly does not ([`Refusal::Changed`] below it);
/// otherwise the level's refusal stands. It is not tried when the snapshot
/// node at that level was cut, when a candidate could not be read, or when
/// a look-alike of that node in the snapshot itself holds an element with
/// the target's identity. The element found is the one a caller checks and
/// acts on, as for any other path.
pub(crate) fn locate<E: Element>(
    root: E,
    snapshot: &AxNode,
    cuts: Cuts<'_>,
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
    // As in the walk, an element listed below itself is left out.
    let chain = Chain::new(&root, None);
    children.retain(|c| !chain.holds(c));
    let mut ctx = Ctx {
        snapshot,
        cuts,
        path,
        expected,
        max_reads,
        reads: 1,
    };
    resolve(&mut ctx, children, chain, 0, root)
}

/// Matches the path from level `start` down, `children` being the live
/// children of `current` (the element matched at the level above).
fn resolve<E: Element>(
    ctx: &mut Ctx<'_>,
    mut children: Vec<E>,
    mut chain: Rc<Chain<E>>,
    start: usize,
    mut current: E,
) -> Result<E, Refusal> {
    let unreadable = |depth, e: String| Refusal::Unreadable { depth, error: e };
    let path = ctx.path;
    let cuts = ctx.cuts;
    for depth in start..path.len() {
        let k = path[depth];
        let target = ctx.expected[depth];
        let parent = ctx.parent(depth);
        ctx.reads += children.len();
        if ctx.reads > ctx.max_reads {
            return Err(Refusal::TooLarge);
        }
        let live: Vec<Result<Read<E>, E::Error>> = children.iter().map(Element::read).collect();
        // What each live child's identity is, as far as it was read.
        let seen: Vec<Option<Seen>> = live.iter().map(|r| r.as_ref().ok().map(Seen::of)).collect();
        // Fully known identities; `None` when any part is unknown.
        let ids: Vec<Option<Identity>> = seen
            .iter()
            .map(|s| s.as_ref().and_then(Seen::known))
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
        // Live children that could be the target: unread, or read in part
        // with nothing read that tells them apart from it.
        let unknowns: Vec<usize> = (0..ids.len())
            .filter(|&i| ids[i].is_none())
            .filter(|&i| seen[i].as_ref().is_none_or(|s| s.could_be(&want)))
            .collect();
        // Siblings that look the same as the target, in the snapshot or live.
        let shared = matches.len() > 1
            || parent
                .children
                .iter()
                .filter(|n| Identity::of(n) == want)
                .count()
                > 1;
        // A snapshot target whose identity read failed (or a partial tree
        // that does not say where) may have lost attributes, so its
        // recorded identity alone is not evidence: it is a lower bound. The
        // live children it could then stand for are every one that agrees
        // with it where it says something (see `degraded_match`); a live
        // child that could not be read is one of them. A cut that only
        // left children or a value out leaves the identity exact.
        let target_cut = cuts.at(&path[..=depth]) && (cuts.everywhere || target.identity_unread);
        let compatible: Vec<usize> = if target_cut {
            (0..children.len())
                .filter(|&i| {
                    live[i]
                        .as_ref()
                        .map_or(true, |r| degraded_match(&Seen::of(r), r, &want))
                })
                .collect()
        } else {
            Vec::new()
        };
        let chosen: Result<usize, Refusal> = 'level: {
            if same_list && !shared {
                break 'level Ok(k);
            }
            let unknown = unknowns.len();
            match (matches.as_slice(), unknown) {
                ([], 0) => Err(Refusal::Changed { depth }),
                ([i], 0) if !shared && !target_cut => Ok(*i),
                // The level read in full: taken only when the one exact match
                // is also the only live child the cut record could stand for.
                ([i], 0) if !shared && compatible == [*i] => Ok(*i),
                ([_], 0) if !shared => Err(Refusal::Ambiguous {
                    depth,
                    candidates: compatible.len().max(1),
                }),
                (m, 0) => {
                    // Look-alikes: the index alone could name a sibling whose
                    // content moved. Content decides only when it singles
                    // the target out among the snapshot's look-alikes and
                    // matches exactly one live child, with no live child
                    // left unknown. Incomplete content never excludes one.
                    let refused = Refusal::Ambiguous {
                        depth,
                        candidates: m.len(),
                    };
                    let mut at = path[..=depth].to_vec();
                    let want_fp = snapshot_fingerprint(target, &mut at, cuts);
                    let alike_in_snapshot = parent.children.iter().enumerate().any(|(j, n)| {
                        if j == k || Identity::of(n) != want {
                            return false;
                        }
                        at[depth] = j;
                        compare(&want_fp, &snapshot_fingerprint(n, &mut at, cuts)) != Same::Differs
                    });
                    if !want_fp.is_complete() || alike_in_snapshot {
                        break 'level Err(refused);
                    }
                    let mut fitting = Vec::new();
                    let mut unknown = 0;
                    for &i in m {
                        let Ok(read) = &live[i] else { continue };
                        let mut fp = Fingerprint::default();
                        live_fingerprint(
                            &children[i],
                            read,
                            0,
                            &mut fp,
                            (&want_fp, &mut ctx.reads),
                            &chain,
                        );
                        if ctx.reads > ctx.max_reads {
                            return Err(Refusal::TooLarge);
                        }
                        match compare(&want_fp, &fp) {
                            Same::Yes => fitting.push(i),
                            Same::Unknown => unknown += 1,
                            Same::Differs => {}
                        }
                    }
                    match (fitting.as_slice(), unknown) {
                        ([i], 0) => Ok(*i),
                        _ => Err(refused),
                    }
                }
                (m, u) => Err(Refusal::Ambiguous {
                    depth,
                    candidates: m.len() + u,
                }),
            }
        };
        let chosen = match chosen {
            Ok(i) => i,
            Err(refused @ Refusal::Ambiguous { .. })
                if depth + 1 < path.len()
                    && (if target_cut {
                        !compatible.is_empty()
                    } else {
                        matches.len() > 1 || !unknowns.is_empty()
                    }) =>
            {
                // At a cut level every live child the record could stand
                // for is a candidate, not only exact matches.
                let candidates = if target_cut {
                    compatible
                } else {
                    let mut c = matches;
                    c.extend(unknowns);
                    c.sort_unstable();
                    c
                };
                return branch(
                    ctx,
                    Level {
                        depth,
                        children: &children,
                        live: &live,
                        chain: &chain,
                    },
                    &candidates,
                    refused,
                );
            }
            Err(refused) => return Err(refused),
        };
        let mut live = live;
        let read = live
            .swap_remove(chosen)
            .map_err(|e| unreadable(depth, e.to_string()))?;
        current = children.swap_remove(chosen);
        if depth + 1 < path.len() {
            chain = Chain::new(&current, Some(chain));
            children = read.children.map_err(|e| unreadable(depth + 1, e))?;
            children.retain(|c| !chain.holds(c));
        }
    }
    Ok(current)
}

/// One ambiguous level, as [`branch`] needs it.
struct Level<'l, E: Element> {
    depth: usize,
    children: &'l [E],
    live: &'l [Result<Read<E>, E::Error>],
    chain: &'l Rc<Chain<E>>,
}

/// Follows each of `candidates` at an ambiguous level and matches the rest
/// of the path below it. The one element found when exactly one candidate
/// leads to the target and every other one certainly does not;
/// [`Refusal::Changed`] when none does, certainly; otherwise `refused` (or
/// [`Refusal::TooLarge`] once the read budget is spent).
fn branch<E: Element>(
    ctx: &mut Ctx<'_>,
    level: Level<'_, E>,
    candidates: &[usize],
    refused: Refusal,
) -> Result<E, Refusal> {
    let depth = level.depth;
    if candidates.len() > MAX_BRANCHES {
        return Err(refused);
    }
    // In the snapshot itself, a look-alike of this level's node holding an
    // element with the target's identity: the target was not unique there,
    // so a single live match could be the other one.
    let node = ctx.expected[depth];
    let want = Identity::of(node);
    let cut = ctx.cuts.at(&ctx.path[..=depth]) && (ctx.cuts.everywhere || node.identity_unread);
    let goal = Identity::of(ctx.expected[ctx.path.len() - 1]);
    let duplicate = ctx
        .parent(depth)
        .children
        .iter()
        .enumerate()
        .filter(|&(j, n)| {
            j != ctx.path[depth]
                && if cut {
                    snapshot_degraded_match(n, &want)
                } else {
                    Identity::of(n) == want
                }
        })
        .any(|(_, n)| {
            let mut found = false;
            n.walk(&mut |d| found |= Identity::of(d) == goal);
            found
        });
    if duplicate {
        return Err(refused);
    }
    let mut found = None;
    for &i in candidates {
        // A candidate that cannot be read or listed may hold the target.
        let Ok(read) = &level.live[i] else {
            return Err(refused);
        };
        let Ok(kids) = &read.children else {
            return Err(refused);
        };
        let el = level.children[i].clone();
        let chain = Chain::new(&el, Some(Rc::clone(level.chain)));
        let mut kids = kids.clone();
        kids.retain(|c| !chain.holds(c));
        match resolve(ctx, kids, chain, depth + 1, el) {
            Ok(_) if found.is_some() => return Err(refused),
            Ok(e) => found = Some(e),
            Err(Refusal::Changed { .. }) => {}
            Err(Refusal::TooLarge) => return Err(Refusal::TooLarge),
            Err(_) => return Err(refused),
        }
    }
    // Every candidate certainly leads nowhere: the target is not below
    // this level at all, which an enclosing branch may rely on.
    found.ok_or(Refusal::Changed { depth })
}

/// Deepest level, below the node itself, a content fingerprint covers.
const FP_DEPTH: usize = 4;
/// Most nodes a content fingerprint covers.
const FP_NODES: usize = 64;

/// One part of a content fingerprint. Compared in memory only; never
/// printed, logged or saved.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// A node read: depth, role, title, and value (`None` when not read:
    /// secure or failed).
    Node(usize, String, Option<String>, Option<String>),
    /// The node just before, at [`FP_DEPTH`], has children the bound
    /// leaves out.
    Deeper,
    /// The rest was not read: the node bound was hit, or a list of children
    /// or a child could not be read. Always last.
    Rest,
}

/// The content of a subtree, in document order, bounded by [`FP_DEPTH`] and
/// [`FP_NODES`].
#[derive(Debug, Default)]
struct Fingerprint {
    parts: Vec<Part>,
    /// Nodes in `parts`.
    nodes: usize,
}

impl Fingerprint {
    fn node(&mut self, depth: usize, role: String, title: Option<String>, value: Option<String>) {
        self.nodes += 1;
        self.parts.push(Part::Node(depth, role, title, value));
    }

    /// Everything in the subtree was read, values included.
    fn is_complete(&self) -> bool {
        self.parts
            .iter()
            .all(|p| matches!(p, Part::Node(.., Some(_))))
    }
}

/// Whether two fingerprints show the same content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Same {
    /// Both complete and equal.
    Yes,
    /// A part read on both sides differs: different content for certain.
    Differs,
    /// No read part differs, but something was not read on one side.
    Unknown,
}

/// Compares two fingerprints part by part. Both follow the same bounds, so
/// equal content gives the same sequence of parts; a value not read, a
/// [`Part::Deeper`] on both sides or a [`Part::Rest`] on either side leaves
/// the answer unknown unless a read part already differs.
fn compare(a: &Fingerprint, b: &Fingerprint) -> Same {
    let mut unknown = false;
    let mut i = 0;
    loop {
        match (a.parts.get(i), b.parts.get(i)) {
            (None, None) => break,
            (Some(Part::Rest), _) | (_, Some(Part::Rest)) => {
                unknown = true;
                break;
            }
            (Some(Part::Node(da, ra, ta, va)), Some(Part::Node(db, rb, tb, vb))) => {
                if (da, ra, ta) != (db, rb, tb) {
                    return Same::Differs;
                }
                match (va, vb) {
                    (Some(x), Some(y)) if x != y => return Same::Differs,
                    (Some(_), Some(_)) => {}
                    _ => unknown = true,
                }
            }
            (Some(Part::Deeper), Some(Part::Deeper)) => unknown = true,
            // One side has a node (or children past the bound) where the
            // other has none: both were read there, so they differ.
            _ => return Same::Differs,
        }
        i += 1;
    }
    if unknown {
        Same::Unknown
    } else {
        Same::Yes
    }
}

/// The fingerprint of a snapshot node at `path`. A secure node's value is
/// never there (so its fingerprint is incomplete). A node the walk cut
/// (lost children or attributes) ends it with [`Part::Rest`] in its place:
/// what was missed there is unknown, not absent.
fn snapshot_fingerprint(node: &AxNode, path: &mut Vec<usize>, cuts: Cuts<'_>) -> Fingerprint {
    fn go(
        n: &AxNode,
        depth: usize,
        path: &mut Vec<usize>,
        cuts: Cuts<'_>,
        out: &mut Fingerprint,
    ) -> bool {
        if cuts.at(path) {
            out.parts.push(Part::Rest);
            return false;
        }
        out.node(depth, n.role.clone(), n.title.clone(), n.value.clone());
        if depth >= FP_DEPTH {
            if !n.children.is_empty() {
                out.parts.push(Part::Deeper);
            }
            return true;
        }
        for (i, c) in n.children.iter().enumerate() {
            if out.nodes >= FP_NODES {
                out.parts.push(Part::Rest);
                return false;
            }
            path.push(i);
            let more = go(c, depth + 1, path, cuts, out);
            path.pop();
            if !more {
                return false;
            }
        }
        true
    }
    let mut out = Fingerprint::default();
    let len = path.len();
    go(node, 0, path, cuts, &mut out);
    path.truncate(len);
    out
}

/// The same fingerprint read live, with the walk's rules (a secure value is
/// never requested). A read that fails, a role or title that could not be
/// read, or a web area with no children yet ends it with [`Part::Rest`].
///
/// Read against `want` (the snapshot target's fingerprint): the read stops
/// as soon as the parts so far settle the comparison, a part certainly
/// different or `want` ending in [`Part::Rest`] there, so a look-alike
/// that differs early costs a read or two, not its whole subtree. The
/// parts read so far compare as the whole would.
fn live_fingerprint<E: Element>(
    el: &E,
    read: &Read<E>,
    depth: usize,
    out: &mut Fingerprint,
    (want, reads): (&Fingerprint, &mut usize),
    up: &Rc<Chain<E>>,
) -> bool {
    let seen = Seen::of(read);
    let empty_web_area =
        seen.role.as_deref() == Some("WebArea") && read.children.as_ref().is_ok_and(Vec::is_empty);
    if seen.role.is_none() || seen.title.is_none() || empty_web_area {
        // What was not read (or not built yet, as the walk's
        // `EmptyWebArea` cut) is unknown, as at a snapshot cut.
        out.parts.push(Part::Rest);
        return false;
    }
    let mut node = node_of(read);
    // A failed value read leaves `None`, as in a snapshot.
    let _ = fill_value(el, &mut node);
    out.node(depth, node.role, node.title, node.value);
    if settled(want, out) {
        return false;
    }
    let Ok(kids) = &read.children else {
        out.parts.push(Part::Rest);
        return false;
    };
    if depth >= FP_DEPTH {
        if !kids.is_empty() {
            out.parts.push(Part::Deeper);
        }
        return true;
    }
    // As in the walk, an element listed below itself is left out.
    let chain = Chain::new(el, Some(Rc::clone(up)));
    for k in kids.iter().filter(|k| !chain.holds(k)) {
        if out.nodes >= FP_NODES {
            out.parts.push(Part::Rest);
            return false;
        }
        *reads += 1;
        let more = match k.read() {
            Ok(r) => live_fingerprint(k, &r, depth + 1, out, (want, &mut *reads), &chain),
            Err(_) => {
                out.parts.push(Part::Rest);
                false
            }
        };
        if !more {
            return false;
        }
    }
    true
}

/// True when the node part just added to `got` settles its comparison
/// with `want`: it certainly differs from `want`'s part there (or `want`
/// has none or children past the bound there), or `want` has
/// [`Part::Rest`] there (unknown whatever follows). Reading on cannot
/// change [`compare`]'s answer then.
fn settled(want: &Fingerprint, got: &Fingerprint) -> bool {
    let i = got.parts.len() - 1;
    let Some(Part::Node(d, r, t, v)) = got.parts.get(i) else {
        return false;
    };
    match want.parts.get(i) {
        Some(Part::Node(wd, wr, wt, wv)) => {
            (wd, wr, wt) != (d, r, t) || matches!((wv, v), (Some(x), Some(y)) if x != y)
        }
        Some(Part::Rest) | Some(Part::Deeper) | None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{el, register, Fake};
    use crate::walk::{cut_paths, walk, Focus, Limits};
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
        let found = locate(register(root), &tree, Cuts::NONE, &[0, 1, 1], 1000).unwrap();
        assert_eq!(found.id, 5);
        assert_eq!(
            locate(app(), &tree, Cuts::NONE, &[0, 9], 1000).unwrap_err(),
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
        let found = locate(register(live), &tree, Cuts::NONE, &[0, 1, 1], 1000).unwrap();
        assert_eq!(found.id, 5);

        // The same with rows alike in everything: refused, not guessed.
        let list = |rows: Vec<Fake>| el(0, "AXApplication", vec![el(1, "AXList", rows)]);
        let before = list(vec![row(10, None), row(11, None)]);
        let tree = snap(&before, 50);
        let after = list(vec![row(9, None), row(10, None), row(11, None)]);
        assert_eq!(
            locate(register(after), &tree, Cuts::NONE, &[0, 1], 1000).unwrap_err(),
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
        let err = locate(
            register(rows(false, alike)),
            &tree,
            Cuts::NONE,
            &[0, 2],
            1000,
        )
        .unwrap_err();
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
        let found = locate(
            register(rows(false, named)),
            &tree,
            Cuts::NONE,
            &[0, 2],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 13);
        // Live, the earlier row still fails: unknown, so refused even when
        // only one readable row matches.
        let err = locate(
            register(rows(true, named)),
            &tree,
            Cuts::NONE,
            &[0, 2],
            1000,
        )
        .unwrap_err();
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
            Cuts::NONE,
            &[0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 10);
        // Unchanged, the first row is still the one.
        let found = locate(
            register(two_rows((10, "a"), (11, "b"))),
            &tree,
            Cuts::NONE,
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
                Cuts::NONE,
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
                Cuts::NONE,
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
                Cuts::NONE,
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
                    Cuts::NONE,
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
                locate(register(after), &tree, Cuts::NONE, &[0, 0], 100_000).unwrap_err(),
                Refusal::Ambiguous {
                    depth: 1,
                    candidates: 2
                }
            );
        }
    }

    /// A list of two rows alike in identity, each holding one text field
    /// given as (row id, title, value, value read fails).
    fn valued_rows(rows: [(usize, Option<&'static str>, &'static str, bool); 2]) -> Fake {
        let row =
            |(id, title, value, fail_value): (usize, Option<&'static str>, &'static str, bool)| {
                Fake {
                    anon: true,
                    ..el(
                        id,
                        "AXRow",
                        vec![Fake {
                            anon: true,
                            title,
                            value: Some(value),
                            fail_value,
                            ..el(id + 100, "AXTextField", vec![])
                        }],
                    )
                }
            };
        el(
            0,
            "AXApplication",
            vec![el(1, "AXList", rows.map(row).to_vec())],
        )
    }

    const REFUSED: Refusal = Refusal::Ambiguous {
        depth: 1,
        candidates: 2,
    };

    #[test]
    fn an_unread_value_in_the_target_is_not_evidence() {
        let rows = || valued_rows([(10, None, "a", true), (11, None, "b", false)]);
        let tree = snap(&rows(), 50);
        assert_eq!(tree.children[0].children[0].children[0].value, None);
        assert_eq!(
            locate(register(rows()), &tree, Cuts::NONE, &[0, 0], 1000).unwrap_err(),
            REFUSED
        );
    }

    #[test]
    fn an_incomplete_snapshot_look_alike_excludes_nothing() {
        // The target (row 11) is complete, but row 10's value was not read:
        // it may hold the same content, so it is refused.
        let rows = || valued_rows([(10, None, "a", true), (11, None, "b", false)]);
        let tree = snap(&rows(), 50);
        assert_eq!(
            locate(register(rows()), &tree, Cuts::NONE, &[0, 1], 1000).unwrap_err(),
            REFUSED
        );
        // A part read on both rows differs (the title): row 10 is told apart
        // all the same, and the target is chosen.
        let rows = || valued_rows([(10, Some("x"), "a", true), (11, Some("y"), "b", false)]);
        let tree = snap(&rows(), 50);
        assert_eq!(
            locate(register(rows()), &tree, Cuts::NONE, &[0, 1], 1000)
                .unwrap()
                .id,
            11
        );
    }

    #[test]
    fn an_incomplete_live_candidate_excludes_nothing() {
        // Snapshot complete and distinct; live, row 10's value cannot be
        // read. It may be the target's content, so row 11 is not taken.
        let tree = snap(
            &valued_rows([(10, None, "a", false), (11, None, "b", false)]),
            50,
        );
        let live = valued_rows([(10, None, "a", true), (11, None, "b", false)]);
        assert_eq!(
            locate(register(live), &tree, Cuts::NONE, &[0, 1], 1000).unwrap_err(),
            REFUSED
        );
        // All complete and distinct: chosen as before.
        let live = valued_rows([(10, None, "a", false), (11, None, "b", false)]);
        assert_eq!(
            locate(register(live), &tree, Cuts::NONE, &[0, 1], 1000)
                .unwrap()
                .id,
            11
        );
    }

    #[test]
    fn the_comparison_is_three_valued() {
        let node = |v: Option<&str>| Part::Node(1, "Cell".into(), None, v.map(Into::into));
        let fp = |parts: Vec<Part>| Fingerprint {
            nodes: parts.iter().filter(|p| matches!(p, Part::Node(..))).count(),
            parts,
        };
        let a = fp(vec![node(Some("a"))]);
        type Case = (Vec<Part>, Same);
        let cases: Vec<Case> = vec![
            (vec![node(Some("a"))], Same::Yes),
            (vec![node(Some("b"))], Same::Differs),
            (vec![node(None)], Same::Unknown),
            (vec![node(Some("a")), Part::Rest], Same::Unknown),
            (vec![node(Some("a")), Part::Deeper], Same::Differs),
            (vec![node(Some("a")), node(Some("a"))], Same::Differs),
            (vec![node(None), node(Some("a"))], Same::Differs),
            (vec![Part::Rest], Same::Unknown),
        ];
        for (parts, want) in cases {
            let b = fp(parts);
            assert_eq!(compare(&a, &b), want, "{b:?}");
            assert_eq!(compare(&b, &a), want, "{b:?}");
        }
        let deeper = fp(vec![node(Some("a")), Part::Deeper]);
        assert_eq!(compare(&deeper, &deeper), Same::Unknown);
    }

    /// A list of rows alike in identity, each holding static texts.
    fn text_rows(rows: &[(usize, &[&'static str])]) -> Fake {
        let row = |&(id, texts): &(usize, &[&'static str])| Fake {
            anon: true,
            ..el(
                id,
                "AXRow",
                texts
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Fake {
                        anon: true,
                        title: Some(*t),
                        ..el(id * 10 + i, "AXStaticText", vec![])
                    })
                    .collect(),
            )
        };
        el(
            0,
            "AXApplication",
            vec![el(1, "AXList", rows.iter().map(row).collect())],
        )
    }

    fn partial(root: AxNode, cuts: Vec<Vec<usize>>) -> AxTree {
        AxTree {
            app: "t".into(),
            captured_unix_ms: 0,
            partial: true,
            pid: None,
            frontmost: false,
            window_title: None,
            root,
            cuts,
        }
    }

    #[test]
    fn a_row_that_lost_a_child_to_a_cut_is_unknown_not_different() {
        // The walk kept only the first text of row 10 (path [0, 0]); row 11
        // is gone live and a new row 12 holds just "a".
        let mut root = snap(&text_rows(&[(10, &["a", "b"]), (11, &["c"])]), 50);
        root.children[0].children[0].children.truncate(1);
        let live = || text_rows(&[(12, &["a"]), (10, &["a", "b"])]);
        // Without the cut, row 12 looks like the target and row 10 differs.
        assert_eq!(
            locate(register(live()), &root, Cuts::NONE, &[0, 0], 1000)
                .unwrap()
                .id,
            12
        );
        // With it, row 10's missing text is unknown: refused, not guessed.
        let tree = partial(root, vec![vec![0, 0]]);
        assert_eq!(
            locate(register(live()), &tree.root, Cuts::of(&tree), &[0, 0], 1000).unwrap_err(),
            REFUSED
        );
        // The fingerprint itself: unknown against the full row.
        let full = snap(&text_rows(&[(10, &["a", "b"])]), 50);
        let cut = snapshot_fingerprint(
            &tree.root.children[0].children[0],
            &mut vec![0, 0],
            Cuts::of(&tree),
        );
        let whole =
            snapshot_fingerprint(&full.children[0].children[0], &mut vec![0, 0], Cuts::NONE);
        assert_eq!(compare(&cut, &whole), Same::Unknown);
        let uncut = snapshot_fingerprint(
            &tree.root.children[0].children[0],
            &mut vec![0, 0],
            Cuts::NONE,
        );
        assert_eq!(compare(&uncut, &whole), Same::Differs);
    }

    #[test]
    fn rows_no_cut_touched_compare_exactly_in_a_partial_tree() {
        let before = text_rows(&[(10, &["a"]), (11, &["b"])]);
        let after = || text_rows(&[(11, &["b"]), (10, &["a"])]);
        // Cuts at the root and at the list (rows past a cap): the rows
        // themselves were read whole.
        let tree = partial(snap(&before, 50), vec![vec![], vec![0]]);
        let found = locate(
            register(after()),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 10);
        // A cut inside the other row leaves it unknown: refused.
        let tree = partial(snap(&before, 50), vec![vec![0, 1, 0]]);
        assert_eq!(
            locate(
                register(after()),
                &tree.root,
                Cuts::of(&tree),
                &[0, 0],
                1000
            )
            .unwrap_err(),
            REFUSED
        );
        // A partial tree with no cut paths recorded: every row unknown.
        let tree = partial(snap(&before, 50), vec![]);
        assert_eq!(
            locate(
                register(after()),
                &tree.root,
                Cuts::of(&tree),
                &[0, 0],
                1000
            )
            .unwrap_err(),
            REFUSED
        );
    }

    #[test]
    fn a_live_look_alike_whose_title_read_fails_is_unknown() {
        // Snapshot: row 10 holds "a", row 11 "b"; the target is row 10.
        let tree = snap(&text_rows(&[(10, &["a"]), (11, &["b"])]), 50);
        // Live, row 11 is gone, a new row 12 holds "a", and the text of
        // row 10 cannot be read. Row 10 may still hold "a": neither row 12
        // is picked nor row 10 excluded.
        let mut live = text_rows(&[(10, &["a"]), (12, &["a"])]);
        live.children[0].children[0].children[0].fail_attr = true;
        assert_eq!(
            locate(register(live), &tree, Cuts::NONE, &[0, 0], 1000).unwrap_err(),
            REFUSED
        );
        // Unchanged except the unreadable text: refused too.
        let mut live = text_rows(&[(10, &["a"]), (11, &["b"])]);
        live.children[0].children[0].children[0].fail_attr = true;
        for k in [0, 1] {
            assert_eq!(
                locate(register(live.clone()), &tree, Cuts::NONE, &[0, k], 1000).unwrap_err(),
                REFUSED
            );
        }
        // Readable again: found as before.
        let live = text_rows(&[(11, &["b"]), (10, &["a"])]);
        assert_eq!(
            locate(register(live), &tree, Cuts::NONE, &[0, 0], 1000)
                .unwrap()
                .id,
            10
        );
    }

    #[test]
    fn a_live_sibling_whose_identity_read_fails_could_be_the_target() {
        let list = |rows: Vec<Fake>| el(0, "AXApplication", vec![el(1, "AXList", rows)]);
        let tree = snap(&list(vec![row(10, Some("a")), row(11, Some("b"))]), 50);
        // Row 11's title cannot be read: it could be "a".
        let unread = Fake {
            fail_attr: true,
            ..row(11, Some("b"))
        };
        assert_eq!(
            locate(
                register(list(vec![row(10, Some("a")), unread])),
                &tree,
                Cuts::NONE,
                &[0, 0],
                1000
            )
            .unwrap_err(),
            REFUSED
        );
        // A sibling whose role was read and differs cannot be the target,
        // whatever its title.
        let cell = Fake {
            fail_attr: true,
            ..el(12, "AXCell", vec![])
        };
        assert_eq!(
            locate(
                register(list(vec![row(10, Some("a")), cell])),
                &tree,
                Cuts::NONE,
                &[0, 0],
                1000
            )
            .unwrap()
            .id,
            10
        );
    }

    #[test]
    fn a_snapshot_target_whose_title_read_failed_is_not_identified_by_it() {
        let list = |rows: Vec<Fake>| el(0, "AXApplication", vec![el(1, "AXList", rows)]);
        // The walk could not read row 10's title: it records no title and
        // a cut at the row.
        let before = list(vec![
            Fake {
                fail_attr: true,
                ..row(10, Some("a"))
            },
            row(11, Some("b")),
        ]);
        let (root, cuts) = walk(register(before), NO_FOCUS, limits(50)).unwrap();
        let tree = partial(root, cut_paths(&cuts));
        assert_eq!(tree.cuts, [vec![0, 0]]);
        assert_eq!(tree.root.children[0].children[0].title, None);
        // Live, a new untitled row comes first: its identity equals what
        // the snapshot recorded, but that record is not evidence.
        let live = list(vec![row(12, None), row(10, Some("a")), row(11, Some("b"))]);
        assert_eq!(
            locate(register(live), &tree.root, Cuts::NONE, &[0, 0], 1000)
                .unwrap()
                .id,
            12,
            "without the cut, the wrong row"
        );
        let live = list(vec![row(12, None), row(10, Some("a")), row(11, Some("b"))]);
        // Every live row could be the one whose title was not read.
        assert_eq!(
            locate(register(live), &tree.root, Cuts::of(&tree), &[0, 0], 1000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 3
            }
        );
    }

    /// Safari-like: App > [Window "Ada" > WebArea > [`blocks` groups, the
    /// first a paragraph of texts and links], Window "Other", MenuBar].
    fn page(blocks: usize, links: &[&'static str]) -> Fake {
        let mut para = Vec::new();
        for (i, l) in links.iter().enumerate() {
            para.push(anon(1000 + 2 * i, "AXStaticText", Some("words"), vec![]));
            para.push(anon(
                1001 + 2 * i,
                "AXLink",
                Some(l),
                vec![anon(5000 + i, "AXStaticText", Some(l), vec![])],
            ));
        }
        let mut body = vec![anon(100, "AXGroup", None, para)];
        for b in 1..blocks {
            let texts = (0..10)
                .map(|t| anon(100_000 + b * 100 + t, "AXStaticText", Some("text"), vec![]))
                .collect();
            body.push(anon(100 + b, "AXGroup", None, texts));
        }
        let web = anon(3, "AXWebArea", Some("Ada"), body);
        el(
            0,
            "AXApplication",
            vec![
                anon(1, "AXWindow", Some("Ada"), vec![web]),
                anon(2, "AXWindow", Some("Other"), vec![]),
                anon(4, "AXMenuBar", None, vec![]),
            ],
        )
    }

    #[test]
    fn a_unique_target_under_cut_ancestors_is_found() {
        // The walk stopped inside the page: the window and the web area
        // lost children (the benchmark's "1 elements at depth 0"). The path
        // to the first link (window 0, web area 0, paragraph 0, link at 1)
        // was read, and the paragraph is one of 40 unlabeled groups.
        let full = page(40, &["née", "mathematician", "poet"]);
        let mut root = snap(&full, 50);
        root.children[0].children[0].children.truncate(10);
        let tree = partial(root, vec![vec![0], vec![0, 0]]);
        let found = locate(
            register(full),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0, 1],
            10_000,
        )
        .unwrap();
        assert_eq!(found.id, 1001);
    }

    #[test]
    fn a_cut_target_alone_of_its_kind_is_found() {
        // TextEdit-like: the text area's value could not be read, so the
        // walk cut it; it is the only text area in its scroll area.
        let doc = || {
            let area = anon(
                3,
                "AXScrollArea",
                None,
                vec![
                    anon(4, "AXTextArea", None, vec![]),
                    anon(5, "AXScrollBar", None, vec![]),
                ],
            );
            el(
                0,
                "AXApplication",
                vec![anon(1, "AXWindow", Some("Doc"), vec![area])],
            )
        };
        let tree = partial(snap(&doc(), 50), vec![vec![0, 0, 0]]);
        let found = locate(
            register(doc()),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 4);
        // Its identity was not read: every live child it could be counts.
        // Alone of its kind it is still found; beside an element that could
        // be it with the parts not read, refused.
        let mut blind = tree.clone();
        blind.root.children[0].children[0].children[0].identity_unread = true;
        let found = locate(
            register(doc()),
            &blind.root,
            Cuts::of(&blind),
            &[0, 0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 4);
        let mut beside = doc();
        beside.children[0].children[0].children[1].fail_read = true;
        assert_eq!(
            locate(
                register(beside),
                &blind.root,
                Cuts::of(&blind),
                &[0, 0, 0],
                1000
            )
            .unwrap_err(),
            Refusal::Ambiguous {
                depth: 2,
                candidates: 2
            }
        );
        // Two text areas live: the cut one could be either.
        let mut two = doc();
        two.children[0].children[0]
            .children
            .push(anon(6, "AXTextArea", None, vec![]));
        assert_eq!(
            locate(register(two), &tree.root, Cuts::of(&tree), &[0, 0, 0], 1000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 2,
                candidates: 2
            }
        );
    }

    #[test]
    fn cut_windows_with_the_same_title_need_exactly_one_to_hold_the_target() {
        let make = |second_has_link: bool| {
            let mut app = page(3, &["née"]);
            let mut other = app.children[0].clone();
            other.id = 2;
            fn renumber(n: &mut Fake, by: usize) {
                n.id += by;
                for c in &mut n.children {
                    renumber(c, by);
                }
            }
            for c in &mut other.children {
                renumber(c, 1_000_000);
            }
            if !second_has_link {
                other.children[0].children[0].children.truncate(1);
            }
            app.children[1] = other;
            app
        };
        let snapshot = page(3, &["née"]);
        let mut root = snap(&snapshot, 50);
        root.children[0].children[0].children.truncate(1);
        // The window itself was cut.
        let tree = partial(root, vec![vec![0], vec![0, 0]]);
        // Live, a second "Ada" window whose paragraph has no link: only one
        // window leads to the link.
        let found = locate(
            register(make(false)),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0, 1],
            10_000,
        )
        .unwrap();
        assert_eq!(found.id, 1001);
        // Both windows hold it: refused.
        assert!(matches!(
            locate(
                register(make(true)),
                &tree.root,
                Cuts::of(&tree),
                &[0, 0, 0, 1],
                10_000
            )
            .unwrap_err(),
            Refusal::Ambiguous { depth: 0, .. }
        ));
    }

    /// The benchmark's dn-textedit-count ("1 elements at depth 2" on focus):
    /// TextEdit windows of App > Window > ScrollArea > TextArea, the text
    /// area cut and its identity possibly unread.
    #[test]
    fn a_textedit_text_area_is_found_unless_two_windows_hold_one() {
        let window = |id: usize, title: &'static str| {
            anon(
                id,
                "AXWindow",
                Some(title),
                vec![anon(
                    id * 10,
                    "AXScrollArea",
                    None,
                    vec![
                        anon(id * 100, "AXTextArea", None, vec![]),
                        anon(id * 100 + 1, "AXScrollBar", None, vec![]),
                    ],
                )],
            )
        };
        let app = |wins: Vec<Fake>| el(0, "AXApplication", wins);
        let one = || app(vec![window(1, "Untitled")]);
        let mut snapshot = snap(&one(), 50);
        snapshot.children[0].children[0].children[0].identity_unread = true;
        let tree = partial(snapshot, vec![vec![0], vec![0, 0, 0]]);
        let found = locate(
            register(one()),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 100);
        // A second window, another title: still the one.
        let found = locate(
            register(app(vec![window(1, "Untitled"), window(2, "Notes.txt")])),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0],
            1000,
        )
        .unwrap();
        assert_eq!(found.id, 100);
        // Two "Untitled" windows, each with its text area: either could be
        // the one the snapshot read, refused.
        assert!(matches!(
            locate(
                register(app(vec![window(1, "Untitled"), window(2, "Untitled")])),
                &tree.root,
                Cuts::of(&tree),
                &[0, 0, 0],
                1000
            )
            .unwrap_err(),
            Refusal::Ambiguous { depth: 0, .. }
        ));
    }

    #[test]
    fn a_large_page_is_read_along_the_path_only() {
        // About 4,500 elements, as a long encyclopedia article.
        let full = page(400, &["née", "mathematician", "poet"]);
        let total = {
            fn count(n: &Fake) -> usize {
                1 + n.children.iter().map(count).sum::<usize>()
            }
            count(&full)
        };
        assert!(total > 4_000, "{total}");
        let mut root = snap(&page(400, &["née", "mathematician", "poet"]), 50);
        root.children[0].children[0].children.truncate(60);
        let tree = partial(root, vec![vec![0, 0]]);
        let before = crate::fake::reads();
        let found = locate(
            register(full),
            &tree.root,
            Cuts::of(&tree),
            &[0, 0, 0, 1],
            3_000,
        )
        .unwrap();
        let read = crate::fake::reads() - before;
        println!("page of {total} elements: {read} element reads to the first link");
        assert_eq!(found.id, 1001);
        // The root, the app's 3 children, the web area, its 400 blocks, a
        // read or two into each look-alike block (they differ at their
        // first text), and the paragraph's 6 children: no sweep of the
        // page.
        assert!(read <= 1_300, "{read}");
    }

    fn anon(id: usize, role: &'static str, title: Option<&'static str>, kids: Vec<Fake>) -> Fake {
        Fake {
            anon: true,
            title,
            ..el(id, role, kids)
        }
    }

    /// App > Window > `groups` look-alike unlabeled groups, each holding
    /// what `kid` gives for its index.
    fn groups(n: usize, kid: impl Fn(usize) -> Fake) -> Fake {
        let gs = (0..n)
            .map(|i| anon(10 + i, "AXGroup", None, vec![kid(i)]))
            .collect();
        el(0, "AXApplication", vec![el(1, "AXWindow", gs)])
    }

    #[test]
    fn a_unique_target_under_look_alike_groups_is_found() {
        // The day button has an identifier; its group and the other one
        // are alike in everything the fingerprint reads.
        let make = || {
            groups(2, |i| match i {
                0 => anon(100, "AXButton", None, vec![]),
                _ => el(101, "AXButton", vec![]),
            })
        };
        let tree = snap(&make(), 50);
        assert_eq!(
            tree.children[0].children[1].children[0]
                .identifier
                .as_deref(),
            Some("e101")
        );
        let found = locate(register(make()), &tree, Cuts::NONE, &[0, 1, 0], 1000).unwrap();
        assert_eq!(found.id, 101);
        // The groups swapped live: still the one holding the button.
        let mut live = make();
        live.children[0].children.reverse();
        let found = locate(register(live), &tree, Cuts::NONE, &[0, 1, 0], 1000).unwrap();
        assert_eq!(found.id, 101);
    }

    #[test]
    fn two_matching_targets_under_look_alike_groups_are_refused() {
        // In the snapshot only the second group holds an "OK" button; live,
        // both do: either could be the target.
        let before = groups(2, |i| match i {
            0 => anon(100, "AXStaticText", None, vec![]),
            _ => anon(101, "AXButton", Some("OK"), vec![]),
        });
        let tree = snap(&before, 50);
        let after = groups(2, |i| anon(100 + i, "AXButton", Some("OK"), vec![]));
        assert_eq!(
            locate(register(after), &tree, Cuts::NONE, &[0, 1, 0], 1000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: 2
            }
        );
        // Both groups already held one in the snapshot: refused as well,
        // even if live only one is left.
        let both = groups(2, |i| anon(100 + i, "AXButton", Some("OK"), vec![]));
        let tree = snap(&both, 50);
        let one = groups(2, |i| match i {
            0 => anon(100, "AXStaticText", None, vec![]),
            _ => anon(101, "AXButton", Some("OK"), vec![]),
        });
        assert!(matches!(
            locate(register(one), &tree, Cuts::NONE, &[0, 1, 0], 1000).unwrap_err(),
            Refusal::Ambiguous { depth: 1, .. }
        ));
    }

    #[test]
    fn windows_with_the_same_title_are_told_apart_by_the_target() {
        let make = || {
            let win = |id, kid| anon(id, "AXWindow", Some("Calendar"), vec![kid]);
            el(
                0,
                "AXApplication",
                vec![
                    win(1, anon(10, "AXButton", Some("Today"), vec![])),
                    win(2, el(11, "AXButton", vec![])),
                ],
            )
        };
        let tree = snap(&make(), 50);
        let found = locate(register(make()), &tree, Cuts::NONE, &[1, 0], 1000).unwrap();
        assert_eq!(found.id, 11);
        // The front window's target too ("Today" is only in it).
        let found = locate(register(make()), &tree, Cuts::NONE, &[0, 0], 1000).unwrap();
        assert_eq!(found.id, 10);
    }

    #[test]
    fn branching_past_its_caps_is_refused() {
        let n = MAX_BRANCHES + 1;
        let make = || {
            groups(n, |i| {
                if i + 1 == n {
                    el(200, "AXButton", vec![])
                } else {
                    anon(100 + i, "AXButton", None, vec![])
                }
            })
        };
        let tree = snap(&make(), 50);
        assert_eq!(
            locate(register(make()), &tree, Cuts::NONE, &[0, n - 1, 0], 10_000).unwrap_err(),
            Refusal::Ambiguous {
                depth: 1,
                candidates: n
            }
        );
        // Within the candidate cap but past the read budget.
        let make = || {
            groups(2, |i| match i {
                0 => anon(100, "AXButton", None, vec![]),
                _ => el(101, "AXButton", vec![]),
            })
        };
        let tree = snap(&make(), 50);
        assert_eq!(
            locate(register(make()), &tree, Cuts::NONE, &[0, 1, 0], 5).unwrap_err(),
            Refusal::TooLarge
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
            locate(register(live), &tree, Cuts::NONE, &[0, 1, 1], 1000).unwrap_err(),
            Refusal::Changed { depth: 1 }
        );
        // The target itself was retitled.
        let mut live = app();
        live.children[0].children[1].children[1].title = Some("Other");
        assert_eq!(
            locate(register(live), &tree, Cuts::NONE, &[0, 1, 1], 1000).unwrap_err(),
            Refusal::Changed { depth: 2 }
        );
        // Too many elements to read.
        assert_eq!(
            locate(register(app()), &tree, Cuts::NONE, &[0, 1, 1], 3).unwrap_err(),
            Refusal::TooLarge
        );
    }
}
