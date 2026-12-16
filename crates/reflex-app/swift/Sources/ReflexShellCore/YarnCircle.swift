// "Draw around …" (`circle` / `circle_clear`), without AppKit: the loop of
// yarn the ball leaves round an element, its timing, where its label goes,
// how long it stays, and the Settings preview's made-up frame. The window
// (ReflexShell's GhostCursorWindow) rolls the ball to the loop's start
// (YarnPointer, tied to the cat or free as for `pointer`), drags it once
// round the loop while the yarn is drawn behind it, and draws what this
// says. Drawing only: nothing here presses or sends anything.
//
// Space is AppKit's (y up). The loop is a rounded rectangle a few points
// outside the element, at least `minSide` across (a tiny element still gets
// a loop you can see), kept `screenInset` inside the display (an element
// that fills the screen gets its loop just inside the edge), with a slight
// wobble and a short overlap past its start so it reads as drawn by hand.

import CoreGraphics
import Foundation
import ReflexProtocol

public struct YarnLoop: Equatable, Sendable {
    /// How far outside the element the loop runs.
    public static let margin: CGFloat = 7
    /// The smallest loop, either way across.
    public static let minSide: CGFloat = 36
    /// Kept this far inside the display's edge (the ball's radius and room
    /// for its white edge and shadow).
    public static let screenInset: CGFloat = 14
    /// Corner radius at most (a wide element gets a pill-shaped loop, a
    /// small square one a circle).
    public static let maxCorner: CGFloat = 18
    /// The hand-drawn wobble's size, at most.
    public static let wobble: CGFloat = 1.6
    /// The loop goes on this much of a turn past its start (at most
    /// `maxOvershoot` points), ending `drift` outside it: closed, with the
    /// small overlap of a hand-drawn loop.
    public static let overshoot: CGFloat = 0.07
    public static let maxOvershoot: CGFloat = 36
    public static let drift: CGFloat = 3
    /// Points round one turn: one every 4 pt, within these bounds (so the
    /// corners of a big loop stay round).
    public static let minSamples = 120
    public static let maxSamples = 720

    /// The loop's rounded rectangle, before the wobble.
    public let box: CGRect
    /// The wobble's seed: a loop that follows its element keeps its shape.
    public let seed: UInt64
    public let corner: CGFloat
    /// The loop from its start to its end, `samples` per turn.
    public let points: [CGPoint]
    /// Arc length up to each point.
    private let lengths: [CGFloat]

    public var start: CGPoint { points[0] }
    public var end: CGPoint { points[points.count - 1] }
    public var length: CGFloat { lengths[lengths.count - 1] }

