// Show-me over several steps ("show me how …"), without AppKit: the small
// numbered badge ("2/3") beside the label, and the short arrow from the
// previous element to the new one when the next `annotate` arrives while
// one is shown, with its timing (drawn in, held, faded with the old ring).
// The window (ReflexShell's GhostCursorWindow) draws what this says.
// Drawing only: nothing here presses or sends anything. A menu command
// (`annotate_menu`) never comes here: it stays text in the pill.
//
// Space is AppKit's (y up).

import CoreGraphics
import Foundation

public enum StepBadge {
    public static let height: CGFloat = 20
    /// Between the label and the badge.
    public static let gap: CGFloat = 4
    /// Between the ball and the label (or the badge without a label).
    public static let ballGap: CGFloat = 7
    /// Kept this far inside the drawn area.
    public static let inset: CGFloat = 4

    /// "2/3"; nil without a step, for a single step, or a step out of range.
    public static func text(step: Int?, total: Int?) -> String? {
        guard let step, let total, total > 1, (1...total).contains(step) else { return nil }
        return "\(step)/\(total)"
    }

    /// The badge's size for its text's width: a circle for one digit each
    /// side, a capsule when wider.
    public static func size(textWidth: CGFloat) -> CGSize {
        CGSize(width: max(height + 6, textWidth.rounded(.up) + 14), height: height)
    }

    /// The label's and the badge's boxes, side by side (label first) beside
    /// the ball: on its right, on its left when there is no room, and kept
    /// inside `bounds` either way. Without a label, the badge alone.
    public static func layout(label: CGSize?, badge: CGSize, ball: CGPoint, radius: CGFloat,
                              bounds: CGRect) -> (label: CGRect?, badge: CGRect) {
        let area = bounds.insetBy(dx: inset, dy: inset)
        let labelW = label.map { min($0.width, max(area.width - badge.width - gap, 0)) }
        let groupW = (labelW.map { $0 + gap } ?? 0) + badge.width
        var x = ball.x + radius + ballGap
        if x + groupW > area.maxX { x = ball.x - radius - ballGap - groupW }
        x = min(max(x, area.minX), max(area.maxX - groupW, area.minX))
        let h = max(label?.height ?? 0, badge.height)
        var y = ball.y - h / 2
        y = min(max(y, area.minY), max(area.maxY - h, area.minY))
        var labelRect: CGRect?
        var bx = x
        if let label, let labelW {
            labelRect = CGRect(x: x, y: y + (h - label.height) / 2, width: labelW, height: label.height)
            bx = x + labelW + gap
        }
        let badgeRect = CGRect(x: bx, y: y + (h - badge.height) / 2, width: badge.width, height: badge.height)
        return (labelRect, badgeRect)
    }
}

/// The arrow from the element shown to the next one: from just outside the
/// old element's ring to just outside the new one's, along the line between
/// their centres.
public struct StepArrow: Equatable, Sendable {
    public let start: CGPoint
    public let end: CGPoint

    /// How far outside each element the arrow stops (the ring is drawn 4 pt
    /// outside it).
    public static let gap: CGFloat = 10
    /// Shorter than this, no arrow (the elements touch or nearly).
    public static let minLength: CGFloat = 18
    /// The head's wings, length and half-angle.
    public static let headLength: CGFloat = 9
    public static let headAngle: CGFloat = .pi / 6.5

    /// Nil when the elements overlap or are too close, or when either
    /// element or either end is outside `within` (the display's visible
    /// part: never at the menu bar or the Dock).
    public init?(from old: CGRect, to new: CGRect, within: CGRect) {
        guard within.contains(CGPoint(x: old.midX, y: old.midY)),
              within.contains(CGPoint(x: new.midX, y: new.midY)) else { return nil }
        let a = old.insetBy(dx: -StepArrow.gap, dy: -StepArrow.gap)
        let b = new.insetBy(dx: -StepArrow.gap, dy: -StepArrow.gap)
        guard !a.intersects(b) else { return nil }
        let ca = CGPoint(x: a.midX, y: a.midY), cb = CGPoint(x: b.midX, y: b.midY)
        let s = StepArrow.edge(of: a, toward: cb)
        let e = StepArrow.edge(of: b, toward: ca)
        guard hypot(e.x - s.x, e.y - s.y) >= StepArrow.minLength,
              within.contains(s), within.contains(e) else { return nil }
        start = s
        end = e
    }

    public init(start: CGPoint, end: CGPoint) {
        self.start = start
        self.end = end
    }

    public var length: CGFloat { hypot(end.x - start.x, end.y - start.y) }

    /// Where the line from `r`'s centre toward `p` leaves `r`.
    public static func edge(of r: CGRect, toward p: CGPoint) -> CGPoint {
        let c = CGPoint(x: r.midX, y: r.midY)
        let dx = p.x - c.x, dy = p.y - c.y
        guard dx != 0 || dy != 0 else { return c }
        let tx = dx == 0 ? CGFloat.infinity : (r.width / 2) / abs(dx)
        let ty = dy == 0 ? CGFloat.infinity : (r.height / 2) / abs(dy)
        let t = min(tx, ty)
        return CGPoint(x: c.x + dx * t, y: c.y + dy * t)
    }

    /// The tip once drawn this far (0…1).
    public func tip(at u: CGFloat) -> CGPoint {
        let u = min(max(u, 0), 1)
        return CGPoint(x: start.x + (end.x - start.x) * u, y: start.y + (end.y - start.y) * u)
    }

    /// The head's two wing ends at `tip`, pointing along the arrow.
    public func wings(at tip: CGPoint) -> (CGPoint, CGPoint) {
        let angle = atan2(end.y - start.y, end.x - start.x)
        let l = min(StepArrow.headLength, length * 0.6)
        func wing(_ a: CGFloat) -> CGPoint {
            CGPoint(x: tip.x - l * cos(angle + a), y: tip.y - l * sin(angle + a))
        }
        return (wing(StepArrow.headAngle), wing(-StepArrow.headAngle))
    }
}

/// When the arrow and the old ring show: drawn in, held, then faded
/// together. With motion reduced it is not drawn in, only shown and faded.
public enum StepArrowTiming {
    public static let drawIn: Double = 0.3
    public static let fadeFrom: Double = 1.1
    public static let end: Double = 1.5

    /// How much of the arrow is drawn.
    public static func progress(since: Double, reduced: Bool) -> CGFloat {
        if reduced { return 1 }
        return CGFloat(min(max(since / drawIn, 0), 1))
    }

    /// The arrow's and the old ring's alpha.
    public static func alpha(since: Double) -> CGFloat {
        if since <= fadeFrom { return 1 }
        return CGFloat(max(0, 1 - (since - fadeFrom) / (end - fadeFrom)))
    }

    /// Still something to draw.
    public static func animating(since: Double) -> Bool { since < end }
}
