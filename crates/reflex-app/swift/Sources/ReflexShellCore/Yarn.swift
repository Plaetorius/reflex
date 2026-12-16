// Reflex's yarn ball, without AppKit: the loose strand that trails from it
// (a short chain of points that follows the ball with lag), how far the
// ball has rolled, and the little moves it makes on a target (a pat, a
// wiggle, a nudge). The window (ReflexShell's GhostCursorWindow) only draws
// them. Space is AppKit's: y up, so gravity pulls toward -y.

import CoreGraphics
import Foundation
import ReflexProtocol

/// The strand: `count` points, the first held at the ball's centre, each
/// `segment` from the last (so its length never changes). Verlet steps with
/// light damping and gravity; a floor at the ball's bottom so that, at rest,
/// the strand lies beside the ball as on a table instead of hanging down
/// like a yo-yo. Arrays are allocated once and mutated in place.
public struct YarnString: Equatable, Sendable {
    public static let count = 12
    public static let length: CGFloat = 50

    public private(set) var points: [CGPoint]
    private var previous: [CGPoint]
    public let segment: CGFloat
    /// How far below the head the floor is (the ball's radius).
    public let floorDepth: CGFloat
    /// Points per second squared, toward -y.
    public var gravity: CGFloat = 1500
    /// Velocity kept per 1/60 s in the air (light damping).
    public var damping: CGFloat = 0.94
    /// Horizontal velocity kept per 1/60 s while lying on the floor.
    public var friction: CGFloat = 0.6
    /// True once nothing moves: stepping stops until the head moves.
    public private(set) var atRest = false
    private var quiet = 0
    /// The side it trails on (-1 left, +1 right): behind the ball's last
    /// sideways move. On the floor it always lies on this side.
    public private(set) var side: CGFloat

    /// A strand lying on the floor, trailing to `side` (-1 left, +1 right)
    /// from a ball at `head`, with a slight curl.
    public init(head: CGPoint, side: CGFloat = -1, floorDepth: CGFloat) {
        let n = YarnString.count
        segment = YarnString.length / CGFloat(n - 1)
        self.floorDepth = max(floorDepth, 0)
        let s: CGFloat = side < 0 ? -1 : 1
        self.side = s
        var pts = [CGPoint](repeating: head, count: n)
        for i in 1..<n {
            let f = CGFloat(i)
            // Out and down, then along the floor with a small lift at the end.
            pts[i] = CGPoint(x: head.x + s * segment * f * 0.9,
                             y: head.y - min(self.floorDepth, segment * f) + max(0, f - CGFloat(n) + 3) * 1.5)
        }
        points = pts
        previous = pts
        YarnString.constrain(&points, head: head, segment: segment, floor: head.y - self.floorDepth, side: s)
        previous = points
    }

