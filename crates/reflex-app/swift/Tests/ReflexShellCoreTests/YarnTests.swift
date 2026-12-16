import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class YarnTests: XCTestCase {
    private let dt = 1.0 / 120

    private func assertFinite(_ s: YarnString, file: StaticString = #filePath, line: UInt = #line) {
        for p in s.points {
            XCTAssertTrue(p.x.isFinite && p.y.isFinite, "\(p)", file: file, line: line)
        }
    }

    func testStrandIsAShortChainOfFixedLength() {
        let s = YarnString(head: CGPoint(x: 100, y: 100), floorDepth: Yarn.radius)
        XCTAssertTrue((8...14).contains(s.points.count))
        XCTAssertEqual(s.points[0], CGPoint(x: 100, y: 100))
        XCTAssertEqual(s.totalLength, YarnString.length, accuracy: 0.01)
    }

    func testLengthHoldsWhileTheHeadMovesFastAndSlow() {
        var s = YarnString(head: .zero, floorDepth: Yarn.radius)
        let g = GhostCursor.Glide(from: .zero, to: CGPoint(x: 600, y: -250), reduced: false)
        var t = 0.0
        while t < g.duration + 1 {
            t += dt
            s.step(head: g.position(at: t), dt: dt)
            XCTAssertEqual(s.totalLength, YarnString.length, accuracy: 0.05)
        }
        // A jump of a whole screen in one step keeps it too.
        s.step(head: CGPoint(x: -2000, y: 900), dt: dt)
        XCTAssertEqual(s.totalLength, YarnString.length, accuracy: 0.05)
        assertFinite(s)
    }

    func testFollowsAMovedHeadAndTrailsBehind() {
        var s = YarnString(head: .zero, side: -1, floorDepth: Yarn.radius)
        let g = GhostCursor.Glide(from: .zero, to: CGPoint(x: 300, y: 0), reduced: false)
        var t = 0.0
        while t < g.duration {
            t += dt
            s.step(head: g.position(at: t), dt: dt)
        }
        let head = CGPoint(x: 300, y: 0)
        XCTAssertEqual(s.points[0], head)
        // Every point came along, and the tail is behind (left of) the ball.
        for p in s.points { XCTAssertLessThanOrEqual(hypot(p.x - head.x, p.y - head.y), YarnString.length + 0.01) }
        XCTAssertLessThan(s.points.last!.x, head.x)
        XCTAssertEqual(s.side, -1)
        // Going back left, it trails on the right.
        for k in 1...60 { s.step(head: CGPoint(x: 300 - CGFloat(k) * 4, y: 0), dt: dt) }
        XCTAssertEqual(s.side, 1)
        XCTAssertGreaterThan(s.points.last!.x, s.points[0].x)
    }

    func testSettlesToRestOnTheFloorAndStopsStepping() {
        var s = YarnString(head: .zero, floorDepth: Yarn.radius)
        for k in 1...30 { s.step(head: CGPoint(x: CGFloat(k) * 5, y: CGFloat(k) * 3), dt: dt) }
        XCTAssertFalse(s.atRest)
        let head = CGPoint(x: 150, y: 90)
        var steps = 0
        while !s.atRest && steps < 600 {
            s.step(head: head, dt: dt)
            steps += 1
        }
        XCTAssertTrue(s.atRest, "still moving after \(steps) steps")
        XCTAssertLessThan(Double(steps) * dt, 3)
        // It lies beside the ball, never below its bottom.
        for p in s.points { XCTAssertGreaterThanOrEqual(p.y, head.y - Yarn.radius - 0.01) }
        // At rest a step changes nothing; moving the head wakes it.
        let before = s
        s.step(head: head, dt: dt)
        XCTAssertEqual(s, before)
        s.step(head: CGPoint(x: 160, y: 90), dt: dt)
        XCTAssertFalse(s.atRest)
    }

    func testNoNaNsWithZeroOrOddTimeSteps() {
        var s = YarnString(head: .zero, floorDepth: Yarn.radius)
        for dt in [0, -1, .nan, .infinity, 10, 0] as [Double] {
            s.step(head: CGPoint(x: 10, y: 5), dt: dt)
            assertFinite(s)
            XCTAssertEqual(s.totalLength, YarnString.length, accuracy: 0.05)
        }
        // The head on top of every point (all coincident) is safe too.
        var same = YarnString(head: .zero, floorDepth: 0)
        same.step(head: .zero, dt: 0)
        assertFinite(same)
        // A non-finite head is ignored.
        s.step(head: CGPoint(x: CGFloat.nan, y: 0), dt: dt)
        assertFinite(s)
    }

    func testRestingStrandForReducedMotion() {
        let head = CGPoint(x: 64, y: 64)
        let s = YarnString.resting(head: head, floorDepth: Yarn.radius)
        XCTAssertTrue(s.atRest)
        XCTAssertEqual(s.points[0], head)
        XCTAssertLessThan(s.points.last!.x, head.x)
        XCTAssertEqual(s.totalLength, YarnString.length, accuracy: 0.05)
        // The same every time.
        XCTAssertEqual(s.points, YarnString.resting(head: head, floorDepth: Yarn.radius).points)
    }

    func testRollIsDistanceOverRadiusClockwiseGoingRight() {
        let r = Yarn.radius
        let right = Yarn.roll(0, from: .zero, to: CGPoint(x: r, y: 0))
        XCTAssertEqual(right, -1, accuracy: 1e-9)
        let left = Yarn.roll(0, from: .zero, to: CGPoint(x: -r * 0.5, y: 0))
        XCTAssertEqual(left, 0.5, accuracy: 1e-9)
        // Along a diagonal it is the whole distance travelled.
        XCTAssertEqual(Yarn.roll(0, from: .zero, to: CGPoint(x: 3 * r, y: 4 * r)), -5, accuracy: 1e-9)
        // It accumulates and stays bounded; no motion, no roll.
        var a: CGFloat = 0
        for _ in 0..<1000 { a = Yarn.roll(a, from: .zero, to: CGPoint(x: 37, y: 0)) }
        XCTAssertLessThan(abs(a), 2 * .pi)
        XCTAssertEqual(Yarn.roll(0.3, from: CGPoint(x: 5, y: 5), to: CGPoint(x: 5, y: 5)), 0.3)
        XCTAssertEqual(Yarn.roll(0.3, from: .zero, to: CGPoint(x: CGFloat.nan, y: 0)), 0.3)
    }

    func testPatSquashesThenHopsAndEnds() {
        // Squashed flat early: wider and lower, on the ground.
        let squash = Yarn.pose(.click, at: Yarn.pat * 0.125, reduced: false)!
        XCTAssertLessThan(squash.scaleY, 0.8)
        XCTAssertGreaterThan(squash.scaleX, 1.1)
        XCTAssertEqual(squash.lift, 0)
        // Then a small hop up.
        let hop = Yarn.pose(.press, at: Yarn.pat * 0.6, reduced: false)!
        XCTAssertGreaterThan(hop.lift, 2)
        XCTAssertLessThanOrEqual(hop.lift, 4)
        XCTAssertNil(Yarn.pose(.click, at: Yarn.pat, reduced: false))
        XCTAssertNil(Yarn.pose(.click, at: -0.01, reduced: false))
        // Quick: within the one-shot limit.
        XCTAssertLessThanOrEqual(Yarn.pat, Motion.maxDuration)
    }

    func testWiggleAndNudge() {
        let w = Yarn.pose(.type, at: Yarn.wiggle / 12, reduced: false)!
        XCTAssertNotEqual(w.tilt, 0)
        XCTAssertEqual(w.scaleY, 1)
        // It dies out.
        let late = Yarn.pose(.type, at: Yarn.wiggle * 0.95 - Yarn.wiggle / 12, reduced: false)!
        XCTAssertLessThan(abs(late.tilt), abs(w.tilt))
        let n = Yarn.pose(.focus, at: Yarn.nudge / 2, reduced: false)!
        XCTAssertGreaterThan(n.shift, 2)
        XCTAssertEqual(n.lift, 0)
        XCTAssertNil(Yarn.pose(.focus, at: Yarn.nudge, reduced: false))
    }

    func testReducedMotionMakesNoMove() {
        for a in [PointerAction.press, .click, .type, .focus] {
            for t in stride(from: 0.0, to: 0.6, by: 0.05) {
                XCTAssertNil(Yarn.pose(a, at: t, reduced: true))
            }
        }
        XCTAssertNil(Yarn.pose(.click, at: .nan, reduced: false))
    }
}
