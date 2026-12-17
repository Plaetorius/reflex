import CoreGraphics
import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class ShapeBoardTests: XCTestCase {
    private func box(_ id: String, hold: UInt64 = 1000, x: Double = 10) -> ScreenShape {
        ScreenShape(id: id, kind: .box, x: x, y: 20, w: 30, h: 40, holdMs: hold)
    }

    func testSeveralHeldReplacedInPlaceAndExpire() {
        var b = ShapeBoard()
        b.add(box("a", hold: 1000), now: 0)
        b.add(box("b", hold: 3000), now: 0)
        b.add(box("a", hold: 5000, x: 99), now: 1)
        XCTAssertEqual(b.shapes.map(\.shape.id), ["a", "b"])
        XCTAssertEqual(b.shapes[0].shape.x, 99)
        XCTAssertEqual(b.nextDeadline, 3)
        XCTAssertFalse(b.tick(now: 2.9))
        XCTAssertTrue(b.tick(now: 3))
        XCTAssertEqual(b.shapes.map(\.shape.id), ["a"])
        XCTAssertTrue(b.tick(now: 6))
        XCTAssertTrue(b.isEmpty)
    }

    func testMoveKeepsTheRestAndShiftsAnArrowEnd() {
        var b = ShapeBoard()
        b.add(ScreenShape(id: "a", kind: .arrow, x: 10, y: 10, w: 20, h: 20, toX: 100, toY: 100, label: "L", number: 3), now: 0)
        XCTAssertTrue(b.move(id: "a", to: CircleFrame(x: 15, y: 5, w: 20, h: 20)))
        let s = b.shapes[0].shape
        XCTAssertEqual(s.toX, 105)
        XCTAssertEqual(s.toY, 95)
        XCTAssertEqual(s.label, "L")
        XCTAssertEqual(s.number, 3)
        XCTAssertFalse(b.move(id: "nope", to: CircleFrame(x: 0, y: 0, w: 1, h: 1)))
    }

    func testClearOneOrAll() {
        var b = ShapeBoard()
        b.add(box("a"), now: 0)
        b.add(box("b"), now: 0)
        XCTAssertTrue(b.clear(id: "a"))
        XCTAssertFalse(b.clear(id: "a"))
        XCTAssertTrue(b.clear())
        XCTAssertTrue(b.isEmpty)
        XCTAssertFalse(b.clear())
    }
}

final class ShapeGeometryTests: XCTestCase {
    // One 1440 x 900 display; the menu bar 25 pt, the Dock 70 pt.
    private let screen = (frame: CGRect(x: 0, y: 0, width: 1440, height: 900),
                          visible: CGRect(x: 0, y: 70, width: 1440, height: 805))

    private func place(_ s: ScreenShape) -> PlacedShape? {
        ShapeGeometry.place(s, mainHeight: 900, screens: [screen])
    }

    func testMenuBarStripAndDrawableArea() {
        XCTAssertEqual(ShapeGeometry.menuBarStrip(frame: screen.frame, visible: screen.visible),
                       CGRect(x: 0, y: 875, width: 1440, height: 25))
        // A hidden menu bar still keeps the minimum strip.
        XCTAssertEqual(ShapeGeometry.menuBarStrip(frame: screen.frame, visible: screen.frame).height,
                       ShapeGeometry.minMenuBar)
        XCTAssertEqual(ShapeGeometry.drawable(frame: screen.frame, visible: screen.visible).maxY, 875)
    }

    func testShapesInTheMenuBarAreDropped() {
        XCTAssertNil(place(ScreenShape(id: "m", kind: .box, x: 300, y: 2, w: 40, h: 18)))
        XCTAssertNil(place(ScreenShape(id: "m", kind: .circle, x: 300, y: 20, w: 40, h: 18)))
        // An arrow pointing into it, or whose line crosses it.
        XCTAssertNil(place(ScreenShape(id: "m", kind: .arrow, x: 300, y: 400, w: 40, h: 18, toX: 320, toY: 5)))
        // Below it, drawn; converted to AppKit space.
        let p = place(ScreenShape(id: "ok", kind: .box, x: 300, y: 100, w: 40, h: 20))
        XCTAssertEqual(p?.frame, CGRect(x: 300, y: 780, width: 40, height: 20))
        // Off every display: dropped.
        XCTAssertNil(place(ScreenShape(id: "off", kind: .box, x: 3000, y: 100, w: 40, h: 20)))
    }

