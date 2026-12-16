import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class YarnLineTests: XCTestCase {
    private let dt = 1.0 / 120

    func testPointCountScalesWithDistanceWithinBounds() {
        XCTAssertEqual(YarnLine.pointCount(distance: 0), YarnLine.minPoints)
        XCTAssertEqual(YarnLine.pointCount(distance: .nan), YarnLine.minPoints)
        var last = 0
        for d in stride(from: 0.0, through: 6000.0, by: 50) {
            let n = YarnLine.pointCount(distance: CGFloat(d))
            XCTAssertGreaterThanOrEqual(n, last)
            XCTAssertTrue((YarnLine.minPoints...YarnLine.maxPoints).contains(n))
            last = n
        }
        // A short trip gets few points, a whole screen the most.
        XCTAssertLessThan(YarnLine.pointCount(distance: 120), 14)
        XCTAssertEqual(YarnLine.pointCount(distance: 2500), YarnLine.maxPoints)
        XCTAssertTrue((24...40).contains(YarnLine.maxPoints))
        // Asked for too many or too few: clamped.
        XCTAssertEqual(YarnLine(anchor: .zero, ball: CGPoint(x: 10, y: 0), count: 500).points.count, YarnLine.maxPoints)
        XCTAssertEqual(YarnLine(anchor: .zero, ball: CGPoint(x: 10, y: 0), count: 1).points.count, YarnLine.minPoints)
    }

    func testSlackShrinksAsTheDistanceGrows() {
        func ratio(_ d: CGFloat) -> CGFloat { YarnLine.length(distance: d) / d - 1 }
        XCTAssertGreaterThan(ratio(150), ratio(600))
        XCTAssertGreaterThan(ratio(600), ratio(2000))
        XCTAssertLessThan(ratio(2000), 0.01)
        // Never shorter than the distance, never a pile: at most 40 pt more.
        for d in [0, 1, 10, 100, 1000, 5000] as [CGFloat] {
            XCTAssertGreaterThanOrEqual(YarnLine.length(distance: d), d)
            XCTAssertLessThanOrEqual(YarnLine.length(distance: d) - d, 40.001)
        }
        XCTAssertEqual(YarnLine.length(distance: 0), 0)
    }

    func testBothEndsArePinnedWhileTheBallRollsAndThePillMoves() {
        var anchor = CGPoint(x: 700, y: 40)
        var line = YarnLine(anchor: anchor, ball: anchor, count: YarnLine.pointCount(distance: 1200))
        let g = GhostCursor.Glide(from: anchor, to: CGPoint(x: 1800, y: 900), reduced: false)
        var t = 0.0
        while t < g.duration + 0.5 {
            t += dt
            // The pill is dragged a little meanwhile.
            anchor.x += 0.3
            let ball = g.position(at: t)
            line.step(anchor: anchor, ball: ball, dt: dt)
            XCTAssertEqual(line.points.first!, anchor)
            XCTAssertEqual(line.points.last!, ball)
            let d = hypot(ball.x - anchor.x, ball.y - anchor.y)
            // Its length is the string's for this distance (a little play:
            // it may sag a touch more, never go tight past it).
            XCTAssertGreaterThanOrEqual(line.totalLength, d - 0.01)
            XCTAssertLessThanOrEqual(line.totalLength, YarnLine.length(distance: d) * 1.05 + 1)
            for p in line.points { XCTAssertTrue(p.x.isFinite && p.y.isFinite) }
        }
    }

    func testItSagsALittleAndSettlesToRest() {
        let a = CGPoint(x: 0, y: 0), b = CGPoint(x: 800, y: 0)
        var line = YarnLine(anchor: a, ball: b, count: YarnLine.pointCount(distance: 800))
        var steps = 0
        while !line.atRest && steps < 1200 {
            line.step(anchor: a, ball: b, dt: dt)
            steps += 1
        }
        XCTAssertTrue(line.atRest, "still moving after \(steps) steps")
        let lowest = line.points.map(\.y).min()!
        // A soft sag below the straight line, not a rope pile.
        XCTAssertLessThan(lowest, -5)
        XCTAssertGreaterThan(lowest, -YarnLine.sag(distance: 800) * 2)
        // At rest a step changes nothing; moving an end wakes it.
        let before = line
        line.step(anchor: a, ball: b, dt: dt)
        XCTAssertEqual(line, before)
        line.step(anchor: a, ball: CGPoint(x: 790, y: 0), dt: dt)
        XCTAssertFalse(line.atRest)
    }

    func testNoNaNsAndResampleKeepsTheEnds() {
        var line = YarnLine(anchor: .zero, ball: .zero, count: 10)
        for d in [0, -1, .nan, .infinity, 0] as [Double] {
            line.step(anchor: .zero, ball: CGPoint(x: 40, y: 10), dt: d)
            for p in line.points { XCTAssertTrue(p.x.isFinite && p.y.isFinite) }
        }
        line.step(anchor: CGPoint(x: CGFloat.nan, y: 0), ball: .zero, dt: dt)
        for p in line.points { XCTAssertTrue(p.x.isFinite && p.y.isFinite) }
        line.resample(count: 30)
        XCTAssertEqual(line.points.count, 30)
        XCTAssertEqual(line.points.first!, .zero)
        XCTAssertEqual(line.points.last!, CGPoint(x: 40, y: 10))
    }
}

