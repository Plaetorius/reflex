// The yarn ball tied to the cat, without AppKit. While the pill is shown,
// one end of the string is held at the cat's chin in the pill and the
// other is the ball: the first `pointer` of a run rolls the ball out from
// under the cat, later ones roll it on from where it is, and
// `pointer_hide` reels it back into the cat. With the pill hidden, or the
// target on another display than the pill, it falls back to the free ball
// with its short trailing tail (YarnString), which fades out where it is.
// The window (ReflexShell's GhostCursorWindow) feeds the clock and the
// cat's position and draws what this says.

import CoreGraphics
import Foundation
import ReflexProtocol

/// The string from the cat to the ball: a chain pinned at both ends, its
/// length a little more than the distance (slack that shrinks as the
/// distance grows, so it reads as taut-ish yarn with a soft sag, not a
/// rope pile), more points for longer strings (capped). Verlet steps with
/// gravity and damping, then forward and backward passes that put each
/// segment back to its length. Arrays are allocated once and mutated in
/// place.
public struct YarnLine: Equatable, Sendable {
    public static let minPoints = 8
    public static let maxPoints = 32

    /// Points for a string spanning `distance`: one more every 28 pt, within
    /// the bounds.
    public static func pointCount(distance: CGFloat) -> Int {
        guard distance.isFinite, distance > 0 else { return minPoints }
        return min(max(Int((distance / 28).rounded(.up)) + 6, minPoints), maxPoints)
    }

    /// The sag aimed for at `distance` (points): a little more for longer
    /// strings, but much less than in proportion.
    public static func sag(distance: CGFloat) -> CGFloat { 8 + 0.035 * max(distance, 0) }

    /// The string's length for `distance`: the distance plus the slack that
    /// gives about `sag` (a shallow catenary: L ≈ d + 8 s² / 3d), never more
    /// than 40 pt or 60% of the distance (so near the cat it stays short).
    public static func length(distance: CGFloat) -> CGFloat {
        let d = distance.isFinite ? max(distance, 0) : 0
        let s = sag(distance: d)
        let slack = min(8 * s * s / (3 * max(d, 1)), 40, 0.6 * d)
        return d + slack
    }

    public private(set) var points: [CGPoint]
    private var previous: [CGPoint]
    /// Points per second squared, toward -y.
    public var gravity: CGFloat = 900
    /// Velocity kept per 1/60 s.
    public var damping: CGFloat = 0.86
    public private(set) var atRest = false
    private var quiet = 0

    /// A string of `count` points (clamped to the bounds) straight from
    /// `anchor` to `ball`.
    public init(anchor: CGPoint, ball: CGPoint, count: Int) {
        let n = min(max(count, YarnLine.minPoints), YarnLine.maxPoints)
        var pts = [CGPoint](repeating: anchor, count: n)
        for i in 0..<n {
            let f = CGFloat(i) / CGFloat(n - 1)
            pts[i] = CGPoint(x: anchor.x + (ball.x - anchor.x) * f, y: anchor.y + (ball.y - anchor.y) * f)
        }
        points = pts
        previous = pts
    }

