import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class YarnLoopTests: XCTestCase {
    private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)

    private func dist(_ a: CGPoint, _ b: CGPoint) -> CGFloat { hypot(a.x - b.x, a.y - b.y) }

    func testTheLoopRunsJustOutsideTheElement() {
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let loop = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 100, y: 40))
        XCTAssertEqual(loop.box, frame.insetBy(dx: -YarnLoop.margin, dy: -YarnLoop.margin))
        // Every point is outside the element, and none strays far from it.
        for p in loop.points {
            XCTAssertFalse(frame.contains(p), "\(p) is on the element")
            XCTAssertTrue(frame.insetBy(dx: -(YarnLoop.margin + YarnLoop.drift + 3),
                                        dy: -(YarnLoop.margin + YarnLoop.drift + 3)).contains(p))
        }
    }

    func testTheLoopIsClosedAndGoesAllTheWayRound() {
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let loop = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 100, y: 40))
        // It ends just past its start: a closed loop with a small overlap.
        XCTAssertLessThan(dist(loop.start, loop.end), 40)
        XCTAssertGreaterThan(loop.length, 2 * (frame.width + frame.height))
        // The winding round the element's centre is one turn (a little more).
        let c = CGPoint(x: frame.midX, y: frame.midY)
        var turn: CGFloat = 0
        for i in 1..<loop.points.count {
            let a = atan2(loop.points[i - 1].y - c.y, loop.points[i - 1].x - c.x)
            var d = atan2(loop.points[i].y - c.y, loop.points[i].x - c.x) - a
            if d > .pi { d -= 2 * .pi }
            if d < -.pi { d += 2 * .pi }
            turn += d
        }
        // Clockwise on screen (y up): negative, just past a whole turn.
        XCTAssertLessThan(turn, -2 * .pi)
        XCTAssertGreaterThan(turn, -2.4 * .pi)
        // Small steps: the drawn loop has no jumps.
        for i in 1..<loop.points.count { XCTAssertLessThan(dist(loop.points[i], loop.points[i - 1]), 6) }
    }

    func testItStartsNearestTheBall() {
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let below = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 500, y: 40))
        XCTAssertLessThan(below.start.y, frame.minY)
        let right = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 1300, y: 522))
        XCTAssertGreaterThan(right.start.x, frame.maxX)
        let above = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 500, y: 880))
        XCTAssertGreaterThan(above.start.y, frame.maxY)
    }

    func testTheSameElementGetsTheSameLoop() {
        let frame = CGRect(x: 10, y: 20, width: 80, height: 30)
        let a = YarnLoop(frame: frame, within: screen, from: .zero)
        XCTAssertEqual(a, YarnLoop(frame: frame, within: screen, from: .zero))
        // Another seed wobbles otherwise, within the wobble's size.
        let b = YarnLoop(frame: frame, within: screen, from: .zero, seed: 42)
        XCTAssertNotEqual(a.points, b.points)
        for (p, q) in zip(a.points, b.points) { XCTAssertLessThan(dist(p, q), 2 * YarnLoop.wobble + 0.01) }
    }

    func testAFollowedLoopMovesWithItsElementAndKeepsItsShape() {
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let loop = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 100, y: 40))
        // Moved 30 right and 12 down (y up): every point moves the same.
        let moved = loop.following(frame: frame.offsetBy(dx: 30, dy: -12), within: screen)
        XCTAssertEqual(moved.seed, loop.seed)
        XCTAssertEqual(moved.box, loop.box.offsetBy(dx: 30, dy: -12))
        XCTAssertEqual(moved.points.count, loop.points.count)
        for (p, q) in zip(loop.points, moved.points) {
            XCTAssertEqual(q.x - p.x, 30, accuracy: 0.01)
            XCTAssertEqual(q.y - p.y, -12, accuracy: 0.01)
        }
        // Not the loop a new circle would get there (its own wobble).
        let fresh = YarnLoop(frame: frame.offsetBy(dx: 30, dy: -12), within: screen, from: CGPoint(x: 100, y: 40))
        XCTAssertNotEqual(fresh.points, moved.points)
        // Grown: it still starts on the same side, just outside the element.
        let wider = CGRect(x: 380, y: 500, width: 300, height: 60)
        let grown = loop.following(frame: wider, within: screen)
        XCTAssertLessThan(grown.start.y, wider.minY)
        XCTAssertLessThan(dist(grown.start, grown.end), 40)
        for p in grown.points { XCTAssertFalse(wider.contains(p)) }
        // Moved off the display's edge: kept inside it, as a new loop is.
        let edge = loop.following(frame: CGRect(x: 1430, y: 500, width: 220, height: 44), within: screen)
        XCTAssertLessThanOrEqual(edge.box.maxX, screen.maxX - YarnLoop.screenInset + 0.001)
    }

    func testATinyElementGetsTheSmallestLoop() {
        for frame in [CGRect(x: 300, y: 300, width: 4, height: 4), CGRect(x: 300, y: 300, width: 0, height: 0),
                      CGRect(x: 300, y: 300, width: 11, height: 200)] {
            let box = YarnLoop.box(for: frame, within: screen)
            XCTAssertGreaterThanOrEqual(box.width, YarnLoop.minSide - 0.001)
            XCTAssertGreaterThanOrEqual(box.height, YarnLoop.minSide - 0.001)
            // Still centred on it.
            XCTAssertEqual(box.midX, frame.midX, accuracy: 0.001)
            XCTAssertEqual(box.midY, frame.midY, accuracy: 0.001)
        }
        XCTAssertGreaterThanOrEqual(YarnLoop.minSide, 12 + 2 * YarnLoop.margin)
    }

    func testAnElementThatFillsTheScreenIsLoopedInsideItsEdge() {
        let inner = screen.insetBy(dx: YarnLoop.screenInset, dy: YarnLoop.screenInset)
        for frame in [screen, screen.insetBy(dx: -50, dy: -50), CGRect(x: 2, y: 0, width: 1438, height: 880)] {
            let loop = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 700, y: 30))
            XCTAssertEqual(loop.box, inner)
            // The wobble and the overlap stay on the screen too.
            for p in loop.points { XCTAssertTrue(screen.insetBy(dx: 4, dy: 4).contains(p), "\(p)") }
        }
        // An element past the edge: its loop is pulled onto the screen.
        let off = YarnLoop.box(for: CGRect(x: 1500, y: 400, width: 40, height: 20), within: screen)
        XCTAssertTrue(inner.contains(off))
        XCTAssertEqual(off.width, YarnLoop.minSide, accuracy: 0.001)
        // Another display (left of the main one): its own area applies.
        let left = CGRect(x: -1920, y: 0, width: 1920, height: 1080)
        let box = YarnLoop.box(for: CGRect(x: -1900, y: 100, width: 300, height: 40), within: left)
        XCTAssertTrue(left.contains(box))
        XCTAssertEqual(box.minX, left.minX + YarnLoop.screenInset)
    }

    func testABadFrameStillGivesALoopOnTheScreen() {
        let loop = YarnLoop(frame: CGRect(x: CGFloat.nan, y: 0, width: 10, height: 10), within: screen, from: .zero)
        XCTAssertTrue(screen.contains(loop.box))
        for p in loop.points { XCTAssertTrue(p.x.isFinite && p.y.isFinite) }
    }

    func testProgressMapsToPointsAlongTheLoop() {
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let loop = YarnLoop(frame: frame, within: screen, from: CGPoint(x: 100, y: 40))
        XCTAssertEqual(loop.point(at: 0), loop.start)
        XCTAssertEqual(loop.point(at: 1), loop.end)
        // Out of range or NaN: clamped.
        XCTAssertEqual(loop.point(at: -1), loop.start)
        XCTAssertEqual(loop.point(at: 3), loop.end)
        XCTAssertEqual(loop.point(at: .nan), loop.start)
        // Even pace: equal steps of progress are equal lengths along it.
        var last = loop.point(at: 0)
        var steps: [CGFloat] = []
        for k in 1...100 {
            let p = loop.point(at: Double(k) / 100)
            steps.append(dist(p, last))
            last = p
        }
        let mean = loop.length / 100
        for s in steps { XCTAssertEqual(s, mean, accuracy: mean * 0.25) }
        // The drawn part ends where the ball is and grows with progress.
        var drawn: [CGPoint] = []
        loop.drawn(upTo: 0, into: &drawn)
        XCTAssertTrue(drawn.isEmpty)
        var count = 0
        for u in [0.1, 0.5, 0.9, 1.0] {
            loop.drawn(upTo: u, into: &drawn)
            XCTAssertEqual(drawn.first, loop.start)
            XCTAssertEqual(drawn.last, loop.point(at: u))
            XCTAssertGreaterThan(drawn.count, count)
            count = drawn.count
        }
    }

    func testTheLabelSitsOutsideTheLoopNearTheBall() {
        let bounds = CGRect(x: 0, y: 0, width: 1000, height: 700)
        let box = CGRect(x: 400, y: 300, width: 200, height: 50)
        let size = CGSize(width: 90, height: 20)
        // Ball on the lower half: below the loop; upper half: above it.
        let low = YarnLoop.labelRect(size: size, ball: CGPoint(x: 410, y: 305), box: box, bounds: bounds)
        XCTAssertLessThanOrEqual(low.maxY, box.minY)
        XCTAssertLessThan(abs(low.minX - 410), 20)
        let high = YarnLoop.labelRect(size: size, ball: CGPoint(x: 410, y: 345), box: box, bounds: bounds)
        XCTAssertGreaterThanOrEqual(high.minY, box.maxY)
        // No room below: above.
        let edge = CGRect(x: 400, y: 10, width: 200, height: 50)
        let r = YarnLoop.labelRect(size: size, ball: CGPoint(x: 410, y: 15), box: edge, bounds: bounds)
        XCTAssertGreaterThanOrEqual(r.minY, edge.maxY)
        // A loop round the whole screen: inside, in bounds, clear of the pill.
        let whole = bounds.insetBy(dx: 14, dy: 14)
        let pill = CGRect(x: 20, y: 16, width: 300, height: 30)
        let inside = YarnLoop.labelRect(size: size, ball: CGPoint(x: 30, y: 14), box: whole, bounds: bounds, avoid: pill)
        XCTAssertTrue(bounds.contains(inside))
        XCTAssertFalse(inside.intersects(pill))
        // Kept on the screen at the right edge.
        let right = YarnLoop.labelRect(size: size, ball: CGPoint(x: 995, y: 305), box: box, bounds: bounds)
        XCTAssertLessThanOrEqual(right.maxX, bounds.maxX)
    }
}