final class YarnPointerTests: XCTestCase {
    private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
    private let cat = CGPoint(x: 700, y: 40)
    private let mouse = CGPoint(x: 100, y: 800)

    /// Ticks from `t` for `seconds` at 120 Hz; returns the last frame.
    @discardableResult
    private func run(_ p: inout YarnPointer, from t: inout Double, for seconds: Double, anchor: CGPoint?) -> YarnPointer.Frame {
        var f = YarnPointer.Frame()
        let end = t + seconds
        while t < end - 1e-9 {
            t += 1.0 / 120
            f = p.tick(now: t, anchor: anchor)
            if f.gone { break }
        }
        return f
    }

    func testModeIsTiedOnlyWithThePillOnTheTargetsDisplay() {
        let other = CGRect(x: 1440, y: 0, width: 1920, height: 1080)
        XCTAssertEqual(YarnPointer.mode(anchor: cat, target: CGPoint(x: 1000, y: 500), screens: [screen, other]), .tethered)
        XCTAssertEqual(YarnPointer.mode(anchor: nil, target: CGPoint(x: 1000, y: 500), screens: [screen]), .free)
        XCTAssertEqual(YarnPointer.mode(anchor: cat, target: CGPoint(x: 2000, y: 500), screens: [screen, other]), .free)
    }

    func testFirstPointerRollsOutFromTheCatAndLaterOnesFromWhereItIs() {
        var p = YarnPointer()
        var t = 0.0
        let a = CGPoint(x: 1200, y: 700)
        p.point(to: a, action: .click, anchor: cat, pointer: mouse, screens: [screen], reduced: false, now: t)
        XCTAssertEqual(p.mode, .tethered)
        XCTAssertEqual(p.position, cat)
        let first = p.tick(now: t, anchor: cat)
        // Small, as if from under the cat.
        XCTAssertLessThan(first.scale, 0.5)
        let f = run(&p, from: &t, for: 1, anchor: cat)
        XCTAssertEqual(p.phase, .arrived)
        XCTAssertEqual(f.position, a)
        XCTAssertEqual(f.scale, 1)
        XCTAssertEqual(f.alpha, 1)
        // It waits for pointer_hide: idle, woken only by the safety linger.
        XCTAssertFalse(f.animating)
        XCTAssertEqual(f.wake!, t - 1 + GhostCursor.glideDuration(distance: hypot(a.x - cat.x, a.y - cat.y), reduced: false)
                       + YarnPointer.tetherLinger, accuracy: 0.02)
        // The next target: on from here, still tied.
        let b = CGPoint(x: 300, y: 600)
        p.point(to: b, action: .type, anchor: cat, pointer: mouse, screens: [screen], reduced: false, now: t)
        XCTAssertEqual(p.position, a)
        XCTAssertEqual(p.mode, .tethered)
        run(&p, from: &t, for: 1, anchor: cat)
        XCTAssertEqual(p.position, b)
    }