    /// Total length along the chain.
    public var totalLength: CGFloat {
        var sum: CGFloat = 0
        for i in 1..<points.count { sum += hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y) }
        return sum
    }

    /// One step of `dt` seconds with the head (the ball's centre) at `head`.
    /// Safe for any dt (0, negative, huge, NaN): it is clamped, and a zero
    /// step only re-applies the constraints. A fast head is followed in
    /// substeps of at most half a segment, so the strand trails along the
    /// path instead of folding over.
    public mutating func step(head: CGPoint, dt: Double) {
        guard head.x.isFinite, head.y.isFinite else { return }
        let start = points[0]
        let moved = head != start
        if atRest && !moved { return }
        if moved { atRest = false; quiet = 0 }
        let h = dt.isFinite ? min(max(dt, 0), 1.0 / 20) : 0
        let dx = head.x - start.x, dy = head.y - start.y
        if abs(dx) > 0.2, abs(dx) > 0.25 * abs(dy) { side = dx > 0 ? -1 : 1 }
        let d = (dx * dx + dy * dy).squareRoot()
        let n = max(1, min(24, Int((d / (segment * 0.5)).rounded(.up))))
        var maxMove: CGFloat = 0
        for k in 1...n {
            let f = CGFloat(k) / CGFloat(n)
            maxMove = substep(head: CGPoint(x: start.x + dx * f, y: start.y + dy * f), h: CGFloat(h / Double(n)))
        }
        if h > 0 && !moved && maxMove < 0.03 {
            quiet += 1
            if quiet >= 8 {
                atRest = true
                previous = points
            }
        } else {
            quiet = 0
        }
    }

    /// One Verlet substep; returns how far the strand moved.
    private mutating func substep(head: CGPoint, h: CGFloat) -> CGFloat {
        let frames = h * 60
        let keep = pow(damping, frames)
        let slide = pow(friction, frames)
        let floor = head.y - floorDepth
        points[0] = head
        previous[0] = head
        for i in 1..<points.count {
            let p = points[i]
            var vx = (p.x - previous[i].x) * keep
            let vy = (p.y - previous[i].y) * keep
            if p.y <= floor + 0.05 { vx *= slide }
            previous[i] = p
            points[i] = CGPoint(x: p.x + vx, y: p.y + vy - gravity * h * h)
        }
        YarnString.constrain(&points, head: head, segment: segment, floor: floor, side: side)
        var maxMove: CGFloat = 0
        for i in 1..<points.count {
            maxMove = max(maxMove, abs(points[i].x - previous[i].x) + abs(points[i].y - previous[i].y))
        }
        return maxMove
    }

    /// How much each joint near the tail likes to turn upward (radians):
    /// a slack strand ends in a small curl, a pulled one goes straight.
    static let curl: CGFloat = 0.5
    static let curlStiffness: CGFloat = 0.3

    /// Follow the leader: each point is put back exactly `segment` from the
    /// one before, toward where it was (bent a little toward its curl);
    /// never below the floor.
    private static func constrain(_ pts: inout [CGPoint], head: CGPoint, segment: CGFloat, floor: CGFloat,
                                  side trail: CGFloat) {
        pts[0] = head
        let n = pts.count
        for i in 1..<n {
            let a = pts[i - 1]
            var dx = pts[i].x - a.x, dy = pts[i].y - a.y
            var d = (dx * dx + dy * dy).squareRoot()
            if !(d > 1e-6) {
                dx = 0; dy = -1; d = 1
            }
            dx /= d; dy /= d
            if i >= 2 {
                // The last segment's direction, turned upward by this
                // joint's curl (more toward the tail).
                let b = pts[i - 2]
                var ux = a.x - b.x, uy = a.y - b.y
                let ul = (ux * ux + uy * uy).squareRoot()
                if ul > 1e-6 {
                    ux /= ul; uy /= ul
                    // Only the last few joints curl.
                    let w = max(0, CGFloat(i - (n - 5)) / 4)
                    let side: CGFloat = ux < -0.3 ? -1 : (ux > 0.3 ? 1 : trail)
                    let turn = curl * w * w * side
                    let cx = ux * cos(turn) - uy * sin(turn), cy = ux * sin(turn) + uy * cos(turn)
                    dx += (cx - dx) * curlStiffness
                    dy += (cy - dy) * curlStiffness
                    let l = (dx * dx + dy * dy).squareRoot()
                    if l > 1e-6 { dx /= l; dy /= l } else { dx = cx; dy = cy }
                }
            }
            var p = CGPoint(x: a.x + dx * segment, y: a.y + dy * segment)
            if p.y < floor {
                // On the floor, still `segment` from the last point.
                let rise = max(min(a.y - floor, segment), 0)
                let run = (segment * segment - rise * rise).squareRoot()
                p = CGPoint(x: a.x + trail * run, y: a.y - rise)
            }
            pts[i] = p
        }
    }

    /// The strand at rest beside a ball at `head` (the still form for
    /// reduced motion): laid out, then settled.
    public static func resting(head: CGPoint, side: CGFloat = -1, floorDepth: CGFloat) -> YarnString {
        // Rolled in a short way from its trailing side, then left to settle,
        // so it lies as it would after a real roll.
        let sgn: CGFloat = side < 0 ? -1 : 1
        let start = CGPoint(x: head.x + sgn * 40, y: head.y)
        var s = YarnString(head: start, side: side, floorDepth: floorDepth)
        for k in 1...24 {
            let f = CGFloat(k) / 24
            s.step(head: CGPoint(x: start.x + (head.x - start.x) * f, y: head.y), dt: 1.0 / 120)
        }
        for _ in 0..<600 where !s.atRest { s.step(head: head, dt: 1.0 / 120) }
        return s
    }
}

