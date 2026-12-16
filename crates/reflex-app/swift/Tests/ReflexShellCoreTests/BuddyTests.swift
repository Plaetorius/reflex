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
        XCTAssertEqual(Buddy.current(.happy, since: 0.3), .happy)
        XCTAssertEqual(Buddy.current(.happy, since: SuccessCue.cue), .idle)
        XCTAssertEqual(Buddy.current(.sorry, since: 1), .sorry)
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
            let b = Buddy.pose(e, t: 6.4, reduced: true, blink: 0.5, glance: .zero, sinceWords: nil)
            XCTAssertEqual(a, b, "\(e) moves with motion reduced")
            XCTAssertEqual(a.bounce, 0)
            if a.eyes == .open { XCTAssertEqual(a.open, 1) }
        }
    }

    func testExpressionsComeFromEyesAndEars() {
        let idle = Buddy.pose(.idle, t: 0, reduced: true)
        XCTAssertEqual(idle.eyes, .open)
        XCTAssertEqual(idle.earLeft, 0)
        let listening = Buddy.pose(.listening, t: 0, reduced: true)
        XCTAssertGreaterThan(listening.eyeScale, idle.eyeScale)
        XCTAssertGreaterThan(listening.earPerk, 1)
        XCTAssertLessThan(listening.earLeft, 0)
        let thinking = Buddy.pose(.thinking, t: 0, reduced: true)
        XCTAssertGreaterThan(thinking.look.dy, 0)
        XCTAssertNotEqual(thinking.earLeft, thinking.earRight)
        let asking = Buddy.pose(.asking, t: 0, reduced: true)
        XCTAssertNotEqual(asking.tilt, 0)
        XCTAssertGreaterThan(asking.earLeft, asking.earRight)
        XCTAssertEqual(Buddy.pose(.happy, t: 0, reduced: true).eyes, .happy)
        let sorry = Buddy.pose(.sorry, t: 0, reduced: true)
        XCTAssertLessThan(sorry.eyeScale, 1)
        XCTAssertLessThan(sorry.look.dy, 0)
        XCTAssertGreaterThan(sorry.earLeft, 30)
        XCTAssertGreaterThan(sorry.earRight, 30)
        let asleep = Buddy.pose(.asleep, t: 0, reduced: true)
        XCTAssertEqual(asleep.eyes, .closed)
        XCTAssertTrue(asleep.sleepZ)
    }

    func testBlinkNodAndEarTwitchWithMotion() {
        XCTAssertEqual(Buddy.pose(.idle, t: 1, reduced: false, blink: 0).open, 0)
        let nod = Buddy.pose(.hearing, t: 0, reduced: false, sinceWords: Buddy.nodDuration / 2)
        let still = Buddy.pose(.hearing, t: 0, reduced: false, sinceWords: nil)
        XCTAssertLessThan(nod.bounce, still.bounce)
        // The twitch is rare and brief: none most of the time.
        XCTAssertEqual(Buddy.earTwitch(at: 1), 0)
        let mid = Buddy.twitchPeriod - Buddy.twitchDuration / 2
        XCTAssertGreaterThan(Buddy.earTwitch(at: mid), 10)
        XCTAssertGreaterThan(Buddy.pose(.idle, t: mid, reduced: false).earRight, 10)
        XCTAssertEqual(Buddy.pose(.idle, t: mid, reduced: true).earRight, 0)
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

final class BuddyWatchTests: XCTestCase {
    func testEyesFollowTheYarnBallAtAnyDistance() {
        let face = CGPoint(x: 100, y: 100)
        // Far below and right: out of the pointer's glance range, still watched.
        let far = Buddy.watch(ball: CGPoint(x: 900, y: -300), face: face)
        XCTAssertGreaterThan(far.dx, 0)
        XCTAssertLessThan(far.dy, 0)
        XCTAssertEqual(hypot(far.dx, far.dy), Buddy.maxLook, accuracy: 0.001)
        XCTAssertEqual(Buddy.glance(pointer: CGPoint(x: 900, y: -300), face: face), .zero)
        // Small offset only, smaller right on the face, none at it.
        let near = Buddy.watch(ball: CGPoint(x: 105, y: 100), face: face)
        XCTAssertLessThan(near.dx, Buddy.maxLook)
        XCTAssertEqual(Buddy.watch(ball: face, face: face), .zero)
    }

    func testTheBallTakesPriorityOverThePointer() {
        let face = CGPoint.zero
        let pointer = CGPoint(x: -50, y: 0)
        XCTAssertLessThan(Buddy.look(ball: nil, pointer: pointer, face: face).dx, 0)
        XCTAssertGreaterThan(Buddy.look(ball: CGPoint(x: 400, y: 0), pointer: pointer, face: face).dx, 0)
    }

    func testWatchOverridesTheLookWhileAwakeButNotAsleepOrReduced() {
        let w = CGVector(dx: 1, dy: -1)
        XCTAssertEqual(Buddy.pose(.thinking, t: 0.3, reduced: false, watch: w).look, w)
        XCTAssertEqual(Buddy.pose(.idle, t: 0, reduced: false, glance: CGVector(dx: -1, dy: 0), watch: w).look, w)
        XCTAssertEqual(Buddy.pose(.asleep, t: 0, reduced: false, watch: w).look, .zero)
        XCTAssertEqual(Buddy.pose(.idle, t: 0, reduced: true, watch: w).look, .zero)
        XCTAssertEqual(Buddy.pose(.idle, t: 0, reduced: false).look, .zero)
    }
}
