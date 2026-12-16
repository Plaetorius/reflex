import XCTest
@testable import ReflexShellCore

final class BuddyTests: XCTestCase {
    func testStateToExpression() {
        XCTAssertEqual(Buddy.expression(lineStyle: nil, engineDown: false), .idle)
        XCTAssertEqual(Buddy.expression(lineStyle: .listening, engineDown: false), .listening)
        XCTAssertEqual(Buddy.expression(lineStyle: .listening, words: true, engineDown: false), .hearing)
        XCTAssertEqual(Buddy.expression(lineStyle: .progress, engineDown: false), .thinking)
        XCTAssertEqual(Buddy.expression(lineStyle: .success, engineDown: false), .happy)
        XCTAssertEqual(Buddy.expression(lineStyle: .failure, engineDown: false), .sorry)
        XCTAssertEqual(Buddy.expression(lineStyle: .normal, question: true, engineDown: false), .asking)
        XCTAssertEqual(Buddy.expression(lineStyle: .normal, engineDown: false), .idle)
        XCTAssertEqual(Buddy.expression(lineStyle: nil, confirm: true, engineDown: false), .asking)
        // Asleep while the engine is down, unless a line says otherwise.
        XCTAssertEqual(Buddy.expression(lineStyle: nil, engineDown: true), .asleep)
        XCTAssertEqual(Buddy.expression(lineStyle: .failure, engineDown: true), .sorry)
        XCTAssertTrue(Buddy.isQuestion("Several apps match: which one? "))
        XCTAssertFalse(Buddy.isQuestion("Done in 12 ms"))
    }

    func testHappyAndSorryLastAMoment() {
        XCTAssertEqual(Buddy.current(.happy, since: 0.5), .happy)
        XCTAssertEqual(Buddy.current(.happy, since: Buddy.momentary), .idle)
        XCTAssertEqual(Buddy.current(.sorry, since: 5), .idle)
        XCTAssertEqual(Buddy.current(.thinking, since: 30), .thinking)
    }

    func testBlinksEveryFewSecondsAtSlightlyRandomIntervals() {
        XCTAssertEqual(Buddy.blinkInterval(random: 0), 2.5)
        XCTAssertEqual(Buddy.blinkInterval(random: 0.999), 5.5, accuracy: 0.01)
        XCTAssertEqual(Buddy.blinkInterval(random: 7), 5.5)  // clamped
        XCTAssertEqual(Buddy.blinkOpen(at: 0), 1)
        XCTAssertEqual(Buddy.blinkOpen(at: Buddy.blinkDuration / 2), 0, accuracy: 1e-9)
        XCTAssertEqual(Buddy.blinkOpen(at: Buddy.blinkDuration), 1)
        XCTAssertEqual(Buddy.blinkOpen(at: -1), 1)
    }

    func testGlanceIsSmallAndOnlyWhenNear() {
        let face = CGPoint(x: 100, y: 100)
        let g = Buddy.glance(pointer: CGPoint(x: 160, y: 100), face: face)
        XCTAssertEqual(g.dx, Buddy.maxLook, accuracy: 1e-9)
        XCTAssertEqual(g.dy, 0, accuracy: 1e-9)
        XCTAssertEqual(Buddy.glance(pointer: CGPoint(x: 600, y: 100), face: face), .zero)  // far
        XCTAssertEqual(Buddy.glance(pointer: CGPoint(x: 101, y: 100), face: face), .zero)  // on the face
    }

    func testReducedMotionIsStillNoBlinkNoGlanceNoBounce() {
        for e: BuddyExpression in [.idle, .listening, .hearing, .thinking, .asking, .happy, .sorry, .asleep] {
            let a = Buddy.pose(e, t: 0.37, reduced: true, blink: 0, glance: CGVector(dx: 1, dy: 1), sinceWords: 0.1)
            let b = Buddy.pose(e, t: 2.9, reduced: true, blink: 0.5, glance: .zero, sinceWords: nil)
            XCTAssertEqual(a, b, "\(e) moves with motion reduced")
            XCTAssertEqual(a.bounce, 0)
            if a.eyes == .dots { XCTAssertGreaterThan(a.open, 0.8) }
        }
    }

    func testExpressionsReadDifferently() {
        let idle = Buddy.pose(.idle, t: 0, reduced: true)
        XCTAssertGreaterThan(idle.smile, 0)
        XCTAssertGreaterThan(Buddy.pose(.listening, t: 0, reduced: true).eyeScale, idle.eyeScale)
        XCTAssertEqual(Buddy.pose(.happy, t: 0, reduced: true).eyes, .happy)
        XCTAssertLessThan(Buddy.pose(.sorry, t: 0, reduced: true).smile, 0)
        XCTAssertEqual(Buddy.pose(.asking, t: 0, reduced: true).brows, .question)
        XCTAssertNotEqual(Buddy.pose(.asking, t: 0, reduced: true).tilt, 0)
        XCTAssertEqual(Buddy.pose(.asleep, t: 0, reduced: true).eyes, .closed)
        XCTAssertGreaterThan(Buddy.pose(.thinking, t: 0, reduced: true).look.dy, 0)
    }

    func testBlinkAndNodWithMotion() {
        XCTAssertEqual(Buddy.pose(.idle, t: 1, reduced: false, blink: 0).open, 0)
        let nod = Buddy.pose(.hearing, t: 0, reduced: false, sinceWords: Buddy.nodDuration / 2)
        let still = Buddy.pose(.hearing, t: 0, reduced: false, sinceWords: nil)
        XCTAssertLessThan(nod.bounce, still.bounce)
    }

    func testTheFaceSlotKeepsTextStill() {
        // The text starts after the face's fixed slot, whatever it shows.
        XCTAssertGreaterThan(Buddy.textX, Buddy.leading + Buddy.diameter)
        XCTAssertEqual(PillGeometry.pillSize(expanded: false, face: true).width,
                       PillGeometry.collapsed.width + PillGeometry.faceExtra)
        XCTAssertEqual(PillGeometry.lineWidth(forText: 40, glyph: true, face: true),
                       PillGeometry.pillSize(expanded: false, face: true).width)
    }
}
