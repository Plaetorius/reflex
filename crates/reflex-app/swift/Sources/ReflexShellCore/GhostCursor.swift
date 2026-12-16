// Reflex's own cursor, without AppKit: where a `pointer` target is on
// screen, where the cursor's tip goes on it, the glide's path and timing,
// the press pulse, the label, and when it fades. The cursor is drawn by the
// shell only: it never moves the real pointer and never posts an event.

import CoreGraphics
import Foundation
import ReflexProtocol

public enum ScreenSpace {
    /// A rect from the engine's space (origin at the top-left of the main
    /// display, y down) in AppKit's (origin at the bottom-left of the main
    /// display, y up). `mainHeight` is the main display's height. Other
    /// displays are in the same global space in both, so this holds for
    /// every display.
    public static func appKit(_ r: CGRect, mainHeight: CGFloat) -> CGRect {
        CGRect(x: r.minX, y: mainHeight - r.maxY, width: r.width, height: r.height)
    }

    /// `p` moved onto the nearest of `screens` (unchanged when on one).
    public static func clamp(_ p: CGPoint, to screens: [CGRect]) -> CGPoint {
        guard !screens.isEmpty, !screens.contains(where: { $0.contains(p) }) else { return p }
        func nearest(in s: CGRect) -> CGPoint {
            CGPoint(x: min(max(p.x, s.minX), s.maxX - 1), y: min(max(p.y, s.minY), s.maxY - 1))
        }
        func d2(_ q: CGPoint) -> CGFloat { (q.x - p.x) * (q.x - p.x) + (q.y - p.y) * (q.y - p.y) }
        return screens.map(nearest).min { d2($0) < d2($1) }!
    }
}

public enum GhostCursor {
    /// Glide timing: longer for longer trips, within these bounds.
    public static let minGlide: Double = 0.16
    public static let maxGlide: Double = 0.28
    public static let fadeIn: Double = 0.12
    /// The press pulse after arriving.
    public static let pulse: Double = 0.28
    /// How long it stays after the last target, then fades.
    public static let linger: Double = 1.1
    public static let fadeOut: Double = 0.22
    /// A label longer than this is cut with "…".
    public static let maxLabel = 28

    /// Where the tip goes on a target (AppKit space): the centre for a
    /// press or click; for typing and focus, just inside the left of a
    /// wide field, where the caret is.
    public static func tip(of frame: CGRect, action: PointerAction) -> CGPoint {
        switch action {
        case .press, .click:
            return CGPoint(x: frame.midX, y: frame.midY)
        case .type, .focus:
            return CGPoint(x: frame.minX + min(14, frame.width / 2), y: frame.midY)
        }
    }

    /// The target's tip on screen: converted, then kept on a display.
    public static func tip(of t: PointerTarget, mainHeight: CGFloat, screens: [CGRect]) -> CGPoint {
        let r = ScreenSpace.appKit(CGRect(x: t.x, y: t.y, width: t.w, height: t.h), mainHeight: mainHeight)
        return ScreenSpace.clamp(tip(of: r, action: t.action), to: screens)
    }

    /// The label to show: the engine's, trimmed and cut; nil when empty.
    public static func label(_ t: PointerTarget) -> String? {
        let s = (t.label ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            .components(separatedBy: .newlines).joined(separator: " ")
        guard !s.isEmpty else { return nil }
        return s.count > maxLabel ? String(s.prefix(maxLabel - 1)) + "…" : s
    }

    /// The glide's length in time for a trip of `distance` points; 0 when
    /// motion is reduced or it is already there.
    public static func glideDuration(distance: CGFloat, reduced: Bool) -> Double {
        if reduced || distance < 2 { return 0 }
        return min(max(0.15 + Double(distance) / 5000, minGlide), maxGlide)
    }

    /// One glide: ease-out along a slight arc that bows upward.
    public struct Glide: Equatable, Sendable {
        public let from: CGPoint
        public let to: CGPoint
        public let duration: Double
        public let control: CGPoint

        public init(from: CGPoint, to: CGPoint, reduced: Bool) {
            self.from = from
            self.to = to
            let dx = to.x - from.x, dy = to.y - from.y
            let d = (dx * dx + dy * dy).squareRoot()
            duration = GhostCursor.glideDuration(distance: d, reduced: reduced)
            let mid = CGPoint(x: (from.x + to.x) / 2, y: (from.y + to.y) / 2)
            guard d > 0 else {
                control = mid
                return
            }
            // The normal that points up (or right on a vertical trip).
            var n = CGPoint(x: -dy / d, y: dx / d)
            if n.y < 0 || (n.y == 0 && n.x < 0) { n = CGPoint(x: -n.x, y: -n.y) }
            let bow = min(d * 0.12, 48)
            control = CGPoint(x: mid.x + n.x * bow, y: mid.y + n.y * bow)
        }

        /// The tip `t` seconds in (a quadratic Bézier on eased time).
        public func position(at t: Double) -> CGPoint {
            guard duration > 0 else { return to }
            let u = CGFloat(Motion.easeOut(t / duration))
            let a = (1 - u) * (1 - u), b = 2 * (1 - u) * u, c = u * u
            return CGPoint(x: a * from.x + b * control.x + c * to.x,
                           y: a * from.y + b * control.y + c * to.y)
        }

        public func done(at t: Double) -> Bool { t >= duration }
    }

    /// The press pulse `t` seconds after arriving: a ring's scale (1 to
    /// 2.4) and alpha (to 0), and the cursor's own squeeze (down to 0.86
    /// and back). Nil when over. Reduced: a short steady ring, no squeeze.
    public static func pulse(at t: Double, reduced: Bool) -> (ring: CGFloat, alpha: CGFloat, squeeze: CGFloat)? {
        guard t >= 0, t < pulse else { return nil }
        let u = t / pulse
        if reduced { return (1.4, 0.5, 1) }
        let ring = CGFloat(1 + 1.4 * Motion.easeOut(u))
        let alpha = CGFloat(0.85 * (1 - u))
        let squeeze = CGFloat(1 - 0.14 * sin(u * .pi))
        return (ring, alpha, squeeze)
    }

    /// The cursor's alpha: fades in while it glides, stays, then fades out
    /// `linger` after it arrived. `sinceShown` is from its first appearance,
    /// `sinceArrived` from its last arrival (nil while gliding).
    public static func alpha(sinceShown: Double, sinceArrived: Double?) -> CGFloat {
        let fadeInA = CGFloat(min(max(sinceShown / fadeIn, 0), 1))
        guard let a = sinceArrived else { return fadeInA }
        let out = (a - linger) / fadeOut
        return min(fadeInA, CGFloat(1 - min(max(out, 0), 1)))
    }

    /// Whether it is gone (faded out).
    public static func gone(sinceArrived: Double) -> Bool { sinceArrived >= linger + fadeOut }
}
