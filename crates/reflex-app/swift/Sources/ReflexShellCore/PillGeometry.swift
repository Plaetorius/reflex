// The request pill's geometry and visibility, without AppKit: its sizes
// collapsed, expanded and showing a line, where the panel goes for a saved
// anchor, keeping it on a screen, the one-time hint when it is hidden, what
// the pill shows (field or line), when it is on screen, and when its close
// button shows.

import CoreGraphics

public enum PillGeometry {
    /// Collapsed: a small capsule.
    public static let collapsed = CGSize(width: 168, height: 30)
    /// Expanded while typing: wider, never taller than one line.
    public static let expandedWidth: CGFloat = 320
    /// The gap between the pill and the confirm prompt attached above it.
    public static let aboveGap: CGFloat = 5
    /// Room around the pill for the close button and the shadow.
    public static let margin: CGFloat = 8

    /// Room the face (Buddy) adds to the collapsed pill, so the
    /// placeholder still fits beside it.
    public static let faceExtra: CGFloat = 20

    /// The pill's own size; collapsed, a little wider with the face.
    public static func pillSize(expanded: Bool, face: Bool = false) -> CGSize {
        CGSize(width: expanded ? expandedWidth : collapsed.width + (face ? faceExtra : 0), height: collapsed.height)
    }

    /// The widest the pill gets while it shows a line; longer text is cut
    /// with "…" (the whole line is in its tooltip).
    public static let maxLineWidth: CGFloat = 460
    /// Inside the pill, a line starts after this inset (the field's own).
    public static let lineInset: CGFloat = 14
    /// The glyph before a line (microphone, dots, check) and its gap.
    public static let lineGlyph: CGFloat = 20

    /// The pill's width while it shows a line of `textWidth` points, with
    /// or without a glyph before it and `trailing` points after it (the
    /// Restart button): never narrower than the collapsed pill, so the
    /// compact listening form is the collapsed pill; at most maxLineWidth.
    public static func lineWidth(forText textWidth: CGFloat, glyph: Bool, trailing: CGFloat = 0,
                                 face: Bool = false) -> CGFloat {
        let w = lineInset + (glyph ? lineGlyph : 0) + textWidth + trailing + lineInset
        return min(max(w.rounded(.up), pillSize(expanded: false, face: face).width), maxLineWidth)
    }

    /// The confirm prompt attached above the pill.
    public static let confirmSize = CGSize(width: 340, height: 62)

    /// The panel's size: a pill of `pillWidth`, whatever sits above it (the
    /// confirm prompt; nil when nothing), and the margin all round.
    /// `pillHeight` is taller than the collapsed pill only while it shows
    /// a reply of more than one line (ReplyFit).
    public static func panelSize(pillWidth: CGFloat, above: CGSize?, pillHeight: CGFloat = collapsed.height) -> CGSize {
        let width = max(pillWidth, above?.width ?? 0)
        let height = max(pillHeight, collapsed.height) + (above.map { aboveGap + $0.height } ?? 0)
        return CGSize(width: width + 2 * margin, height: height + 2 * margin)
    }

    public static func panelSize(expanded: Bool, above: CGSize?) -> CGSize {
        panelSize(pillWidth: pillSize(expanded: expanded).width, above: above)
    }

    /// The panel frame for an anchor: the anchor is the pill's bottom
    /// centre, so the pill grows sideways and the prompt upward.
    public static func panelFrame(anchor: CGPoint, pillWidth: CGFloat, above: CGSize?,
                                  pillHeight: CGFloat = collapsed.height) -> CGRect {
        let size = panelSize(pillWidth: pillWidth, above: above, pillHeight: pillHeight)
        return CGRect(x: (anchor.x - size.width / 2).rounded(), y: (anchor.y - margin).rounded(),
                      width: size.width, height: size.height)
    }

    public static func panelFrame(anchor: CGPoint, expanded: Bool, above: CGSize?) -> CGRect {
        panelFrame(anchor: anchor, pillWidth: pillSize(expanded: expanded).width, above: above)
    }

    /// The default anchor: bottom centre of the visible frame (which
    /// already excludes the Dock), a little above it.
    public static func defaultAnchor(visible: CGRect) -> CGPoint {
        CGPoint(x: visible.midX.rounded(), y: (visible.minY + 14).rounded())
    }