    /// The loop's box for an element `frame` on a display whose usable area
    /// is `area`: `margin` outside the frame, at least `minSide` across,
    /// inside `area` by `screenInset` (an empty area: no limit).
    public static func box(for frame: CGRect, within area: CGRect) -> CGRect {
        var f = frame.standardized
        if !(f.minX.isFinite && f.minY.isFinite && f.width.isFinite && f.height.isFinite) {
            f = CGRect(x: area.isNull ? 0 : area.midX, y: area.isNull ? 0 : area.midY, width: 0, height: 0)
        }
        let b = f.insetBy(dx: -margin, dy: -margin)
        let inner = area.isNull || area.isEmpty ? nil : area.insetBy(dx: screenInset, dy: screenInset)
        func axis(_ lo: CGFloat, _ hi: CGFloat, _ aLo: CGFloat?, _ aHi: CGFloat?) -> (CGFloat, CGFloat) {
            var lo = lo, hi = hi
            if let aLo, let aHi, aHi - aLo >= minSide {
                lo = max(lo, aLo)
                hi = min(hi, aHi)
                if hi - lo < minSide {
                    // Too small, or off the display: the smallest loop, as
                    // near the element as fits.
                    let c = min(max((lo + hi) / 2, aLo + minSide / 2), aHi - minSide / 2)
                    lo = c - minSide / 2
                    hi = c + minSide / 2
                }
            } else if hi - lo < minSide {
                let c = (lo + hi) / 2
                lo = c - minSide / 2
                hi = c + minSide / 2
            }
            return (lo, hi)
        }
        let (x0, x1) = axis(b.minX, b.maxX, inner?.minX, inner?.maxX)
        let (y0, y1) = axis(b.minY, b.maxY, inner?.minY, inner?.maxY)
        return CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0)
    }

    /// The loop round `frame`, starting at the point nearest `from` (where
    /// the ball comes from) and going clockwise on screen. `seed` picks the
    /// wobble; by default it follows the frame, so the same element always
    /// gets the same loop.
    public init(frame: CGRect, within area: CGRect, from: CGPoint, seed: UInt64? = nil) {
        let box = YarnLoop.box(for: frame, within: area)
        self.box = box
        self.seed = seed ?? YarnLoop.seed(for: frame)
        let r = min(YarnLoop.maxCorner, box.width / 2, box.height / 2)
        corner = r
        let perimeter = YarnLoop.perimeter(box, r)
        let n = min(max(Int((perimeter / 4).rounded(.up)), YarnLoop.minSamples), YarnLoop.maxSamples)
        // Where it starts: the point of the loop nearest the ball.
        var s0: CGFloat = 0
        if from.x.isFinite, from.y.isFinite {
            var best = CGFloat.infinity
            for i in 0..<n {
                let s = perimeter * CGFloat(i) / CGFloat(n)
                let p = YarnLoop.onRoundedRect(box, r, s).point
                let d = (p.x - from.x) * (p.x - from.x) + (p.y - from.y) * (p.y - from.y)
                if d < best { best = d; s0 = s }
            }
        }
        // The wobble: two slow waves, whole turns each, so it meets itself.
        var rng = YarnLoop.mix(self.seed)
        func unit() -> CGFloat { rng = YarnLoop.mix(rng); return CGFloat(rng % 10_000) / 10_000 }
        let p1 = unit() * 2 * .pi, p2 = unit() * 2 * .pi
        let amp = min(YarnLoop.wobble, 0.05 * min(box.width, box.height))
        func wave(_ u: CGFloat) -> CGFloat {
            amp * (0.65 * sin(2 * .pi * 2 * u + p1) + 0.35 * sin(2 * .pi * 3 * u + p2))
        }
        let w0 = wave(0)
        let over = perimeter > 0 ? min(YarnLoop.overshoot, YarnLoop.maxOvershoot / perimeter) : YarnLoop.overshoot
        let total = max(n + 1, Int((CGFloat(n) * (1 + over)).rounded()))
        var pts: [CGPoint] = []
        pts.reserveCapacity(total + 1)
        for i in 0...total {
            let u = CGFloat(i) / CGFloat(n)
            let on = YarnLoop.onRoundedRect(box, r, s0 + perimeter * u)
            // Out from the box: the wobble (0 at the start) and the drift.
            let off = wave(u) - w0 + YarnLoop.drift * u
            pts.append(CGPoint(x: on.point.x + on.normal.x * off, y: on.point.y + on.normal.y * off))
        }
        points = pts
        var ls = [CGFloat](repeating: 0, count: pts.count)
        for i in 1..<pts.count {
            ls[i] = ls[i - 1] + hypot(pts[i].x - pts[i - 1].x, pts[i].y - pts[i - 1].y)
        }
        lengths = ls
    }

    /// The same loop round the element where it is now (`circle_move`):
    /// the same wobble, starting at the same place on it, so a loop that
    /// follows its element moves with it rather than being drawn again.
    public func following(frame: CGRect, within area: CGRect) -> YarnLoop {
        let next = YarnLoop.box(for: frame, within: area)
        // The old start, carried with the box and scaled with it.
        let fx = box.width > 0 ? (start.x - box.minX) / box.width : 0.5
        let fy = box.height > 0 ? (start.y - box.minY) / box.height : 0.5
        let from = CGPoint(x: next.minX + fx * next.width, y: next.minY + fy * next.height)
        return YarnLoop(frame: frame, within: area, from: from, seed: seed)
    }

    /// The point `u` of the way along the loop (by length; clamped to 0...1).
    public func point(at u: Double) -> CGPoint {
        let (i, f) = place(u)
        guard i + 1 < points.count else { return end }
        let a = points[i], b = points[i + 1]
        return CGPoint(x: a.x + (b.x - a.x) * f, y: a.y + (b.y - a.y) * f)
    }

    /// The loop drawn so far, `u` of the way: from its start to point(at: u).
    /// Written into `out` (cleared first), so a tick allocates nothing.
    public func drawn(upTo u: Double, into out: inout [CGPoint]) {
        out.removeAll(keepingCapacity: true)
        guard u.isFinite, u > 0 else { return }
        let (i, _) = place(u)
        out.append(contentsOf: points[0...min(i, points.count - 1)])
        out.append(point(at: u))
    }

    /// The segment and the fraction along it for `u`.
    private func place(_ u: Double) -> (Int, CGFloat) {
        let c = u.isFinite ? min(max(u, 0), 1) : 0
        let target = length * CGFloat(c)
        // Binary search on the lengths.
        var lo = 0, hi = lengths.count - 1
        while hi - lo > 1 {
            let mid = (lo + hi) / 2
            if lengths[mid] <= target { lo = mid } else { hi = mid }
        }
        let span = lengths[hi] - lengths[lo]
        return (lo, span > 1e-9 ? min(max((target - lengths[lo]) / span, 0), 1) : 0)
    }

    /// The label's capsule (`size`) near the ball at rest, never over the
    /// element: just outside the loop on the ball's side (below when the
    /// ball is on the lower half, else above), else on the other side; for
    /// a loop too big for either (an element that fills the screen), inside
    /// it beside the ball, else along its inner edge. Its leading edge near
    /// the ball; inside `bounds`; clear of `avoid` (the pill) when it can.
    public static func labelRect(size: CGSize, ball: CGPoint, box: CGRect, bounds: CGRect,
                                 avoid: CGRect? = nil) -> CGRect {
        let gap: CGFloat = Yarn.radius + 4
        let lead = min(max(ball.x - 12, bounds.minX + 4), max(bounds.maxX - 4 - size.width, bounds.minX + 4))
        func at(_ x: CGFloat, _ y: CGFloat) -> CGRect { CGRect(x: x, y: y, width: size.width, height: size.height) }
        let below = at(lead, box.minY - gap - size.height)
        let above = at(lead, box.maxY + gap)
        let outside = ball.y <= box.midY ? [below, above] : [above, below]
        let beside = at(min(ball.x + Yarn.radius + 7, max(bounds.maxX - 4 - size.width, bounds.minX + 4)),
                        ball.y - size.height / 2)
        let innerLow = at(lead, box.minY + gap), innerHigh = at(lead, box.maxY - gap - size.height)
        let inside = [beside] + (ball.y <= box.midY ? [innerLow, innerHigh] : [innerHigh, innerLow])
        let room = bounds.insetBy(dx: 3.5, dy: 3.5)
        let candidates = outside + inside
        let fitting = candidates.filter { room.contains($0) }
        if let clear = fitting.first(where: { r in avoid.map { !$0.intersects(r) } ?? true }) { return clear }
        return fitting.first ?? candidates.last!
    }

    // MARK: The rounded rectangle

    private static func perimeter(_ b: CGRect, _ r: CGFloat) -> CGFloat {
        2 * (b.width - 2 * r) + 2 * (b.height - 2 * r) + 2 * .pi * r
    }

    /// The point `s` along the rounded rectangle (any s; it wraps) and the
    /// outward normal there. From the top edge's left end, clockwise on
    /// screen (right along the top, y up).
    static func onRoundedRect(_ b: CGRect, _ r: CGFloat, _ s: CGFloat) -> (point: CGPoint, normal: CGPoint) {
        let w = b.width - 2 * r, h = b.height - 2 * r, q = .pi / 2 * r
        let p = perimeter(b, r)
        guard p > 0 else { return (CGPoint(x: b.midX, y: b.midY), CGPoint(x: 0, y: 1)) }
        var t = s.truncatingRemainder(dividingBy: p)
        if t < 0 { t += p }
        func arc(_ cx: CGFloat, _ cy: CGFloat, from a0: CGFloat, _ d: CGFloat) -> (CGPoint, CGPoint) {
            // Clockwise: the angle goes down.
            let a = a0 - (r > 0 ? d / r : 0)
            let n = CGPoint(x: cos(a), y: sin(a))
            return (CGPoint(x: cx + r * n.x, y: cy + r * n.y), n)
        }
        // Top, left to right.
        if t < w { return (CGPoint(x: b.minX + r + t, y: b.maxY), CGPoint(x: 0, y: 1)) }
        t -= w
        if t < q { return arc(b.maxX - r, b.maxY - r, from: .pi / 2, t) }
        t -= q
        // Right, top to bottom.
        if t < h { return (CGPoint(x: b.maxX, y: b.maxY - r - t), CGPoint(x: 1, y: 0)) }
        t -= h
        if t < q { return arc(b.maxX - r, b.minY + r, from: 0, t) }
        t -= q
        // Bottom, right to left.
        if t < w { return (CGPoint(x: b.maxX - r - t, y: b.minY), CGPoint(x: 0, y: -1)) }
        t -= w
        if t < q { return arc(b.minX + r, b.minY + r, from: -.pi / 2, t) }
        t -= q
        // Left, bottom to top.
        if t < h { return (CGPoint(x: b.minX, y: b.minY + r + t), CGPoint(x: -1, y: 0)) }
        t -= h
        return arc(b.minX + r, b.maxY - r, from: .pi, min(t, q))
    }

    // MARK: Seeds

    static func seed(for frame: CGRect) -> UInt64 {
        var h: UInt64 = 0x9E37_79B9_7F4A_7C15
        for v in [frame.minX, frame.minY, frame.width, frame.height] {
            let bits = v.isFinite ? UInt64(bitPattern: Int64((v * 4).rounded())) : 0
            h = mix(h ^ bits)
        }
        return h
    }

    /// SplitMix64's mixer.
    static func mix(_ x: UInt64) -> UInt64 {
        var z = x &+ 0x9E37_79B9_7F4A_7C15
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

/// The loop's timing.
public enum YarnCircleTiming {
    /// The ball's one trip round the loop.
    public static let draw: Double = 0.8
    /// The loop fading out when it is cleared.
    public static let fadeOut: Double = 0.3
    /// Reduced motion: no trip; the whole loop fades in over this.
    public static let fadeIn: Double = 0.25

    /// How much of the loop is drawn `t` seconds after the ball reached its
    /// start (eased in and out); all of it with motion reduced.
    public static func progress(sinceArrived t: Double, reduced: Bool) -> Double {
        if reduced { return 1 }
        guard t.isFinite else { return 0 }
        return Motion.easeInOut(t / draw)
    }

    /// The loop's own alpha: whole while it draws (reduced: fading in from
    /// the arrival), then fading out from `sinceCleared`.
    public static func alpha(sinceArrived a: Double?, sinceCleared c: Double?, reduced: Bool) -> CGFloat {
        var v: Double = 1
        if reduced { v = a.map { min(max($0 / fadeIn, 0), 1) } ?? 0 }
        if let c { v *= 1 - min(max(c / fadeOut, 0), 1) }
        return CGFloat(v)
    }

    /// Still moving at these times (the window keeps ticking).
    public static func animating(sinceArrived a: Double?, sinceCleared c: Double?, reduced: Bool) -> Bool {
        if let c { return c < fadeOut }
        guard let a else { return true }
        return a < (reduced ? fadeIn : draw)
    }

    /// From the `circle` message until the loop is whole, at most: the roll
    /// to its start (at `pace`) and the trip round; the fade-in when reduced.
    public static func lead(pace: Double, reduced: Bool) -> Double {
        reduced ? fadeIn : GhostCursor.maxGlide * max(pace, 0) + draw
    }
}

/// What "draw around" does with the yarn ball. Drawing only.
public enum CircleEffect: Equatable, Sendable {
    /// Roll to this element and loop yarn round it, with this caption.
    case draw(CircleTarget, caption: String?)
    /// The loop's element moved here: move the loop, do not draw it again.
    case move(CircleTarget)
    /// Over: the loop fades and the ball goes back.
    case clear
}

/// `circle` / `circle_clear`: which loop is shown and until when. A new
/// `circle` replaces the last; `circle_clear`, its hold running out, a new
/// request, Esc or the engine stopping clears it; the engine's own
/// `pointer` takes the ball over (`cancel`, no reel).
public struct CircleShow: Equatable, Sendable {
    public private(set) var current: CircleTarget?
    public private(set) var deadline: Double?

    public init() {}

    public var active: Bool { current != nil }

    /// `lead`: how long until the loop is whole (YarnCircleTiming.lead);
    /// the hold counts from then.
    public mutating func circle(_ c: CircleTarget, now: Double, lead: Double) -> [CircleEffect] {
        current = c
        deadline = now + max(lead, 0) + Double(c.holdMs) / 1000
        return [.draw(c, caption: CircleShow.caption(c))]
    }

    /// `circle_move`: the loop shown moves with its element; its label and
    /// hold stay. Nothing when no loop shows (it was cleared, or Esc took
    /// it away before the engine knew) or when it has not moved.
    public mutating func move(_ f: CircleFrame) -> [CircleEffect] {
        guard let c = current else { return [] }
        let moved = CircleTarget(x: f.x, y: f.y, w: f.w, h: f.h, label: c.label, holdMs: c.holdMs)
        guard moved != c else { return [] }
        current = moved
        return [.move(moved)]
    }

    public mutating func clear() -> [CircleEffect] {
        guard active else { return [] }
        current = nil
        deadline = nil
        return [.clear]
    }

    public mutating func tick(now: Double) -> [CircleEffect] {
        guard let deadline, now >= deadline else { return [] }
        return clear()
    }

    /// The engine's pointer or show-me took the ball over: forget, no reel.
    public mutating func cancel() {
        current = nil
        deadline = nil
    }

    /// The label as shown: trimmed, on one line, cut with "…".
    public static func caption(_ c: CircleTarget) -> String? {
        GhostCursor.label(PointerTarget(x: c.x, y: c.y, w: c.w, h: c.h, action: .focus, label: c.label))
    }

    /// Whether something the shell sends starts a new request (or stops
    /// one): the loop then goes.
    public static func endsCircle(_ m: ShellMessage) -> Bool {
        switch m {
        case .typed, .talkDown, .cancel: return true
        default: return false
        }
    }

    /// Whether something the engine says ends the loop: it listens for a
    /// new request, or the request was stopped (Esc Esc, the kill).
    public static func endsCircle(_ m: EngineMessage) -> Bool {
        if case .status(let s, _, _, _, _) = m { return s == .listening || s == .stopped }
        return false
    }
}

/// Settings' "Preview circle": a made-up element on a display (no app is
/// read or touched): an event-sized frame in the upper middle of `visible`.
public enum CirclePreview {
    public static let label = "Next meeting"
    public static let holdMs: UInt64 = 3000

    /// The frame in AppKit space.
    public static func frame(in visible: CGRect) -> CGRect {
        let w = min(240, visible.width * 0.5), h: CGFloat = 46
        return CGRect(x: (visible.midX + visible.width * 0.08 - w / 2).rounded(),
                      y: (visible.minY + visible.height * 0.62).rounded(), width: w, height: h)
    }

    /// The same as a `circle` message (engine space: y down from the top of
    /// the main display, `mainHeight` high).
    public static func target(in visible: CGRect, mainHeight: CGFloat) -> CircleTarget {
        let r = ScreenSpace.appKit(frame(in: visible), mainHeight: mainHeight)
        return CircleTarget(x: r.minX, y: r.minY, w: r.width, h: r.height, label: label, holdMs: holdMs)
    }
}