final class YarnCircleTimingTests: XCTestCase {
    func testTheLoopIsDrawnOnceInAboutEightTenthsOfASecond() {
        XCTAssertEqual(YarnCircleTiming.draw, 0.8, accuracy: 0.15)
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: 0, reduced: false), 0)
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: YarnCircleTiming.draw, reduced: false), 1)
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: 5, reduced: false), 1)
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: -1, reduced: false), 0)
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: .nan, reduced: false), 0)
        var last = -1.0
        for k in 0...40 {
            let u = YarnCircleTiming.progress(sinceArrived: Double(k) / 40 * YarnCircleTiming.draw, reduced: false)
            XCTAssertGreaterThanOrEqual(u, last)
            last = u
        }
        XCTAssertTrue(YarnCircleTiming.animating(sinceArrived: nil, sinceCleared: nil, reduced: false))
        XCTAssertTrue(YarnCircleTiming.animating(sinceArrived: 0.4, sinceCleared: nil, reduced: false))
        XCTAssertFalse(YarnCircleTiming.animating(sinceArrived: 0.9, sinceCleared: nil, reduced: false))
        XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 0.1, sinceCleared: nil, reduced: false), 1)
    }

    func testReducedMotionHasNoTripTheLoopFadesIn() {
        // The whole loop at once, fading in.
        XCTAssertEqual(YarnCircleTiming.progress(sinceArrived: 0, reduced: true), 1)
        XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: nil, sinceCleared: nil, reduced: true), 0)
        XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 0, sinceCleared: nil, reduced: true), 0)
        let mid = YarnCircleTiming.alpha(sinceArrived: YarnCircleTiming.fadeIn / 2, sinceCleared: nil, reduced: true)
        XCTAssertEqual(mid, 0.5, accuracy: 0.01)
        XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 2, sinceCleared: nil, reduced: true), 1)
        XCTAssertFalse(YarnCircleTiming.animating(sinceArrived: 1, sinceCleared: nil, reduced: true))
        // Its lead is the fade, not a roll and a trip.
        XCTAssertEqual(YarnCircleTiming.lead(pace: 1, reduced: true), YarnCircleTiming.fadeIn)
        XCTAssertEqual(YarnCircleTiming.lead(pace: 1, reduced: false),
                       GhostCursor.maxGlide + YarnCircleTiming.draw, accuracy: 1e-9)
        XCTAssertGreaterThan(YarnCircleTiming.lead(pace: 1.6, reduced: false), YarnCircleTiming.lead(pace: 1, reduced: false))
    }

    func testClearingFadesTheLoopOut() {
        for reduced in [false, true] {
            XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 5, sinceCleared: 0, reduced: reduced), 1)
            XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 5, sinceCleared: YarnCircleTiming.fadeOut / 2,
                                                  reduced: reduced), 0.5, accuracy: 0.01)
            XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 5, sinceCleared: 1, reduced: reduced), 0)
            XCTAssertTrue(YarnCircleTiming.animating(sinceArrived: 5, sinceCleared: 0.1, reduced: reduced))
            XCTAssertFalse(YarnCircleTiming.animating(sinceArrived: 5, sinceCleared: 1, reduced: reduced))
        }
        // Cleared mid-draw: it fades from where it is.
        XCTAssertEqual(YarnCircleTiming.alpha(sinceArrived: 0.3, sinceCleared: 0, reduced: false), 1)
    }

    func testTheBallGoesRoundTheLoopAndRestsAtItsEnd() {
        // As the window does it: roll to the loop's start, held; then the
        // loop drags it round.
        let frame = CGRect(x: 400, y: 500, width: 220, height: 44)
        let cat = CGPoint(x: 200, y: 40)
        let loop = YarnLoop(frame: frame, within: CGRect(x: 0, y: 0, width: 1440, height: 900), from: cat)
        var run = YarnPointer()
        run.point(to: loop.start, action: .focus, anchor: cat, pointer: .zero, screens: [], reduced: false, now: 0,
                  hold: true)
        // Not arrived yet: a drag does nothing.
        run.drag(to: CGPoint(x: 9999, y: 9999))
        XCTAssertNotEqual(run.position, CGPoint(x: 9999, y: 9999))
        var t = 0.0, arrived: Double?
        var angle = run.angle
        while t < 3 {
            t += 1.0 / 120
            _ = run.tick(now: t, anchor: cat)
            if arrived == nil, run.phase == .arrived { arrived = t }
            if let a = arrived {
                let u = YarnCircleTiming.progress(sinceArrived: t - a, reduced: false)
                run.drag(to: loop.point(at: u))
                // On the loop all the way.
                XCTAssertEqual(run.position, loop.point(at: u))
            }
            if arrived != nil, t - arrived! < YarnCircleTiming.draw, t - arrived! > 0.1 {
                XCTAssertNotEqual(run.angle, angle)  // it rolls as it goes
            }
            angle = run.angle
        }
        XCTAssertNotNil(arrived)
        XCTAssertEqual(run.position, loop.end)
        XCTAssertEqual(run.phase, .arrived)
        // Then it goes back to the cat.
        run.hide(anchor: cat, now: t)
        XCTAssertEqual(run.phase, .reeling)
    }

    func testDragNeedsAHeldBall() {
        var run = YarnPointer()
        run.point(to: CGPoint(x: 100, y: 100), action: .click, anchor: nil, pointer: .zero, screens: [],
                  reduced: true, now: 0)
        _ = run.tick(now: 0.01, anchor: nil)
        run.drag(to: CGPoint(x: 5, y: 5))
        XCTAssertEqual(run.position, CGPoint(x: 100, y: 100))
        // Reduced and held: it moves, without rolling.
        var held = YarnPointer()
        held.point(to: CGPoint(x: 100, y: 100), action: .focus, anchor: nil, pointer: .zero, screens: [],
                   reduced: true, now: 0, hold: true)
        _ = held.tick(now: 0.01, anchor: nil)
        held.drag(to: CGPoint(x: 140, y: 100))
        XCTAssertEqual(held.position, CGPoint(x: 140, y: 100))
        XCTAssertEqual(held.angle, 0)
        held.drag(to: CGPoint(x: CGFloat.nan, y: 0))
        XCTAssertEqual(held.position, CGPoint(x: 140, y: 100))
    }
}