    /// Moves `frame` fully inside the visible frame it overlaps most (or the
    /// nearest one when it overlaps none). Unchanged when already inside.
    public static func clamp(_ frame: CGRect, to screens: [CGRect]) -> CGRect {
        guard !screens.isEmpty else { return frame }
        func overlap(_ s: CGRect) -> CGFloat {
            let i = s.intersection(frame)
            return i.isNull ? 0 : i.width * i.height
        }
        func distance(_ s: CGRect) -> CGFloat {
            let dx = max(s.minX - frame.midX, 0, frame.midX - s.maxX)
            let dy = max(s.minY - frame.midY, 0, frame.midY - s.maxY)
            return dx * dx + dy * dy
        }
        let best = screens.max { a, b in
            let oa = overlap(a), ob = overlap(b)
            return oa != ob ? oa < ob : distance(a) > distance(b)
        }!
        var r = frame
        r.origin.x = min(max(r.minX, best.minX), best.maxX - r.width)
        r.origin.y = min(max(r.minY, best.minY), best.maxY - r.height)
        return r
    }

    /// The anchor for a clamped panel frame (the inverse of panelFrame).
    public static func anchor(ofPanel frame: CGRect) -> CGPoint {
        CGPoint(x: frame.midX.rounded(), y: (frame.minY + margin).rounded())
    }
}

/// Whether the pill is shown, and whether the "how to bring it back" hint
/// was already given (it is given once).
public struct PillVisibility: Equatable, Sendable {
    public private(set) var shown: Bool
    public private(set) var hintGiven: Bool

    public static let hint = "Pill hidden. It comes back while you speak; ⌥Space brings it back."

    public init(shown: Bool = true, hintGiven: Bool = false) {
        self.shown = shown
        self.hintGiven = hintGiven
    }

    /// Hides the pill. Returns the hint to show, the first time only.
    public mutating func hide() -> String? {
        shown = false
        if hintGiven { return nil }
        hintGiven = true
        return PillVisibility.hint
    }

    public mutating func show() { shown = true }
}

/// What a click (a press and release without dragging) on the pill does.
public enum PillClick: Equatable, Sendable {
    /// On the DRY / REAL badge: switch the mode, through the same paths as
    /// the menu (Real input is still checked for permissions there).
    case toggleMode
    /// Elsewhere on a collapsed pill: expand and focus the field.
    case expand
    case none

    /// `badge` is the badge's frame in the same coordinates as `point`; it
    /// is taken a little larger, as the badge is small.
    public static func at(_ point: CGPoint, badge: CGRect, expanded: Bool) -> PillClick {
        if badge.insetBy(dx: -4, dy: -6).contains(point) { return .toggleMode }
        return expanded ? .none : .expand
    }
}

/// What the pill shows: the field (placeholder or typed text) or a line
/// about a request (listening, the words heard, the outcome, working,
/// done, failed, a notice, the engine being down). There is one pill: the
/// line is shown in it, never in a second window.
public enum PillFace: Equatable, Sendable {
    case field
    case line
    /// An answer from Reflex, in the grown pill.
    case reply

    /// Typing always wins (the line or reply comes back when the field
    /// closes); then a reply, then a line or the engine being down.
    public static func of(editing: Bool, hasReply: Bool = false, hasLine: Bool, engineDown: Bool) -> PillFace {
        if editing { return .field }
        if hasReply { return .reply }
        return hasLine || engineDown ? .line : .field
    }
}

/// Whether the pill is on screen, and in which role.
public enum PillPresence: Equatable, Sendable {
    /// Not on screen.
    case hidden
    /// Shown by the user (Show request pill): always on screen.
    case pinned
    /// The pill is hidden and the field was opened on its own (Edit last
    /// transcript): expanded, near the top of the screen.
    case popUp
    /// The pill is hidden, but a request has something to show (speaking,
    /// its result, a notice, a confirm prompt): the same pill comes back,
    /// compact, at its last spot, and leaves again when nothing is left.
    case transient

    public static func of(pinned: Bool, popUpOpen: Bool, hasLine: Bool, confirmOpen: Bool) -> PillPresence {
        if pinned { return .pinned }
        if popUpOpen { return .popUp }
        return hasLine || confirmOpen ? .transient : .hidden
    }

    /// Placed at the saved anchor (the pop-up sits near the top instead).
    public var atAnchor: Bool { self == .pinned || self == .transient }
}

/// The close button (the x at the pill's top-left): shown exactly while
/// the pointer is over the pill or over the button itself, and never
/// during a drag. The view asks this with the real pointer location every
/// time something changes (pointer moves, enters or leaves, the pill
/// resizes or moves, appears or hides, the app deactivates), so no lost
/// "exited" event can leave it on.
public enum HoverClose {
    /// All in the same coordinates. `available`: the pill offers the
    /// button at all (pinned; not a transient pill, not while hiding).
    public static func visible(pointer: CGPoint, pill: CGRect, button: CGRect, dragging: Bool,
                               available: Bool = true) -> Bool {
        guard available, !dragging else { return false }
        return pill.contains(pointer) || button.contains(pointer)
    }
}