    func testArrowStartsOutsideItsElementAndEndsAtItsPoint() throws {
        let p = try XCTUnwrap(place(ScreenShape(id: "a", kind: .arrow, x: 100, y: 400, w: 40, h: 20, toX: 500, toY: 410)))
        let a = try XCTUnwrap(p.arrow)
        XCTAssertEqual(a.end, CGPoint(x: 500, y: 490))
        XCTAssertEqual(a.start.x, 140 + ShapeGeometry.ringOutset, accuracy: 0.001)
        XCTAssertTrue(p.extent.contains(a.start) && p.extent.contains(a.end))
        // From a point (no size): starts there.
        let q = try XCTUnwrap(place(ScreenShape(id: "b", kind: .arrow, x: 100, y: 400, w: 0, h: 0, toX: 300, toY: 400)))
        XCTAssertEqual(q.arrow?.start, CGPoint(x: 100, y: 500))
    }

    func testBadgeAndLabelStayInBounds() throws {
        let bounds = CGRect(x: 0, y: 70, width: 1440, height: 805)
        for (x, y) in [(0.0, 30.0), (1420.0, 30.0), (0.0, 820.0), (1400.0, 820.0), (700.0, 400.0)] {
            for kind in ShapeKind.allCases {
                let s = ScreenShape(id: "s", kind: kind, x: x, y: y, w: 20, h: 10, toX: 700, toY: 400, label: "A long label here", number: 4)
                guard let p = place(s) else { continue }
                let badge = ShapeGeometry.numberRect(for: p, bounds: bounds)
                XCTAssertTrue(bounds.contains(badge), "\(kind) badge \(badge) at \(x),\(y)")
                let label = ShapeGeometry.labelRect(size: CGSize(width: 120, height: 20), for: p, bounds: bounds)
                XCTAssertTrue(bounds.contains(label), "\(kind) label \(label) at \(x),\(y)")
            }
        }
    }

    func testLabelGoesUnderAndALabelShapeIsCentred() throws {
        let bounds = CGRect(x: 0, y: 0, width: 1440, height: 875)
        let p = try XCTUnwrap(place(ScreenShape(id: "b", kind: .box, x: 300, y: 100, w: 40, h: 20)))
        let r = ShapeGeometry.labelRect(size: CGSize(width: 60, height: 20), for: p, bounds: bounds)
        XCTAssertLessThan(r.maxY, p.frame.minY)
        let l = try XCTUnwrap(place(ScreenShape(id: "l", kind: .label, x: 300, y: 100, w: 40, h: 20, label: "Hi")))
        let c = ShapeGeometry.labelRect(size: CGSize(width: 60, height: 20), for: l, bounds: bounds)
        XCTAssertEqual(c.midX, l.frame.midX, accuracy: 0.001)
        XCTAssertEqual(c.midY, l.frame.midY, accuracy: 0.001)
    }

    func testBadgeSitsOnTheTopLeftCorner() throws {
        let p = try XCTUnwrap(place(ScreenShape(id: "b", kind: .box, x: 300, y: 100, w: 40, h: 20, number: 1)))
        let r = ShapeGeometry.numberRect(for: p, bounds: CGRect(x: 0, y: 0, width: 1440, height: 875))
        XCTAssertEqual(r.midX, p.frame.minX - ShapeGeometry.ringOutset, accuracy: 0.001)
        XCTAssertEqual(r.midY, p.frame.maxY + ShapeGeometry.ringOutset, accuracy: 0.001)
    }
}

final class CloseHoverTests: XCTestCase {
    private let area = CGRect(x: 0, y: 70, width: 1440, height: 805)
    private let drawing = CGRect(x: 300, y: 300, width: 100, height: 50)

