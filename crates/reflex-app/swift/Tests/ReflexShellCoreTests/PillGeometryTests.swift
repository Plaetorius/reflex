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
        let collapsed = PillGeometry.panelFrame(anchor: anchor, expanded: false, above: nil)
        let expanded = PillGeometry.panelFrame(anchor: anchor, expanded: true, above: nil)
        let withLine = PillGeometry.panelFrame(anchor: anchor, pillWidth: PillGeometry.lineWidth(forText: 300, glyph: true),
                                               above: nil)
        let withPrompt = PillGeometry.panelFrame(anchor: anchor, expanded: false, above: PillGeometry.confirmSize)
        XCTAssertEqual(collapsed.midX, anchor.x)
        XCTAssertEqual(expanded.midX, anchor.x)
        XCTAssertEqual(withLine.midX, anchor.x)
        XCTAssertEqual(collapsed.minY, expanded.minY)
        // A line is shown in the pill: wider, never taller.
        XCTAssertEqual(withLine.height, collapsed.height)
        XCTAssertGreaterThan(withLine.width, collapsed.width)
        XCTAssertEqual(withPrompt.minY, collapsed.minY)
        XCTAssertGreaterThan(withPrompt.height, collapsed.height)
        XCTAssertEqual(PillGeometry.anchor(ofPanel: expanded), anchor)
        XCTAssertEqual(PillGeometry.anchor(ofPanel: withLine), anchor)
    }

    func testLineWidthBounds() {
        // Short lines ("Listening…") keep the collapsed pill: the compact form.
        XCTAssertEqual(PillGeometry.lineWidth(forText: 50, glyph: true), PillGeometry.collapsed.width)
        XCTAssertEqual(PillGeometry.lineWidth(forText: 2000, glyph: true), PillGeometry.maxLineWidth)
        XCTAssertEqual(PillGeometry.lineWidth(forText: 300, glyph: false), 328)
        XCTAssertEqual(PillGeometry.lineWidth(forText: 300, glyph: true), 348)
        XCTAssertEqual(PillGeometry.lineWidth(forText: 200, glyph: false, trailing: 60), 288)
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

final class PillFaceTests: XCTestCase {
    func testTypingWinsThenTheLineShowsInThePill() {
        XCTAssertEqual(PillFace.of(editing: true, hasLine: true, engineDown: true), .field)
        XCTAssertEqual(PillFace.of(editing: false, hasLine: true, engineDown: false), .line)
        XCTAssertEqual(PillFace.of(editing: false, hasLine: false, engineDown: true), .line)
        XCTAssertEqual(PillFace.of(editing: false, hasLine: false, engineDown: false), .field)
    }
}

final class PillPresenceTests: XCTestCase {
    func testPinnedPillIsAlwaysThePill() {
        XCTAssertEqual(PillPresence.of(pinned: true, popUpOpen: false, hasLine: false, confirmOpen: false), .pinned)
        XCTAssertEqual(PillPresence.of(pinned: true, popUpOpen: false, hasLine: true, confirmOpen: true), .pinned)
    }

    func testHiddenPillComesBackOnlyWhileARequestHasSomethingToShow() {
        XCTAssertEqual(PillPresence.of(pinned: false, popUpOpen: false, hasLine: false, confirmOpen: false), .hidden)
        // Speaking, a result, a notice: the same pill, compact, at its spot.
        XCTAssertEqual(PillPresence.of(pinned: false, popUpOpen: false, hasLine: true, confirmOpen: false), .transient)
        XCTAssertEqual(PillPresence.of(pinned: false, popUpOpen: false, hasLine: false, confirmOpen: true), .transient)
        // Nothing left: it leaves again (a hidden pill stays hidden).
        XCTAssertEqual(PillPresence.of(pinned: false, popUpOpen: false, hasLine: false, confirmOpen: false), .hidden)
        XCTAssertTrue(PillPresence.transient.atAnchor)
        XCTAssertTrue(PillPresence.pinned.atAnchor)
        XCTAssertFalse(PillPresence.popUp.atAnchor)
    }

    func testPopUpWinsOverATransientLine() {
        XCTAssertEqual(PillPresence.of(pinned: false, popUpOpen: true, hasLine: true, confirmOpen: false), .popUp)
    }
}

final class HoverCloseTests: XCTestCase {
    // The pill at (8, 8) 168 x 30 in its panel; the x on its top-left corner.
    let pill = CGRect(x: 8, y: 8, width: 168, height: 30)
    let button = CGRect(x: 3, y: 27, width: 16, height: 16)

    func testShownExactlyWhileThePointerIsOverThePillOrTheButton() {
        XCTAssertTrue(HoverClose.visible(pointer: CGPoint(x: 90, y: 20), pill: pill, button: button, dragging: false))
        // On the part of the x that sticks out of the pill.
        XCTAssertTrue(HoverClose.visible(pointer: CGPoint(x: 4, y: 42), pill: pill, button: button, dragging: false))
        // In the panel's transparent margin, or anywhere else: hidden.
        XCTAssertFalse(HoverClose.visible(pointer: CGPoint(x: 180, y: 4), pill: pill, button: button, dragging: false))
        XCTAssertFalse(HoverClose.visible(pointer: CGPoint(x: 900, y: 900), pill: pill, button: button, dragging: false))
    }

    func testHiddenWhileDraggingAndWhenNotOffered() {
        XCTAssertFalse(HoverClose.visible(pointer: CGPoint(x: 90, y: 20), pill: pill, button: button, dragging: true))
        XCTAssertFalse(HoverClose.visible(pointer: CGPoint(x: 90, y: 20), pill: pill, button: button, dragging: false,
                                          available: false))
    }

    func testAPillThatShrankAwayFromThePointerHidesIt() {
        // The pill showed a wide line under the pointer, then the line hid
        // and the pill shrank: the same pointer is now outside.
        let wide = CGRect(x: 8, y: 8, width: 400, height: 30)
        let p = CGPoint(x: 380, y: 20)
        XCTAssertTrue(HoverClose.visible(pointer: p, pill: wide, button: button, dragging: false))
        XCTAssertFalse(HoverClose.visible(pointer: p, pill: pill, button: button, dragging: false))
    }
}
