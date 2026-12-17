//! Shapes over elements: "put a box around the send button", "point an
//! arrow at the search field", "label the save button as step one",
//! "number the buttons", "circle the inbox and the drafts folder".
//!
//! The words are read here; each target is found by [`crate::locate`] in
//! the app in front (or the app named), locally, exactly as "draw around
//! …" finds its element, and drawn with the same rules (D55): what can be
//! seen of it, never in the menu bar (the shell drops any shape there),
//! never a stored position. Each shape is followed while it is held, as
//! the loop is (`shape_move`, `shape_clear`). Several targets, and "number
//! the …", get number badges from 1 in the order said (or found).
//!
//! A single "circle X" stays a "draw around" request ([`crate::locate`]).

use crate::events::{CircleFrame, ShapeKind};
use crate::locate::{parse_locate, LocateRequest};

/// The most shapes one request draws.
pub const MAX_SHAPES: usize = crate::locate::MAX_CANDIDATES;

/// How far an arrow's tail sits from its element, in points.
pub const ARROW_REACH: f64 = 90.0;

/// A parsed shape request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawing {
    /// What is drawn round each target.
    pub kind: ShapeKind,
    /// The targets, in the order said. One for "number the …".
    pub targets: Vec<LocateRequest>,
    /// A label's text ("label X as Y").
    pub label: Option<String>,
    /// "number the …": every element that fits the one description, up
    /// to [`MAX_SHAPES`], numbered.
    pub all: bool,
}

impl Drawing {
    /// Whether the shapes carry number badges.
    pub fn numbered(&self) -> bool {
        self.all || self.targets.len() > 1
    }

    /// The verb, for a record and a line: `box`, `circle`, `arrow`,
    /// `label` or `number`.
    pub fn verb(&self) -> &'static str {
        if self.all {
            return "number";
        }
        match self.kind {
            ShapeKind::Box => "box",
            ShapeKind::Circle => "circle",
            ShapeKind::Arrow => "arrow",
            ShapeKind::Label => "label",
        }
    }
}

/// The openings, longest first within each kind.
const OPENINGS: &[(&str, ShapeKind)] = &[
    ("put a box around", ShapeKind::Box),
    ("put a box round", ShapeKind::Box),
    ("draw a box around", ShapeKind::Box),
    ("draw a box round", ShapeKind::Box),
    ("put a rectangle around", ShapeKind::Box),
    ("draw a rectangle around", ShapeKind::Box),
    ("box in", ShapeKind::Box),
    ("box", ShapeKind::Box),
    ("point an arrow at", ShapeKind::Arrow),
    ("point an arrow to", ShapeKind::Arrow),
    ("draw an arrow to", ShapeKind::Arrow),
    ("draw an arrow at", ShapeKind::Arrow),
    ("put an arrow on", ShapeKind::Arrow),
    ("put an arrow at", ShapeKind::Arrow),
    ("arrow to", ShapeKind::Arrow),
    ("draw a circle around", ShapeKind::Circle),
    ("draw circles around", ShapeKind::Circle),
    ("draw around", ShapeKind::Circle),
    ("circle", ShapeKind::Circle),
];

/// Lowercase words, punctuation at their ends removed.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn strip<'a>(w: &'a [String], prefix: &str) -> Option<&'a [String]> {
    let p: Vec<&str> = prefix.split(' ').collect();
    (w.len() > p.len() && w.iter().zip(&p).all(|(a, b)| a == b)).then(|| &w[p.len()..])
}

/// A plural word made singular ("buttons", "rows", "boxes"): "number the
/// buttons" looks for each button.
fn singular(w: &str) -> String {
    for end in ["xes", "ches", "shes", "sses"] {
        if let Some(stem) = w.strip_suffix(end) {
            return format!("{stem}{}", &end[..end.len() - 2]);
        }
    }
    match w.strip_suffix('s') {
        Some(stem) if stem.len() >= 3 && !stem.ends_with('s') => stem.to_owned(),
        _ => w.to_owned(),
    }
}

/// One target's words as a locate request.
fn target(words: &[String]) -> Option<LocateRequest> {
    if words.is_empty() {
        return None;
    }
    parse_locate(&format!("draw around {}", words.join(" ")))
}

/// Splits "a, b and c" into its parts; one part when there is no list.
fn parts(words: &[String]) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new()];
    for w in words {
        match w.as_str() {
            "and" | "&" => out.push(Vec::new()),
            _ => {
                if let Some(last) = out.last_mut() {
                    last.push(w.clone());
                }
            }
        }
    }
    out.retain(|p| !p.is_empty());
    out
}