    /// The same shape with `count` points (for a longer trip), sampled along
    /// the chain.
    public mutating func resample(count: Int) {
        let n = min(max(count, YarnLine.minPoints), YarnLine.maxPoints)
        guard n != points.count else { return }
        var lengths = [CGFloat](repeating: 0, count: points.count)
        for i in 1..<points.count {
            lengths[i] = lengths[i - 1] + hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y)
        }
        let total = lengths[points.count - 1]
        var out = [CGPoint](repeating: points[0], count: n)
        var j = 1
        for i in 0..<n {
            let target = total * CGFloat(i) / CGFloat(n - 1)
            while j < points.count - 1 && lengths[j] < target { j += 1 }
            let span = lengths[j] - lengths[j - 1]
            let f = span > 1e-9 ? (target - lengths[j - 1]) / span : 0
            let a = points[j - 1], b = points[j]
            out[i] = CGPoint(x: a.x + (b.x - a.x) * f, y: a.y + (b.y - a.y) * f)
        }
        out[n - 1] = points[points.count - 1]
        points = out
        previous = out
        atRest = false
        quiet = 0
    }

    /// Total length along the chain.
    public var totalLength: CGFloat {
        var sum: CGFloat = 0
        for i in 1..<points.count { sum += hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y) }
        return sum
    }

    /// One step of `dt` seconds with the ends at `anchor` (the cat) and
    /// `ball`. The ends are always exactly there afterwards. Safe for any
    /// dt; a fast end is followed in substeps. `avoid` (the pill) is kept
    /// clear: a point that would sag into it rests on its edge instead.
    public mutating func step(anchor: CGPoint, ball: CGPoint, dt: Double, avoid: CGRect? = nil) {
        guard anchor.x.isFinite, anchor.y.isFinite, ball.x.isFinite, ball.y.isFinite else { return }
        let n = points.count
        let a0 = points[0], b0 = points[n - 1]
        let moved = a0 != anchor || b0 != ball
        if atRest && !moved { return }
        if moved { atRest = false; quiet = 0 }
        let h = dt.isFinite ? min(max(dt, 0), 1.0 / 20) : 0
        let seg0 = YarnLine.length(distance: hypot(ball.x - anchor.x, ball.y - anchor.y)) / CGFloat(n - 1)
        let jump = max(hypot(anchor.x - a0.x, anchor.y - a0.y), hypot(ball.x - b0.x, ball.y - b0.y))
        let subs = max(1, min(12, Int((jump / max(seg0 * 0.5, 2)).rounded(.up))))
        var maxMove: CGFloat = 0
        for k in 1...subs {
            let f = CGFloat(k) / CGFloat(subs)
            let a = CGPoint(x: a0.x + (anchor.x - a0.x) * f, y: a0.y + (anchor.y - a0.y) * f)
            let b = CGPoint(x: b0.x + (ball.x - b0.x) * f, y: b0.y + (ball.y - b0.y) * f)
            maxMove = substep(anchor: a, ball: b, h: CGFloat(h / Double(subs)), avoid: avoid)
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

    private mutating func substep(anchor: CGPoint, ball: CGPoint, h: CGFloat, avoid: CGRect?) -> CGFloat {
        let n = points.count
        let keep = pow(damping, h * 60)
        points[0] = anchor
        previous[0] = anchor
        points[n - 1] = ball
        previous[n - 1] = ball
        for i in 1..<(n - 1) {
            let p = points[i]
            let vx = (p.x - previous[i].x) * keep, vy = (p.y - previous[i].y) * keep
            previous[i] = p
            points[i] = CGPoint(x: p.x + vx, y: p.y + vy - gravity * h * h)
        }
        let seg = YarnLine.length(distance: hypot(ball.x - anchor.x, ball.y - anchor.y)) / CGFloat(n - 1)
        // Forward from the cat, back from the ball, twice; then halfway
        // between, so neither end's error piles up on one segment.
        for _ in 0..<2 {
            YarnLine.reach(&points, from: 0, to: n - 1, root: anchor, segment: seg)
            YarnLine.reach(&points, from: n - 1, to: 0, root: ball, segment: seg)
            if let avoid { for i in 1..<(n - 1) { points[i] = YarnTie.pushOut(points[i], of: avoid) } }
        }
        points[0] = anchor
        points[n - 1] = ball
        var maxMove: CGFloat = 0
        for i in 1..<(n - 1) {
            maxMove = max(maxMove, abs(points[i].x - previous[i].x) + abs(points[i].y - previous[i].y))
        }
        return maxMove
    }

    /// One reaching pass: `root` at index `from`, every next point
    /// `segment` from the one before, toward where it is.
    private static func reach(_ pts: inout [CGPoint], from: Int, to: Int, root: CGPoint, segment: CGFloat) {
        pts[from] = root
        let dir = to > from ? 1 : -1
        var i = from + dir
        while i != to + dir {
            let a = pts[i - dir]
            var dx = pts[i].x - a.x, dy = pts[i].y - a.y
            let d = (dx * dx + dy * dy).squareRoot()
            if d > 1e-6 {
                dx /= d; dy /= d
            } else {
                dx = 0; dy = -1
            }
            pts[i] = CGPoint(x: a.x + dx * segment, y: a.y + dy * segment)
            i += dir
        }
    }
}

/// Where the string leaves the pill: on the pill's edge next to the cat,
/// the edge facing the target, so it never runs over the pill's text or
/// buttons. The cat sits at the pill's leading (left) edge, so:
/// - a target to the left (more sideways than up or down): the left edge,
///   at mid-height;
/// - a target clearly above the pill (up, up-left, up-right): the top
///   edge, just above the cat;
/// - anything else (level to the right, or below): the bottom edge, just
///   below the cat, where the sag pulls the string away from the pill.
/// The string's points are kept out of the pill (`pushOut`), and the window
/// draws any part still over it under the pill.
public struct YarnTie: Equatable, Sendable {
    /// The string's end, just outside the pill.
    public let point: CGPoint
    /// The pill's frame, kept clear of the string.
    public let pill: CGRect

    public init(point: CGPoint, pill: CGRect) {
        self.point = point
        self.pill = pill
    }

    /// How far outside the edge the string starts.
    public static let gap: CGFloat = 1.5

    /// The tie for a target: `cat` is the cat's centre (all in the same
    /// space, y up).
    public static func toward(_ target: CGPoint, pill: CGRect, cat: CGPoint) -> YarnTie {
        YarnTie(point: exit(pill: pill, cat: cat, toward: target), pill: pill)
    }

    public static func exit(pill: CGRect, cat: CGPoint, toward t: CGPoint) -> CGPoint {
        let cx = min(max(cat.x, pill.minX + 4), pill.maxX - 4)
        let dx = t.x - cat.x, dy = t.y - cat.y
        if t.x < pill.minX && abs(dy) <= abs(dx) { return CGPoint(x: pill.minX - gap, y: pill.midY) }
        // Only a target clearly above the pill lifts the string off its top
        // edge; a level one would lie along it, so it hangs from the bottom.
        if dy >= pill.height { return CGPoint(x: cx, y: pill.maxY + gap) }
        return CGPoint(x: cx, y: pill.minY - gap)
    }

    /// `p` moved out of `r` to its nearest edge (unchanged when outside).
    public static func pushOut(_ p: CGPoint, of r: CGRect) -> CGPoint {
        guard r.contains(p) else { return p }
        let up = r.maxY - p.y, down = p.y - r.minY, left = p.x - r.minX, right = r.maxX - p.x
        let m = min(up, down, left, right)
        if m == up { return CGPoint(x: p.x, y: r.maxY + 0.5) }
        if m == down { return CGPoint(x: p.x, y: r.minY - 0.5) }
        if m == left { return CGPoint(x: r.minX - 0.5, y: p.y) }
        return CGPoint(x: r.maxX + 0.5, y: p.y)
    }
}

/// One run of the yarn ball: where it is, how it moves, when it is gone.
/// Pure: the caller passes the time, the cat's position (nil when the pill
/// is hidden), the real pointer and the displays.
public struct YarnPointer: Equatable, Sendable {
    /// Tied to the cat in the pill, or the free ball with its tail.
    public enum Mode: Equatable, Sendable { case tethered, free }
    public enum Phase: Equatable, Sendable { case hidden, rolling, arrived, reeling, fading }

    /// Reeling back into the cat on `pointer_hide`.
    public static let reel: Double = 0.4
    /// A tied ball waits for `pointer_hide`; if none comes by then, it reels
    /// back anyway.
    public static let tetherLinger: Double = 8

    public private(set) var mode: Mode = .free
    public private(set) var phase: Phase = .hidden
    public private(set) var position: CGPoint?
    /// The roll, in radians.
    public private(set) var angle: CGFloat = 0
    public private(set) var action: PointerAction = .click
    public private(set) var reduced = false
    /// Show-me: the ball stays at the target (no pat, no linger, no fade)
    /// until hidden.
    public private(set) var hold = false
    private var glide: GhostCursor.Glide?
    private var glideStart: Double = 0
    private var shownAt: Double = 0
    private var arrivedAt: Double?
    private var phaseStart: Double = 0
    private var reelFrom: CGPoint = .zero
    private var alphaAtHide: CGFloat = 1

    public init() {}

    /// What a tick shows.
    public struct Frame: Equatable, Sendable {
        public var position: CGPoint = .zero
        /// The ball's size (small right at the cat, as if it came from
        /// under it).
        public var scale: CGFloat = 1
        public var alpha: CGFloat = 0
        public var pose = YarnPose()
        /// Over: hide the window.
        public var gone = false
        /// Something moves with time: keep ticking. Else the caller may
        /// sleep until `wake`.
        public var animating = false
        public var wake: Double?

        public init() {}
    }

    /// Tied when the pill is shown and the target is on the pill's display
    /// (a window cannot be drawn across displays); else free.
    public static func mode(anchor: CGPoint?, target: CGPoint, screens: [CGRect]) -> Mode {
        guard let anchor else { return .free }
        guard !screens.isEmpty else { return .tethered }
        let a = screens.firstIndex { $0.contains(anchor) }
        let t = screens.firstIndex { $0.contains(target) }
        return a != nil && a == t ? .tethered : .free
    }

    /// Shown and not leaving: a new target rolls on from where it is.
    public var showing: Bool {
        position != nil && (phase == .rolling || phase == .arrived || phase == .reeling)
    }

    /// The display of the target: the run's display.
    /// `hold`: show-me (stays, nothing pressed). `pace`: the roll takes
    /// this times its usual time (SpeedMode.rollScale).
    public mutating func point(to target: CGPoint, action: PointerAction, anchor: CGPoint?, pointer: CGPoint,
                               screens: [CGRect], reduced: Bool, now: Double, hold: Bool = false, pace: Double = 1) {
        let wanted = YarnPointer.mode(anchor: anchor, target: target, screens: screens)
        let was = showing
        // A free run stays free (its tail is out); a tied one stays tied
        // while it can.
        mode = was && mode == .free ? .free : wanted
        self.reduced = reduced
        self.action = action
        self.hold = hold
        let from: CGPoint
        if was, let p = position {
            from = p
        } else if reduced {
            from = target
        } else if mode == .tethered, let anchor {
            from = anchor
        } else {
            from = pointer
        }
        if !was {
            shownAt = now
            angle = 0
        }
        let d = hypot(target.x - from.x, target.y - from.y)
        glide = GhostCursor.Glide(from: from, to: target,
                                  duration: GhostCursor.glideDuration(distance: d, reduced: reduced) * max(pace, 0))
        glideStart = now
        arrivedAt = nil
        position = from
        phase = .rolling
    }

    /// "Draw around": the loop pulls a held ball along to `p`, rolling it
    /// (YarnLoop). Only a held ball that has arrived; else nothing changes.
    public mutating func drag(to p: CGPoint) {
        guard hold, phase == .arrived, p.x.isFinite, p.y.isFinite, let from = position else { return }
        if !reduced { angle = Yarn.roll(angle, from: from, to: p) }
        position = p
    }

    /// `pointer_hide`: a tied ball reels back into the cat; a free one (or
    /// with motion reduced) fades out where it is.
    public mutating func hide(anchor: CGPoint?, now: Double) {
        guard showing, phase != .reeling, let p = position else { return }
        if mode == .tethered, !reduced, anchor != nil {
            phase = .reeling
            reelFrom = p
        } else {
            alphaAtHide = currentAlpha(now: now)
            phase = .fading
        }
        phaseStart = now
        glide = nil
    }

    private func currentAlpha(now: Double) -> CGFloat {
        switch phase {
        case .hidden: return 0
        case .fading: return alphaAtHide * CGFloat(1 - min(max((now - phaseStart) / GhostCursor.fadeOut, 0), 1))
        default:
            let free = mode == .free && !hold
            return GhostCursor.alpha(sinceShown: now - shownAt,
                                     sinceArrived: free ? arrivedAt.map { now - $0 } : nil)
        }
    }

    /// Advances to `now` with the cat at `anchor` (nil: the pill is hidden;
    /// a tied ball then goes free where it is).
    public mutating func tick(now: Double, anchor: CGPoint?) -> Frame {
        var f = Frame()
        if mode == .tethered && anchor == nil && phase != .hidden {
            mode = .free
            if phase == .reeling {
                alphaAtHide = 1
                phase = .fading
                phaseStart = now
            } else if phase == .arrived {
                // Its free linger starts now.
                arrivedAt = now
            }
        }
        switch phase {
        case .hidden:
            f.gone = true
            return f
        case .rolling:
            if let g = glide, let from = position {
                let p = g.position(at: now - glideStart)
                if !reduced { angle = Yarn.roll(angle, from: from, to: p) }
                position = p
                if g.done(at: now - glideStart) {
                    glide = nil
                    phase = .arrived
                    arrivedAt = now
                }
            }
            f.animating = true
        case .arrived where hold:
            // Show-me: it stays, still, until hidden.
            break
        case .arrived:
            let since = now - (arrivedAt ?? now)
            if let pose = Yarn.pose(action, at: since, reduced: reduced) {
                f.pose = pose
                f.animating = true
            }
            if mode == .free {
                if GhostCursor.gone(sinceArrived: since) {
                    phase = .hidden
                    position = nil
                    f.gone = true
                    return f
                }
                if since >= GhostCursor.linger { f.animating = true }
                f.wake = (arrivedAt ?? now) + GhostCursor.linger
            } else {
                if since >= YarnPointer.tetherLinger {
                    hide(anchor: anchor, now: now)
                    return tick(now: now, anchor: anchor)
                }
                f.wake = (arrivedAt ?? now) + YarnPointer.tetherLinger
            }
        case .reeling:
            let u = now - phaseStart
            let g = GhostCursor.Glide(from: reelFrom, to: anchor ?? reelFrom, duration: YarnPointer.reel)
            let p = g.position(at: u)
            if let from = position { angle = Yarn.roll(angle, from: from, to: p) }
            position = p
            if g.done(at: u) {
                phase = .hidden
                position = nil
                f.gone = true
                return f
            }
            f.animating = true
        case .fading:
            if now - phaseStart >= GhostCursor.fadeOut {
                phase = .hidden
                position = nil
                f.gone = true
                return f
            }
            f.animating = true
        }
        guard let p = position else {
            f.gone = true
            return f
        }
        f.position = p
        f.alpha = currentAlpha(now: now)
        if now - shownAt < GhostCursor.fadeIn { f.animating = true }
        if mode == .tethered, !reduced, let anchor {
            f.scale = Yarn.emergeScale(distance: hypot(p.x - anchor.x, p.y - anchor.y))
        }
        return f
    }
}

extension Yarn {
    /// The ball's size by its distance from the cat: small right at it (as
    /// if it came from under the cat), full size 40 pt out.
    public static func emergeScale(distance: CGFloat) -> CGFloat {
        guard distance.isFinite else { return 1 }
        let u = min(max(distance / 40, 0), 1)
        return 0.3 + 0.7 * u * u * (3 - 2 * u)
    }
}

/// Settings' "Preview" for the yarn ball: shell only. It talks to no
/// engine, reads nothing from any app and sends no input: the ball rolls
/// to three made-up spots on a display in turn, a press pat at each,
/// `interval` apart, then is hidden (reeled back into the cat). Starting
/// again restarts it; a real `pointer` from the engine cancels it.
public struct YarnPreview: Equatable, Sendable {
    public struct Step: Equatable, Sendable {
        /// Seconds after the start.
        public let at: Double
        /// Where the ball goes (AppKit space).
        public let point: CGPoint
        public let label: String?
    }

    public enum Event: Equatable, Sendable {
        case point(Step)
        case hide
    }

    public static let interval: Double = 0.9
    /// When the ball is hidden, after the last spot's pat.
    public static let hideAt: Double = interval * 3

    /// Upper right ("Send"), centre left ("Search"), lower right (no
    /// label), inside `visible` (a display's visible frame).
    public static func steps(in visible: CGRect) -> [Step] {
        func at(_ fx: CGFloat, _ fy: CGFloat) -> CGPoint {
            CGPoint(x: (visible.minX + visible.width * fx).rounded(), y: (visible.minY + visible.height * fy).rounded())
        }
        return [
            Step(at: 0, point: at(0.78, 0.78), label: "Send"),
            Step(at: interval, point: at(0.24, 0.52), label: "Search"),
            Step(at: interval * 2, point: at(0.80, 0.26), label: nil),
        ]
    }

    public private(set) var steps: [Step] = []
    private var startedAt: Double?
    private var next = 0
    private var hidden = false

    public init() {}

    public var running: Bool { startedAt != nil }

    /// Starts (or restarts) on the display whose visible frame is `visible`.
    public mutating func start(in visible: CGRect, now: Double) {
        steps = YarnPreview.steps(in: visible)
        startedAt = now
        next = 0
        hidden = false
    }

    /// Stops; nothing more is due (the ball stays with whoever moves it
    /// next, e.g. the engine's real `pointer`).
    public mutating func cancel() {
        startedAt = nil
        steps = []
    }

    /// Everything due by `now`, in order; the run ends with `.hide`.
    public mutating func due(now: Double) -> [Event] {
        guard let s = startedAt else { return [] }
        var out: [Event] = []
        while next < steps.count, now - s >= steps[next].at - 1e-9 {
            out.append(.point(steps[next]))
            next += 1
        }
        if next == steps.count, !hidden, now - s >= YarnPreview.hideAt - 1e-9 {
            hidden = true
            out.append(.hide)
            startedAt = nil
        }
        return out
    }

    /// When the next event is due (absolute time); nil when not running.
    public var nextAt: Double? {
        guard let s = startedAt else { return nil }
        return s + (next < steps.count ? steps[next].at : YarnPreview.hideAt)
    }
}

/// Where the yarn ball's window may be: `box` on the run's display, kept
/// off the menu bar (and the Dock) unless a target of the run is there,
/// so it never covers the menu-bar items when it does not have to. (It
/// lets every click through anyway and is ordered out when the run ends.)
public enum YarnWindowArea {
    public static func clip(_ box: CGRect, frame: CGRect, visible: CGRect, targets: [CGPoint]) -> CGRect {
        let area = targets.contains { !visible.contains($0) } ? frame : visible
        return box.intersection(area)
    }
}
