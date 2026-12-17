import CoreGraphics
import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class StepBadgeTests: XCTestCase {
    func testBadgeTextOnlyForSeveralSteps() {
        XCTAssertEqual(StepBadge.text(step: 2, total: 3), "2/3")
        XCTAssertNil(StepBadge.text(step: 1, total: 1))
        XCTAssertNil(StepBadge.text(step: nil, total: 3))
        XCTAssertNil(StepBadge.text(step: 4, total: 3))
        XCTAssertNil(StepBadge.text(step: 0, total: 3))
    }

    func testOverlayLabelDropsTheStep() {
        let a = Annotation(x: 0, y: 0, w: 1, h: 1, label: " Send ", step: 2, total: 3)
        XCTAssertEqual(ShowMe.label(a), "Send")
        XCTAssertEqual(ShowMe.caption(a), "Send · 2 of 3")
    }

    func testBadgeSitsAfterTheLabelRightOfTheBall() {
        let bounds = CGRect(x: 0, y: 0, width: 600, height: 300)
        let l = StepBadge.layout(label: CGSize(width: 60, height: 20), badge: CGSize(width: 30, height: 20),
                                 ball: CGPoint(x: 100, y: 100), radius: 9, bounds: bounds)
        let label = try! XCTUnwrap(l.label)
        XCTAssertGreaterThan(label.minX, 100 + 9)
        XCTAssertEqual(l.badge.minX, label.maxX + StepBadge.gap, accuracy: 0.001)
        XCTAssertEqual(l.badge.midY, 100, accuracy: 0.001)
        XCTAssertFalse(l.badge.intersects(label))
    }

    func testBadgeStaysOnScreenAtEveryEdge() {
        let bounds = CGRect(x: 200, y: 50, width: 400, height: 200)
        let area = bounds.insetBy(dx: StepBadge.inset, dy: StepBadge.inset)
        let badge = CGSize(width: 30, height: 20)
        let balls = [CGPoint(x: 595, y: 150), CGPoint(x: 205, y: 150), CGPoint(x: 400, y: 52),
                     CGPoint(x: 400, y: 248), CGPoint(x: 598, y: 248), CGPoint(x: 150, y: 0)]
        for ball in balls {
            for label in [nil, CGSize(width: 80, height: 20), CGSize(width: 900, height: 20)] as [CGSize?] {
                let l = StepBadge.layout(label: label, badge: badge, ball: ball, radius: 9, bounds: bounds)
                XCTAssertTrue(area.contains(l.badge), "badge \(l.badge) off \(area) for \(ball)")
                if let r = l.label {
                    XCTAssertTrue(area.insetBy(dx: -0.001, dy: -0.001).contains(r), "label \(r) for \(ball)")
                    XCTAssertFalse(r.intersects(l.badge))
                }
            }
        }
    }

    func testNoRoomOnTheRightPutsTheGroupLeftOfTheBall() {
        let bounds = CGRect(x: 0, y: 0, width: 400, height: 200)
        let l = StepBadge.layout(label: CGSize(width: 60, height: 20), badge: CGSize(width: 30, height: 20),
                                 ball: CGPoint(x: 380, y: 100), radius: 9, bounds: bounds)
        XCTAssertLessThanOrEqual(l.badge.maxX, 380 - 9)
        XCTAssertLessThan(l.label!.maxX, l.badge.minX)
    }

    func testWiderTextMakesAWiderBadge() {
        XCTAssertEqual(StepBadge.size(textWidth: 4).height, StepBadge.height)
        XCTAssertGreaterThan(StepBadge.size(textWidth: 40).width, StepBadge.size(textWidth: 10).width)
    }
}

final class StepArrowTests: XCTestCase {
    private let screen = CGRect(x: 0, y: 0, width: 1440, height: 875)

