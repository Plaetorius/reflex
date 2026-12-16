// The request pill's geometry and visibility, without AppKit: its sizes
// collapsed and expanded, where the panel goes for a saved anchor, keeping
// it on a screen, and the one-time hint when it is hidden.

import CoreGraphics

public enum PillGeometry {
    /// Collapsed: a small capsule.
    public static let collapsed = CGSize(width: 168, height: 30)
    /// Expanded while typing: wider, never taller than one line.
    public static let expandedWidth: CGFloat = 320
    /// The result line above the pill.
    public static let resultHeight: CGFloat = 24
    public static let resultGap: CGFloat = 5
    /// Room around the pill for the close button and the shadow.
    public static let margin: CGFloat = 8

    /// The pill's own size.
    public static func pillSize(expanded: Bool) -> CGSize {
        CGSize(width: expanded ? expandedWidth : collapsed.width, height: collapsed.height)
    }

    /// The widest the result line gets; longer text is cut with "…" (the
    /// whole line is in its tooltip).
    public static let maxResultWidth: CGFloat = 460

    /// The result line's width for text of `textWidth` points: at least the
    /// expanded pill's width, at most maxResultWidth.
    public static func resultWidth(forText textWidth: CGFloat) -> CGFloat {
        min(max((textWidth + 24).rounded(.up), expandedWidth), maxResultWidth)
    }

    /// The confirm prompt attached above the pill.
    public static let confirmSize = CGSize(width: 340, height: 62)

    /// The panel's size: the pill, the result line above it when shown
    /// (`resultWidth`, nil when none), and the margin all round.
    public static func panelSize(expanded: Bool, resultWidth: CGFloat?) -> CGSize {
        panelSize(expanded: expanded, above: resultWidth.map { CGSize(width: $0, height: resultHeight) })
    }

    /// The panel's size with whatever sits above the pill (the result line
    /// or the confirm prompt), nil when nothing.
    public static func panelSize(expanded: Bool, above: CGSize?) -> CGSize {
        let pill = pillSize(expanded: expanded)
        let width = max(pill.width, above?.width ?? 0)
        let height = pill.height + (above.map { resultGap + $0.height } ?? 0)
        return CGSize(width: width + 2 * margin, height: height + 2 * margin)
    }

    /// The panel frame for an anchor: the anchor is the pill's bottom
    /// centre, so the pill grows sideways and the result line upward.
    public static func panelFrame(anchor: CGPoint, expanded: Bool, resultWidth: CGFloat?) -> CGRect {
        panelFrame(anchor: anchor, expanded: expanded,
                   above: resultWidth.map { CGSize(width: $0, height: resultHeight) })
    }

    public static func panelFrame(anchor: CGPoint, expanded: Bool, above: CGSize?) -> CGRect {
        let size = panelSize(expanded: expanded, above: above)
        return CGRect(x: (anchor.x - size.width / 2).rounded(), y: (anchor.y - margin).rounded(),
                      width: size.width, height: size.height)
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

    public static let hint = "Pill hidden. ⌥Space or the menu brings it back."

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