    func testHideReelsBackIntoTheCatQuickly() {
        var p = YarnPointer()
        var t = 0.0
        p.point(to: CGPoint(x: 1200, y: 700), action: .click, anchor: cat, pointer: mouse, screens: [screen],
                reduced: false, now: t)
        run(&p, from: &t, for: 1, anchor: cat)
        p.hide(anchor: cat, now: t)
        XCTAssertEqual(p.phase, .reeling)
        XCTAssertTrue((0.35...0.45).contains(YarnPointer.reel))
        let start = t
        var gone = false
        var last = CGPoint(x: 1200, y: 700)
        while t - start < 1 {
            t += 1.0 / 120
            let f = p.tick(now: t, anchor: cat)
            if f.gone { gone = true; break }
            // Closer to the cat all the way, alpha kept, shrinking at the end.
            XCTAssertLessThanOrEqual(hypot(f.position.x - cat.x, f.position.y - cat.y),
                                     hypot(last.x - cat.x, last.y - cat.y) + 30)
            XCTAssertEqual(f.alpha, 1)
            last = f.position
        }
        XCTAssertTrue(gone)
        XCTAssertEqual(t - start, YarnPointer.reel, accuracy: 0.02)
        XCTAssertLessThan(hypot(last.x - cat.x, last.y - cat.y), 20)
        XCTAssertEqual(p.phase, .hidden)
        XCTAssertNil(p.position)
    }

    func testANewPointerInterruptsTheReel() {
        var p = YarnPointer()
        var t = 0.0
        p.point(to: CGPoint(x: 1200, y: 700), action: .click, anchor: cat, pointer: mouse, screens: [screen],
                reduced: false, now: t)
        run(&p, from: &t, for: 1, anchor: cat)
        p.hide(anchor: cat, now: t)
        run(&p, from: &t, for: YarnPointer.reel / 2, anchor: cat)
        let mid = p.position!
        let next = CGPoint(x: 400, y: 500)
        p.point(to: next, action: .press, anchor: cat, pointer: mouse, screens: [screen], reduced: false, now: t)
        XCTAssertEqual(p.phase, .rolling)
        XCTAssertEqual(p.position, mid)
        XCTAssertEqual(p.mode, .tethered)
        run(&p, from: &t, for: 1, anchor: cat)
        XCTAssertEqual(p.position, next)
    }

    func testWithThePillHiddenItIsTheFreeBallThatFades() {
        var p = YarnPointer()
        var t = 0.0
        let a = CGPoint(x: 1200, y: 700)
        p.point(to: a, action: .click, anchor: nil, pointer: mouse, screens: [screen], reduced: false, now: t)
        XCTAssertEqual(p.mode, .free)
        // From the real pointer, full size.
        XCTAssertEqual(p.position, mouse)
        let f = run(&p, from: &t, for: 0.5, anchor: nil)
        XCTAssertEqual(f.scale, 1)
        // It fades out by itself after the linger, without pointer_hide.
        let g = run(&p, from: &t, for: GhostCursor.linger + GhostCursor.fadeOut + 0.1, anchor: nil)
        XCTAssertTrue(g.gone)
        // And hide fades instead of reeling.
        var q = YarnPointer()
        q.point(to: a, action: .click, anchor: nil, pointer: mouse, screens: [screen], reduced: false, now: 0)
        q.hide(anchor: nil, now: 0.1)
        XCTAssertEqual(q.phase, .fading)
    }

    func testThePillHidingMidRunSetsTheBallFree() {
        var p = YarnPointer()
        var t = 0.0
        p.point(to: CGPoint(x: 1200, y: 700), action: .click, anchor: cat, pointer: mouse, screens: [screen],
                reduced: false, now: t)
        run(&p, from: &t, for: 1, anchor: cat)
        XCTAssertEqual(p.mode, .tethered)
        // The pill goes away: free, where it is, then it fades by itself.
        run(&p, from: &t, for: 0.1, anchor: nil)
        XCTAssertEqual(p.mode, .free)
        XCTAssertEqual(p.position, CGPoint(x: 1200, y: 700))
        let f = run(&p, from: &t, for: GhostCursor.linger + GhostCursor.fadeOut + 0.1, anchor: nil)
        XCTAssertTrue(f.gone)
        // Reeling when the pill hides: it fades instead.
        var q = YarnPointer()
        var u = 0.0
        q.point(to: CGPoint(x: 1200, y: 700), action: .click, anchor: cat, pointer: mouse, screens: [screen],
                reduced: false, now: u)
        run(&q, from: &u, for: 1, anchor: cat)
        q.hide(anchor: cat, now: u)
        _ = q.tick(now: u + 0.05, anchor: nil)
        XCTAssertEqual(q.phase, .fading)
    }

