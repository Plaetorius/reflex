import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class GhostCursorTests: XCTestCase {
    func testTopLeftToAppKitOnTheMainDisplay() {
        // A 1440 x 900 main display: a button 100 pt from the top.
        let r = ScreenSpace.appKit(CGRect(x: 200, y: 100, width: 80, height: 20), mainHeight: 900)
        XCTAssertEqual(r, CGRect(x: 200, y: 780, width: 80, height: 20))
        // The top-left corner of the main display is AppKit's (0, 900).
        XCTAssertEqual(ScreenSpace.appKit(CGRect(x: 0, y: 0, width: 0, height: 0), mainHeight: 900).origin,
                       CGPoint(x: 0, y: 900))
    }

    func testOtherDisplaysShareTheGlobalSpace() {
        // A display to the left (x < 0) and one above the main one (y < 0
        // in the engine's space) convert with the same formula.
        let left = ScreenSpace.appKit(CGRect(x: -1200, y: 300, width: 10, height: 10), mainHeight: 900)
        XCTAssertEqual(left.origin, CGPoint(x: -1200, y: 590))
        let above = ScreenSpace.appKit(CGRect(x: 100, y: -500, width: 10, height: 10), mainHeight: 900)
        XCTAssertEqual(above.origin, CGPoint(x: 100, y: 1390))
        let screens = [CGRect(x: 0, y: 0, width: 1440, height: 900), CGRect(x: -1920, y: 0, width: 1920, height: 1080),
                       CGRect(x: 0, y: 900, width: 1440, height: 900)]
        // A target on the left display stays where it is.
        let t = PointerTarget(x: -1000, y: 200, w: 100, h: 40, action: .click, label: nil)
        XCTAssertEqual(GhostCursor.tip(of: t, mainHeight: 900, screens: screens), CGPoint(x: -950, y: 680))
        // One above the main display lands on the display above.
        let up = PointerTarget(x: 700, y: -400, w: 40, h: 20, action: .press, label: nil)
        XCTAssertEqual(GhostCursor.tip(of: up, mainHeight: 900, screens: screens), CGPoint(x: 720, y: 1290))
    }

    func testOffScreenTargetIsKeptOnTheNearestDisplay() {
        let screens = [CGRect(x: 0, y: 0, width: 1440, height: 900)]
        XCTAssertEqual(ScreenSpace.clamp(CGPoint(x: 2000, y: 450), to: screens), CGPoint(x: 1439, y: 450))
        XCTAssertEqual(ScreenSpace.clamp(CGPoint(x: 10, y: 10), to: screens), CGPoint(x: 10, y: 10))
        XCTAssertEqual(ScreenSpace.clamp(CGPoint(x: 5, y: 5), to: []), CGPoint(x: 5, y: 5))
    }

    func testTipByAction() {
        let f = CGRect(x: 100, y: 100, width: 200, height: 24)
        XCTAssertEqual(GhostCursor.tip(of: f, action: .click), CGPoint(x: 200, y: 112))
        XCTAssertEqual(GhostCursor.tip(of: f, action: .press), CGPoint(x: 200, y: 112))
        // A text field: where the caret is, just inside its left.
        XCTAssertEqual(GhostCursor.tip(of: f, action: .type), CGPoint(x: 114, y: 112))
        XCTAssertEqual(GhostCursor.tip(of: CGRect(x: 0, y: 0, width: 10, height: 10), action: .focus),
                       CGPoint(x: 5, y: 5))
    }

    func testLabelIsTrimmedAndCut() {
        func t(_ l: String?) -> PointerTarget { PointerTarget(x: 0, y: 0, w: 1, h: 1, action: .click, label: l) }
        XCTAssertNil(GhostCursor.label(t(nil)))
        XCTAssertNil(GhostCursor.label(t("   ")))
        XCTAssertEqual(GhostCursor.label(t(" Send ")), "Send")
        XCTAssertEqual(GhostCursor.label(t("two\nlines")), "two lines")
        let long = GhostCursor.label(t(String(repeating: "a", count: 60)))!
        XCTAssertEqual(long.count, GhostCursor.maxLabel)
        XCTAssertTrue(long.hasSuffix("…"))
    }

    func testGlideTimingIsShortAndScalesWithDistance() {
        XCTAssertEqual(GhostCursor.glideDuration(distance: 0, reduced: false), 0)
        XCTAssertEqual(GhostCursor.glideDuration(distance: 500, reduced: true), 0)
        let near = GhostCursor.glideDuration(distance: 100, reduced: false)
        let far = GhostCursor.glideDuration(distance: 3000, reduced: false)
        XCTAssertGreaterThanOrEqual(near, GhostCursor.minGlide)
        XCTAssertLessThanOrEqual(far, GhostCursor.maxGlide)
        XCTAssertLessThan(near, far)
        // About 200 ms for a typical trip.
        XCTAssertEqual(GhostCursor.glideDuration(distance: 300, reduced: false), 0.21, accuracy: 0.02)
    }

    func testGlideStartsAndEndsOnItsPointsAndArcsUp() {
        let g = GhostCursor.Glide(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 400, y: 0), reduced: false)
        XCTAssertEqual(g.position(at: 0), CGPoint(x: 0, y: 0))
        let end = g.position(at: g.duration)
        XCTAssertEqual(end.x, 400, accuracy: 0.001)
        XCTAssertEqual(end.y, 0, accuracy: 0.001)
        XCTAssertTrue(g.done(at: g.duration))
        XCTAssertFalse(g.done(at: g.duration / 2))
        // Halfway in time it is past halfway in space (ease-out), and above
        // the straight line (the arc).
        let mid = g.position(at: g.duration / 2)
        XCTAssertGreaterThan(mid.x, 200)
        XCTAssertGreaterThan(mid.y, 0)
        XCTAssertLessThanOrEqual(g.control.y, 48)
        // Right to left arcs up as well.
        let back = GhostCursor.Glide(from: CGPoint(x: 400, y: 0), to: CGPoint(x: 0, y: 0), reduced: false)
        XCTAssertGreaterThan(back.position(at: back.duration / 2).y, 0)
    }

    func testReducedGlideJumps() {
        let g = GhostCursor.Glide(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 400, y: 300), reduced: true)
        XCTAssertEqual(g.duration, 0)
        XCTAssertEqual(g.position(at: 0), CGPoint(x: 400, y: 300))
        XCTAssertTrue(g.done(at: 0))
    }

    func testPulseAndFade() {
        let start = GhostCursor.pulse(at: 0, reduced: false)!
        XCTAssertEqual(start.ring, 1, accuracy: 0.001)
        let mid = GhostCursor.pulse(at: GhostCursor.pulse / 2, reduced: false)!
        XCTAssertGreaterThan(mid.ring, start.ring)
        XCTAssertLessThan(mid.alpha, start.alpha)
        XCTAssertLessThan(mid.squeeze, 1)
        XCTAssertNil(GhostCursor.pulse(at: GhostCursor.pulse, reduced: false))
        XCTAssertEqual(GhostCursor.pulse(at: 0.1, reduced: true)!.squeeze, 1)

        // Fades in while gliding, holds, then fades out after the linger.
        XCTAssertEqual(GhostCursor.alpha(sinceShown: 0, sinceArrived: nil), 0)
        XCTAssertEqual(GhostCursor.alpha(sinceShown: 1, sinceArrived: nil), 1)
        XCTAssertEqual(GhostCursor.alpha(sinceShown: 1, sinceArrived: 0.5), 1)
        let fading = GhostCursor.alpha(sinceShown: 3, sinceArrived: GhostCursor.linger + GhostCursor.fadeOut / 2)
        XCTAssertEqual(fading, 0.5, accuracy: 0.01)
        XCTAssertFalse(GhostCursor.gone(sinceArrived: GhostCursor.linger))
        XCTAssertTrue(GhostCursor.gone(sinceArrived: GhostCursor.linger + GhostCursor.fadeOut))
    }
}