/// Several targets: each must read as one, and an `in <app>` said once,
/// at the end, applies to all of them.
fn targets(words: &[String]) -> Option<Vec<LocateRequest>> {
    let mut out = Vec::new();
    for p in parts(words) {
        out.push(target(&p)?);
    }
    if out.len() > MAX_SHAPES {
        return None;
    }
    let app = out.last().and_then(|t| t.app.clone());
    if app.is_some() {
        for t in &mut out {
            if t.app.is_none() {
                t.app = app.clone();
            }
        }
    }
    Some(out)
}

/// Reads a shape request; `None` when the words are not one, and for a
/// single "circle X" (a "draw around" request).
pub fn parse_drawing(text: &str) -> Option<Drawing> {
    let w = words(text);
    let w = crate::locate::strip_polite(&w).to_vec();
    // "number the buttons", "number all the rows".
    if let Some(rest) = strip(&w, "number") {
        let rest: Vec<String> = rest
            .iter()
            .filter(|x| !matches!(x.as_str(), "all" | "each" | "every"))
            .map(|x| singular(x))
            .collect();
        let t = target(&rest)?;
        return Some(Drawing {
            kind: ShapeKind::Box,
            targets: vec![t],
            label: None,
            all: true,
        });
    }
    // "label the save button as step one".
    if let Some(rest) = strip(&w, "label") {
        let at = rest.iter().rposition(|x| x == "as")?;
        let label = rest[at + 1..].join(" ");
        if label.is_empty() {
            return None;
        }
        let t = target(&rest[..at])?;
        return Some(Drawing {
            kind: ShapeKind::Label,
            targets: vec![t],
            label: Some(text_after_as(text).unwrap_or(label)),
            all: false,
        });
    }
    let found = OPENINGS
        .iter()
        .find_map(|(p, k)| strip(&w, p).map(|r| (r.to_vec(), *k)));
    // "make a box around …", "add an arrow to …", "put a circle on …".
    let (rest, kind) = match found {
        Some(f) => f,
        None => {
            let (mark, rest) = crate::locate::mark_request(text)?;
            let kind = match mark {
                crate::locate::Mark::Box => ShapeKind::Box,
                crate::locate::Mark::Arrow => ShapeKind::Arrow,
                crate::locate::Mark::Circle => ShapeKind::Circle,
                crate::locate::Mark::Highlight => return None,
            };
            (rest, kind)
        }
    };
    let targets = targets(&rest)?;
    if kind == ShapeKind::Circle && targets.len() < 2 {
        return None;
    }
    Some(Drawing {
        kind,
        targets,
        label: None,
        all: false,
    })
}