final class CircleShowTests: XCTestCase {
    private let target = CircleTarget(x: 10, y: 20, w: 200, h: 40, label: "  Design review  ", holdMs: 4000)

    func testItDrawsThenClearsAfterTheLeadAndTheHold() {
        var s = CircleShow()
        XCTAssertFalse(s.active)
        XCTAssertEqual(s.circle(target, now: 100, lead: 1), [.draw(target, caption: "Design review")])
        XCTAssertTrue(s.active)
        XCTAssertEqual(s.deadline, 105)
        XCTAssertEqual(s.tick(now: 104.9), [])
        XCTAssertEqual(s.tick(now: 105), [.clear])
        XCTAssertFalse(s.active)
        XCTAssertEqual(s.tick(now: 200), [])
        // Cleared twice: once.
        XCTAssertEqual(s.clear(), [])
    }

    func testANewCircleReplacesTheLastAndClearEndsIt() {
        var s = CircleShow()
        _ = s.circle(target, now: 0, lead: 1)
        let other = CircleTarget(x: 0, y: 0, w: 5, h: 5)
        XCTAssertEqual(s.circle(other, now: 2, lead: 1), [.draw(other, caption: nil)])
        XCTAssertEqual(s.deadline, 2 + 1 + 4)
        XCTAssertEqual(s.clear(), [.clear])
        XCTAssertNil(s.deadline)
    }