/// One moment of the ball's own move on a target: a squash (scale about
/// its bottom), a lift, a tilt and a sideways shift.
public struct YarnPose: Equatable, Sendable {
    public var scaleX: CGFloat = 1
    public var scaleY: CGFloat = 1
    /// Points up from where it rests.
    public var lift: CGFloat = 0
    /// Radians, counterclockwise.
    public var tilt: CGFloat = 0
    /// Points to the right.
    public var shift: CGFloat = 0

    public init(scaleX: CGFloat = 1, scaleY: CGFloat = 1, lift: CGFloat = 0, tilt: CGFloat = 0, shift: CGFloat = 0) {
        self.scaleX = scaleX
        self.scaleY = scaleY
        self.lift = lift
        self.tilt = tilt
        self.shift = shift
    }
}

public enum Yarn {
    /// The ball's radius, in points.
    public static let radius: CGFloat = 8

    /// The roll after moving from `from` to `to`: distance over radius,
    /// clockwise (negative) when it goes right, as a ball rolling on a
    /// floor would.
    public static func roll(_ angle: CGFloat, from: CGPoint, to: CGPoint, radius: CGFloat = Yarn.radius) -> CGFloat {
        let dx = to.x - from.x, dy = to.y - from.y
        let d = (dx * dx + dy * dy).squareRoot()
        guard d.isFinite, radius > 0 else { return angle }
        let sign: CGFloat = dx < 0 ? 1 : -1
        let a = angle + sign * d / radius
        // Kept small so it never loses precision on a long session.
        return a.truncatingRemainder(dividingBy: 2 * .pi)
    }

    /// A press or click: a quick pat, as if tapped by a paw.
    public static let pat: Double = 0.34
    /// Typing: a gentle wiggle in place.
    public static let wiggle: Double = 0.5
    /// Focus: a soft nudge.
    public static let nudge: Double = 0.3

    public static func duration(_ action: PointerAction) -> Double {
        switch action {
        case .press, .click: return pat
        case .type: return wiggle
        case .focus: return nudge
        }
    }

    /// The ball's move `t` seconds after arriving for `action`; nil when it
    /// is over (or before it starts). Reduced: no move at all.
    public static func pose(_ action: PointerAction, at t: Double, reduced: Bool) -> YarnPose? {
        let d = duration(action)
        guard !reduced, t.isFinite, t >= 0, t < d else { return nil }
        let u = t / d
        switch action {
        case .press, .click:
            // Squashed flat by the pat (first quarter), then a small hop up
            // with a slight stretch, and down to rest.
            if u < 0.25 {
                let k = CGFloat(sin(u / 0.25 * .pi)) * 0.24
                return YarnPose(scaleX: 1 + k * 0.8, scaleY: 1 - k)
            }
            let v = (u - 0.25) / 0.75
            let hop = CGFloat(sin(v * .pi))
            let stretch = CGFloat(sin(min(v / 0.5, 1) * .pi)) * 0.07
            return YarnPose(scaleX: 1 - stretch * 0.6, scaleY: 1 + stretch, lift: 4 * hop)
        case .type:
            // Rocks side to side, dying out.
            let env = CGFloat(1 - u)
            let w = CGFloat(sin(u * 3 * 2 * .pi))
            return YarnPose(tilt: 0.28 * env * w, shift: 1.4 * env * w)
        case .focus:
            // Leans in a little and back.
            let k = CGFloat(sin(u * .pi))
            return YarnPose(scaleX: 1 + 0.06 * k, scaleY: 1 - 0.04 * k, shift: 2.5 * k)
        }
    }
}