    func testArrowRunsBetweenTheElementsOutsideBoth() throws {
        let old = CGRect(x: 100, y: 400, width: 80, height: 24)
        let new = CGRect(x: 400, y: 400, width: 80, height: 24)
        let a = try XCTUnwrap(StepArrow(from: old, to: new, within: screen))
        XCTAssertEqual(a.start.x, old.maxX + StepArrow.gap, accuracy: 0.001)
        XCTAssertEqual(a.end.x, new.minX - StepArrow.gap, accuracy: 0.001)
        XCTAssertEqual(a.start.y, old.midY, accuracy: 0.001)
        XCTAssertEqual(a.end.y, new.midY, accuracy: 0.001)
        XCTAssertFalse(old.insetBy(dx: -4, dy: -4).contains(a.start))
        XCTAssertFalse(new.insetBy(dx: -4, dy: -4).contains(a.end))
    }

    func testDiagonalArrowEndsOnTheRingEdges() throws {
        let old = CGRect(x: 100, y: 100, width: 40, height: 40)
        let new = CGRect(x: 500, y: 500, width: 40, height: 40)
        let a = try XCTUnwrap(StepArrow(from: old, to: new, within: screen))
        let ga = old.insetBy(dx: -StepArrow.gap, dy: -StepArrow.gap)
        let gb = new.insetBy(dx: -StepArrow.gap, dy: -StepArrow.gap)
        XCTAssertEqual(a.start.x, ga.maxX, accuracy: 0.001)
        XCTAssertEqual(a.start.y, ga.maxY, accuracy: 0.001)
        XCTAssertEqual(a.end.x, gb.minX, accuracy: 0.001)
        XCTAssertEqual(a.end.y, gb.minY, accuracy: 0.001)
    }

    func testNoArrowWhenTheElementsTouchOrOverlap() {
        XCTAssertNil(StepArrow(from: CGRect(x: 100, y: 100, width: 80, height: 24),
                               to: CGRect(x: 150, y: 110, width: 80, height: 24), within: screen))
        XCTAssertNil(StepArrow(from: CGRect(x: 100, y: 100, width: 80, height: 24),
                               to: CGRect(x: 190, y: 100, width: 80, height: 24), within: screen))
    }

    func testNoArrowIntoTheMenuBarOrOffTheVisibleArea() {
        // The visible part ends below the menu bar.
        let visible = CGRect(x: 0, y: 0, width: 1440, height: 875)
        let menuItem = CGRect(x: 300, y: 878, width: 50, height: 20)
        XCTAssertNil(StepArrow(from: CGRect(x: 300, y: 400, width: 80, height: 24), to: menuItem, within: visible))
        XCTAssertNil(StepArrow(from: menuItem, to: CGRect(x: 300, y: 400, width: 80, height: 24), within: visible))
    }

    func testTipAndWingsPointAlongTheArrow() {
        let a = StepArrow(start: CGPoint(x: 0, y: 0), end: CGPoint(x: 100, y: 0))
        XCTAssertEqual(a.tip(at: 0.5), CGPoint(x: 50, y: 0))
        XCTAssertEqual(a.tip(at: 2), a.end)
        let (w1, w2) = a.wings(at: a.end)
        XCTAssertLessThan(w1.x, 100)
        XCTAssertLessThan(w2.x, 100)
        XCTAssertEqual(w1.y, -w2.y, accuracy: 0.001)
        XCTAssertEqual(hypot(w1.x - 100, w1.y), StepArrow.headLength, accuracy: 0.001)
    }

    func testTimingDrawsHoldsAndFades() {
        XCTAssertEqual(StepArrowTiming.progress(since: 0, reduced: false), 0)
        XCTAssertEqual(StepArrowTiming.progress(since: StepArrowTiming.drawIn, reduced: false), 1)
        XCTAssertEqual(StepArrowTiming.progress(since: 0, reduced: true), 1)
        XCTAssertEqual(StepArrowTiming.alpha(since: 0.5), 1)
        XCTAssertGreaterThan(StepArrowTiming.alpha(since: 1.3), 0)
        XCTAssertLessThan(StepArrowTiming.alpha(since: 1.3), 1)
        XCTAssertEqual(StepArrowTiming.alpha(since: StepArrowTiming.end), 0)
        XCTAssertTrue(StepArrowTiming.animating(since: 1.4))
        XCTAssertFalse(StepArrowTiming.animating(since: StepArrowTiming.end))
    }
}