    func testAMoveFollowsTheElementKeepingLabelAndHold() {
        var s = CircleShow()
        // Nothing shows: a late move is ignored.
        XCTAssertEqual(s.move(CircleFrame(x: 1, y: 2, w: 3, h: 4)), [])
        XCTAssertFalse(s.active)
        _ = s.circle(target, now: 100, lead: 1)
        let moved = CircleTarget(x: 30, y: 25, w: 200, h: 40, label: target.label, holdMs: 4000)
        XCTAssertEqual(s.move(CircleFrame(x: 30, y: 25, w: 200, h: 40)), [.move(moved)])
        XCTAssertEqual(s.current, moved)
        // The hold is not started again.
        XCTAssertEqual(s.deadline, 105)
        // The same frame again: nothing to do.
        XCTAssertEqual(s.move(CircleFrame(x: 30, y: 25, w: 200, h: 40)), [])
        // Cleared, then a move: ignored.
        _ = s.clear()
        XCTAssertEqual(s.move(CircleFrame(x: 0, y: 0, w: 10, h: 10)), [])
        XCTAssertFalse(s.active)
        // A move never ends the loop.
        XCTAssertFalse(CircleShow.endsCircle(EngineMessage.circleMove(CircleFrame(x: 0, y: 0, w: 1, h: 1))))
    }