    func testATargetOnAnotherDisplayIsFree() {
        let other = CGRect(x: 1440, y: 0, width: 1920, height: 1080)
        var p = YarnPointer()
        p.point(to: CGPoint(x: 2000, y: 500), action: .click, anchor: cat, pointer: mouse, screens: [screen, other],
                reduced: false, now: 0)
        XCTAssertEqual(p.mode, .free)
    }

    func testReducedMotionFadesInAtTheTargetAndFadesOut() {
        var p = YarnPointer()
        var t = 0.0
        let a = CGPoint(x: 1200, y: 700)
        p.point(to: a, action: .click, anchor: cat, pointer: mouse, screens: [screen], reduced: true, now: t)
        XCTAssertEqual(p.mode, .tethered)
        XCTAssertEqual(p.position, a)
        let f = run(&p, from: &t, for: 0.5, anchor: cat)
        XCTAssertEqual(f.position, a)
        XCTAssertEqual(p.angle, 0)
        XCTAssertEqual(f.pose, YarnPose())
        XCTAssertEqual(f.scale, 1)
        p.hide(anchor: cat, now: t)
        XCTAssertEqual(p.phase, .fading)
        let g = run(&p, from: &t, for: GhostCursor.fadeOut + 0.05, anchor: cat)
        XCTAssertTrue(g.gone)
    }

    func testTheSafetyLingerReelsBackWhenNoHideComes() {
        var p = YarnPointer()
        var t = 0.0
        p.point(to: CGPoint(x: 1200, y: 700), action: .click, anchor: cat, pointer: mouse, screens: [screen],
                reduced: false, now: t)
        run(&p, from: &t, for: YarnPointer.tetherLinger + 0.5, anchor: cat)
        XCTAssertEqual(p.phase, .reeling)
    }

    func testEmergeScale() {
        XCTAssertEqual(Yarn.emergeScale(distance: 0), 0.3, accuracy: 1e-9)
        XCTAssertEqual(Yarn.emergeScale(distance: 40), 1)
        XCTAssertEqual(Yarn.emergeScale(distance: 500), 1)
        XCTAssertLessThan(Yarn.emergeScale(distance: 10), Yarn.emergeScale(distance: 20))
        XCTAssertEqual(Yarn.emergeScale(distance: .nan), 1)
    }
}

final class YarnPreviewTests: XCTestCase {
    private let visible = CGRect(x: 0, y: 40, width: 1440, height: 820)

    func testThreeSpotsOnTheDisplayThenHide() {
        let steps = YarnPreview.steps(in: visible)
        XCTAssertEqual(steps.map(\.label), ["Send", "Search", nil])
        XCTAssertEqual(steps.map(\.at), [0, YarnPreview.interval, 2 * YarnPreview.interval])
        for s in steps { XCTAssertTrue(visible.contains(s.point)) }
        // Upper right, centre left, lower right.
        XCTAssertGreaterThan(steps[0].point.x, visible.midX)
        XCTAssertGreaterThan(steps[0].point.y, visible.midY)
        XCTAssertLessThan(steps[1].point.x, visible.midX)
        XCTAssertGreaterThan(steps[2].point.x, visible.midX)
        XCTAssertLessThan(steps[2].point.y, visible.midY)
        // On another display, the spots are on it.
        let other = CGRect(x: 1440, y: 0, width: 1920, height: 1050)
        for s in YarnPreview.steps(in: other) { XCTAssertTrue(other.contains(s.point)) }
    }

    func testTheSequenceFiresInOrderAndEnds() {
        var p = YarnPreview()
        XCTAssertFalse(p.running)
        XCTAssertEqual(p.due(now: 5), [])
        p.start(in: visible, now: 10)
        XCTAssertTrue(p.running)
        let steps = YarnPreview.steps(in: visible)
        XCTAssertEqual(p.due(now: 10), [.point(steps[0])])
        XCTAssertEqual(p.due(now: 10.5), [])
        XCTAssertEqual(p.nextAt!, 10 + YarnPreview.interval, accuracy: 1e-9)
        XCTAssertEqual(p.due(now: 10 + YarnPreview.interval), [.point(steps[1])])
        // A late tick catches up, in order, hide last.
        XCTAssertEqual(p.due(now: 20), [.point(steps[2]), .hide])
        XCTAssertFalse(p.running)
        XCTAssertNil(p.nextAt)
        XCTAssertEqual(p.due(now: 30), [])
    }