/// The label as written after the last " as " (its case kept).
fn text_after_as(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let at = lower.rfind(" as ")?;
    let t = text[at + 4..]
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// An arrow at `frame`: its tail (a point, as a frame with no size) to the
/// left of the element when there is room on its display, else to its
/// right when there is, else on the side with more room; its head at the
/// element's near edge. The tail stays on that display (`display`, global
/// points, origin at the top left of the main display: a display to the
/// left has a negative `x`, one above a negative `y`). `None`: the display
/// is not known, and the left edge of the main display (`x` 0) is the only
/// bound. The shell moves both by the same amount when the element moves.
pub fn arrow_at(frame: CircleFrame, display: Option<CircleFrame>) -> (CircleFrame, (f64, f64)) {
    let mid = frame.y + frame.h / 2.0;
    let need = ARROW_REACH + 10.0;
    let edge = frame.x + frame.w;
    let (left_room, right_room) = match display {
        Some(d) => (frame.x - d.x, d.x + d.w - edge),
        None => (frame.x, f64::INFINITY),
    };
    let left = left_room >= need || (right_room < need && left_room > right_room);
    let (x, head) = if left {
        (
            frame.x - ARROW_REACH.min(left_room.max(0.0)),
            (frame.x, mid),
        )
    } else {
        (edge + ARROW_REACH.min(right_room.max(0.0)), (edge, mid))
    };
    let mut y = mid - ARROW_REACH / 2.0;
    if let Some(d) = display {
        y = y.clamp(d.y, (d.y + d.h).max(d.y));
    }
    (
        CircleFrame {
            x,
            y,
            w: 0.0,
            h: 0.0,
        },
        head,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(d: &Drawing) -> Vec<String> {
        d.targets.iter().map(|t| t.description()).collect()
    }

    #[test]
    fn shapes_are_read_from_the_words() {
        let d = parse_drawing("Put a box around the send button").unwrap();
        assert_eq!(
            (d.kind, desc(&d)),
            (ShapeKind::Box, vec!["send button".into()])
        );
        assert!(!d.numbered());
        let d = parse_drawing("point an arrow at the search field").unwrap();
        assert_eq!(d.kind, ShapeKind::Arrow);
        let d = parse_drawing("label the save button as Step One.").unwrap();
        assert_eq!(d.kind, ShapeKind::Label);
        assert_eq!(d.label.as_deref(), Some("Step One"));
        assert_eq!(desc(&d), vec!["save button".to_owned()]);
        let d = parse_drawing("number the buttons").unwrap();
        assert!(d.all && d.numbered());
        assert_eq!(d.verb(), "number");
        let d = parse_drawing("circle the inbox and the drafts folder in mail").unwrap();
        assert_eq!(d.kind, ShapeKind::Circle);
        assert_eq!(d.targets.len(), 2);
        assert!(d.targets.iter().all(|t| t.app.as_deref() == Some("mail")));
        assert!(d.numbered());
    }

    #[test]
    fn plurals_are_made_singular() {
        assert_eq!(singular("buttons"), "button");
        assert_eq!(singular("boxes"), "box");
        assert_eq!(singular("rows"), "row");
        assert_eq!(singular("address"), "address");
        assert_eq!(singular("tabs"), "tab");
    }

    #[test]
    fn a_single_circle_and_other_words_are_not_shapes() {
        assert!(parse_drawing("circle the send button").is_none());
        assert!(parse_drawing("open notes").is_none());
        assert!(parse_drawing("box").is_none());
        assert!(parse_drawing("label the save button").is_none());
        assert!(parse_drawing("number").is_none());
    }

    #[test]
    fn an_arrow_points_at_its_element_from_where_there_is_room() {
        let f = CircleFrame {
            x: 400.0,
            y: 100.0,
            w: 80.0,
            h: 20.0,
        };
        let (tail, head) = arrow_at(f, None);
        assert!(tail.x < f.x);
        assert_eq!(head, (400.0, 110.0));
        let near = CircleFrame { x: 5.0, ..f };
        let (tail, head) = arrow_at(near, None);
        assert!(tail.x > near.x + near.w);
        assert_eq!(head, (85.0, 110.0));
    }

    /// Two displays: the main one, and one to its left (negative `x`) or
    /// above it (negative `y`).
    const MAIN: CircleFrame = CircleFrame {
        x: 0.0,
        y: 0.0,
        w: 1440.0,
        h: 900.0,
    };
    const LEFT: CircleFrame = CircleFrame {
        x: -1920.0,
        y: -180.0,
        w: 1920.0,
        h: 1080.0,
    };
    const ABOVE: CircleFrame = CircleFrame {
        x: 0.0,
        y: -1080.0,
        w: 1920.0,
        h: 1080.0,
    };

    #[test]
    fn an_arrow_stays_on_the_display_of_its_element() {
        let at = |x: f64, y: f64| CircleFrame {
            x,
            y,
            w: 80.0,
            h: 20.0,
        };
        let on = |tail: CircleFrame, d: CircleFrame| {
            tail.x >= d.x && tail.x <= d.x + d.w && tail.y >= d.y && tail.y <= d.y + d.h
        };
        // In the middle of the display on the left: from its left, as on
        // the main display (the old rule saw a negative x as "no room").
        let mid_left = at(-1000.0, 300.0);
        let (tail, head) = arrow_at(mid_left, Some(LEFT));
        assert!(tail.x < mid_left.x && on(tail, LEFT), "{tail:?}");
        assert_eq!(head, (-1000.0, 310.0));
        // At the right edge of the left display: from its left still, never
        // across onto the main display.
        let edge = at(-85.0, 300.0);
        let (tail, _) = arrow_at(edge, Some(LEFT));
        assert!(on(tail, LEFT), "{tail:?}");
        // At the left edge of the main display, a display to its left: from
        // the right, on the main display.
        let first = at(5.0, 300.0);
        let (tail, head) = arrow_at(first, Some(MAIN));
        assert!(tail.x > first.x + first.w && on(tail, MAIN), "{tail:?}");
        assert_eq!(head, (85.0, 310.0));
        // Near the top of the display above: the tail is not put on the
        // display under it... nor above every display.
        let top = at(500.0, -1078.0);
        let (tail, _) = arrow_at(top, Some(ABOVE));
        assert!(on(tail, ABOVE), "{tail:?}");
        // Near the top of the main display, with a display above: stays on
        // the main display.
        let (tail, _) = arrow_at(at(500.0, 2.0), Some(MAIN));
        assert!(on(tail, MAIN), "{tail:?}");
    }
}