    func testThePointerTakesOverWithoutAReel() {
        var s = CircleShow()
        _ = s.circle(target, now: 0, lead: 1)
        s.cancel()
        XCTAssertFalse(s.active)
        XCTAssertEqual(s.clear(), [])
        XCTAssertEqual(s.tick(now: 100), [])
    }

    func testANewRequestOrAStopEndsIt() {
        XCTAssertTrue(CircleShow.endsCircle(ShellMessage.typed("open notes")))
        XCTAssertTrue(CircleShow.endsCircle(ShellMessage.talkDown))
        XCTAssertTrue(CircleShow.endsCircle(ShellMessage.cancel))
        XCTAssertFalse(CircleShow.endsCircle(ShellMessage.getSettings))
        XCTAssertFalse(CircleShow.endsCircle(ShellMessage.talkUp))
        XCTAssertTrue(CircleShow.endsCircle(EngineMessage.status(state: .listening, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertTrue(CircleShow.endsCircle(EngineMessage.status(state: .stopped, line: "", ms: nil, dryRun: false, reason: nil)))
        // The request that drew it finishing does not clear it.
        XCTAssertFalse(CircleShow.endsCircle(EngineMessage.status(state: .done, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertFalse(CircleShow.endsCircle(EngineMessage.circleClear))
    }

    func testCaptionIsCutLikeThePointersLabel() {
        let long = CircleTarget(x: 0, y: 0, w: 1, h: 1, label: String(repeating: "a", count: 60))
        XCTAssertEqual(CircleShow.caption(long)?.count, GhostCursor.maxLabel)
        XCTAssertEqual(CircleShow.caption(CircleTarget(x: 0, y: 0, w: 1, h: 1, label: "a\nb")), "a b")
    }

    func testThePreviewIsAMadeUpFrameOnTheDisplay() {
        let visible = CGRect(x: 0, y: 0, width: 1440, height: 875)
        let f = CirclePreview.frame(in: visible)
        XCTAssertTrue(visible.contains(f))
        XCTAssertGreaterThan(f.width, 100)
        // On a display left of the main one too.
        let left = CGRect(x: -1920, y: 0, width: 1920, height: 1050)
        XCTAssertTrue(left.contains(CirclePreview.frame(in: left)))
        // As a `circle` message: engine space round-trips to the same frame.
        let t = CirclePreview.target(in: visible, mainHeight: 900)
        XCTAssertEqual(ScreenSpace.appKit(CGRect(x: t.x, y: t.y, width: t.w, height: t.h), mainHeight: 900), f)
        XCTAssertEqual(t.label, CirclePreview.label)
        XCTAssertEqual(t.holdMs, CirclePreview.holdMs)
    }
}