    func testShowsOverADrawingStaysOnTheXAndGoesAfterAGrace() throws {
        var h = CloseHover()
        let d = [(extent: drawing, area: area)]
        XCTAssertNil(h.update(pointer: CGPoint(x: 10, y: 100), drawings: d, now: 0))
        let x = try XCTUnwrap(h.update(pointer: CGPoint(x: 350, y: 320), drawings: d, now: 1))
        XCTAssertEqual(x, CloseHover.xRect(for: drawing, area: area))
        // Near counts too.
        XCTAssertNotNil(h.update(pointer: CGPoint(x: drawing.maxX + 10, y: 320), drawings: d, now: 1.1))
        // On the X itself it stays, however long.
        XCTAssertEqual(h.update(pointer: CGPoint(x: x.midX, y: x.midY), drawings: d, now: 10), x)
        // Away: still there within the grace, then gone.
        XCTAssertEqual(h.update(pointer: CGPoint(x: 1000, y: 700), drawings: d, now: 11), x)
        XCTAssertNil(h.update(pointer: CGPoint(x: 1000, y: 700), drawings: d, now: 11 + CloseHover.grace))
        // No drawings: none.
        _ = h.update(pointer: CGPoint(x: 350, y: 320), drawings: d, now: 20)
        XCTAssertNil(h.update(pointer: CGPoint(x: 350, y: 320), drawings: [], now: 20))
    }

    func testTheXIsNearItsDrawingAndNeverInTheMenuBar() {
        let x = CloseHover.xRect(for: drawing, area: area)
        XCTAssertEqual(x.midX, drawing.maxX + 4, accuracy: 0.001)
        XCTAssertEqual(x.midY, drawing.maxY + 4, accuracy: 0.001)
        // A drawing at the top-right corner of the visible area.
        let corner = CGRect(x: 1400, y: 850, width: 40, height: 25)
        let y = CloseHover.xRect(for: corner, area: area)
        XCTAssertLessThanOrEqual(y.maxY, area.maxY)
        XCTAssertLessThanOrEqual(y.maxX, area.maxX)
    }
}

final class MuteAndDataTextTests: XCTestCase {
    func testMenuBarLookMuted() {
        let m = MenuBarLook.of(dryRun: false, listening: true, engineUp: true, muted: true)
        XCTAssertTrue(m.muted)
        XCTAssertFalse(m.dot)
        XCTAssertFalse(MenuBarLook.of(dryRun: false, listening: false, engineUp: false, muted: true).muted)
        XCTAssertTrue(MenuBarLook.toolTip(dryRun: false, listening: true, engineUp: true, muted: true).contains("muted"))
    }

    func testHandsFreeSaysItNeedsReflex() {
        XCTAssertTrue(SettingsText.handsFreeDetail.contains("\u{201C}Reflex\u{201D}"))
        XCTAssertTrue(SettingsText.handsFree(listening: true, muted: false).hasSuffix(SettingsText.listeningNow))
        XCTAssertTrue(SettingsText.handsFree(listening: true, muted: true).contains("Muted"))
    }

    func testDestinationsText() {
        XCTAssertEqual(DestinationsText.note([]), "Nothing leaves this Mac")
        XCTAssertEqual(DestinationsText.note(nil), DestinationsText.unknown)
        XCTAssertNil(DestinationsText.note([Destination(name: "a", host: "", local: true, sends: [])]))
        let cloud = DestinationsText.row(Destination(name: "Cloud", host: "api.example.com", local: false,
                                                     sends: ["request text", " ", "routine names"]))
        XCTAssertEqual(cloud.title, "Cloud")
        XCTAssertEqual(cloud.detail, "api.example.com · sends request text, routine names")
        let local = DestinationsText.row(Destination(name: "", host: "", local: true, sends: ["audio"]))
        XCTAssertEqual(local.title, "Unnamed")
        XCTAssertEqual(local.detail, "On this Mac · keeps audio")
    }
}
