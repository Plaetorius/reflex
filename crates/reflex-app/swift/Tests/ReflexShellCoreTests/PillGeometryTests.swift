import XCTest
@testable import ReflexShellCore

final class PillGeometryTests: XCTestCase {
    func testCollapsedIsSmallAndExpandedIsOneLine() {
        let c = PillGeometry.pillSize(expanded: false)
        let e = PillGeometry.pillSize(expanded: true)
        XCTAssertTrue((28...30).contains(c.height))
        XCTAssertTrue((150...180).contains(c.width))
        XCTAssertEqual(e.width, 320)
        XCTAssertEqual(e.height, c.height)  // never taller than one line
    }

    func testPanelGrowsSidewaysAndUpwardFromTheAnchor() {
        let anchor = CGPoint(x: 700, y: 100)
        let collapsed = PillGeometry.panelFrame(anchor: anchor, expanded: false, resultWidth: nil)
        let expanded = PillGeometry.panelFrame(anchor: anchor, expanded: true, resultWidth: nil)
        let withResult = PillGeometry.panelFrame(anchor: anchor, expanded: false,
                                                 resultWidth: PillGeometry.resultWidth(forText: 200))
        XCTAssertEqual(collapsed.midX, anchor.x)
        XCTAssertEqual(expanded.midX, anchor.x)
        XCTAssertEqual(collapsed.minY, expanded.minY)
        XCTAssertEqual(withResult.minY, collapsed.minY)
        XCTAssertGreaterThan(withResult.height, collapsed.height)
        XCTAssertEqual(PillGeometry.anchor(ofPanel: expanded), anchor)
    }

    func testResultWidthBounds() {
        XCTAssertEqual(PillGeometry.resultWidth(forText: 10), PillGeometry.expandedWidth)
        XCTAssertEqual(PillGeometry.resultWidth(forText: 2000), PillGeometry.maxResultWidth)
        XCTAssertEqual(PillGeometry.resultWidth(forText: 376), 400)
    }

    func testClampKeepsThePillOnAScreen() {
        let main = CGRect(x: 0, y: 80, width: 1512, height: 864)
        let left = CGRect(x: -1920, y: 0, width: 1920, height: 1050)
        let f = CGRect(x: 100, y: 200, width: 184, height: 46)
        XCTAssertEqual(PillGeometry.clamp(f, to: [main]), f)  // already inside
        // Off the bottom and right of the main screen: pulled back inside.
        let off = PillGeometry.clamp(CGRect(x: 1450, y: 20, width: 184, height: 46), to: [main])
        XCTAssertTrue(main.contains(off))
        // A screen that is gone: moved to the nearest remaining one.
        let gone = PillGeometry.clamp(CGRect(x: -1000, y: 500, width: 184, height: 46), to: [main])
        XCTAssertTrue(main.contains(gone))
        // Mostly on the left screen: stays there.
        let onLeft = PillGeometry.clamp(CGRect(x: -150, y: 500, width: 184, height: 46), to: [main, left])
        XCTAssertTrue(left.contains(onLeft))
        let d = PillGeometry.defaultAnchor(visible: main)
        XCTAssertEqual(d.x, main.midX)
        XCTAssertGreaterThan(d.y, main.minY)
    }

    func testHideHintOnlyOnce() {
        var v = PillVisibility()
        XCTAssertTrue(v.shown)
        XCTAssertEqual(v.hide(), PillVisibility.hint)
        XCTAssertFalse(v.shown)
        v.show()
        XCTAssertTrue(v.shown)
        XCTAssertNil(v.hide())
        XCTAssertNil(PillVisibility(shown: true, hintGiven: true).hidden())
    }
}

private extension PillVisibility {
    func hidden() -> String? {
        var c = self
        return c.hide()
    }
}

final class PillClickTests: XCTestCase {
    let badge = CGRect(x: 8, y: 8, width: 28, height: 14)

    func testBadgeClickTogglesAndNeverExpands() {
        XCTAssertEqual(PillClick.at(CGPoint(x: 20, y: 15), badge: badge, expanded: false), .toggleMode)
        XCTAssertEqual(PillClick.at(CGPoint(x: 20, y: 15), badge: badge, expanded: true), .toggleMode)
        // A little outside the small badge still counts.
        XCTAssertEqual(PillClick.at(CGPoint(x: 6, y: 4), badge: badge, expanded: false), .toggleMode)
    }

    func testElsewhereExpandsOnlyWhenCollapsed() {
        XCTAssertEqual(PillClick.at(CGPoint(x: 100, y: 15), badge: badge, expanded: false), .expand)
        XCTAssertEqual(PillClick.at(CGPoint(x: 100, y: 15), badge: badge, expanded: true), .none)
        // No badge (the result line): never a toggle.
        XCTAssertEqual(PillClick.at(CGPoint(x: 20, y: 15), badge: .null, expanded: false), .expand)
    }
}