    func testCancelAndRestart() {
        var p = YarnPreview()
        p.start(in: visible, now: 0)
        _ = p.due(now: 1)
        // A real pointer from the engine: nothing more, not even the hide.
        p.cancel()
        XCTAssertFalse(p.running)
        XCTAssertEqual(p.due(now: 10), [])
        // Pressing again restarts from the first spot.
        p.start(in: visible, now: 20)
        _ = p.due(now: 21)
        p.start(in: visible, now: 22)
        XCTAssertEqual(p.due(now: 22), [.point(YarnPreview.steps(in: visible)[0])])
    }
}

final class YarnTieTests: XCTestCase {
    let pill = CGRect(x: 400, y: 300, width: 188, height: 30)
    var cat: CGPoint { CGPoint(x: pill.minX + 16, y: pill.midY) }

    /// Targets in eight directions, 330 pt sideways and 210 pt up or down.
    var targets: [(String, CGPoint)] {
        let c = CGPoint(x: pill.midX, y: pill.midY)
        return [("n", 0, 1), ("ne", 1, 1), ("e", 1, 0), ("se", 1, -1), ("s", 0, -1), ("sw", -1, -1), ("w", -1, 0),
                ("nw", -1, 1)].map { ($0.0, CGPoint(x: c.x + CGFloat($0.1) * 330, y: c.y + CGFloat($0.2) * 210)) }
    }

    func testTheStringLeavesByTheCatsEdgeFacingTheTarget() {
        let at = Dictionary(uniqueKeysWithValues: targets.map { ($0.0, YarnTie.exit(pill: pill, cat: cat, toward: $0.1)) })
        // More sideways than up or down to the left: the left edge.
        for d in ["w", "nw", "sw"] { XCTAssertEqual(at[d]!.x, pill.minX - YarnTie.gap, d) }
        for d in ["n", "ne"] { XCTAssertGreaterThan(at[d]!.y, pill.maxY, d) }
        // Level to the right hangs from the bottom, not along the top.
        for d in ["s", "se", "e"] { XCTAssertLessThan(at[d]!.y, pill.minY, d) }
        for (d, p) in at {
            XCTAssertFalse(pill.contains(p), d)
            // By the cat, never out past the text.
            XCTAssertLessThan(p.x, pill.minX + 30, d)
        }
    }

    func testTheChainNeverCrossesThePill() {
        for (d, target) in targets {
            let tie = YarnTie.toward(target, pill: pill, cat: cat)
            var line = YarnLine(anchor: tie.point, ball: tie.point,
                                count: YarnLine.pointCount(distance: hypot(target.x - tie.point.x, target.y - tie.point.y)))
            // Roll out to the target, then settle.
            for i in 1...240 {
                let f = min(CGFloat(i) / 30, 1)
                let b = CGPoint(x: tie.point.x + (target.x - tie.point.x) * f, y: tie.point.y + (target.y - tie.point.y) * f)
                line.step(anchor: tie.point, ball: b, dt: 1.0 / 120, avoid: pill)
            }
            for p in line.points { XCTAssertFalse(pill.insetBy(dx: 0.1, dy: 0.1).contains(p), "\(d): \(p)") }
        }
    }

    func testPushOutGoesToTheNearestEdge() {
        let r = CGRect(x: 0, y: 0, width: 100, height: 30)
        XCTAssertEqual(YarnTie.pushOut(CGPoint(x: 50, y: 28), of: r).y, 30.5)
        XCTAssertEqual(YarnTie.pushOut(CGPoint(x: 50, y: 2), of: r).y, -0.5)
        XCTAssertEqual(YarnTie.pushOut(CGPoint(x: 1, y: 15), of: r).x, -0.5)
        XCTAssertEqual(YarnTie.pushOut(CGPoint(x: 200, y: 15), of: r), CGPoint(x: 200, y: 15))
    }
}
