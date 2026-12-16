import XCTest
@testable import ReflexShellCore

final class MotionTests: XCTestCase {
    func testSpringsSettleWithinTheBudget() {
        for s in [Motion.appear, Motion.pop] {
            XCTAssertLessThan(s.dampingRatio, 1)  // a hint of overshoot
            XCTAssertGreaterThan(s.dampingRatio, 0.6)  // not a wobble
            XCTAssertLessThanOrEqual(s.settleTime, Motion.maxDuration)
            XCTAssertGreaterThanOrEqual(Motion.duration(s), 0.12)
        }
        let slow = Motion.Spring(mass: 1, stiffness: 50, damping: 4)
        XCTAssertEqual(Motion.duration(slow), Motion.maxDuration)
        for d in [Motion.fadeIn, Motion.fadeOut, Motion.shakeDuration, Motion.settleGlow, WordFlow.duration] {
            XCTAssertTrue((0.12...Motion.maxDuration).contains(d), "\(d)")
        }
    }

    func testScaleOriginIsTheCursorInsideTheFrame() {
        let f = CGRect(x: 100, y: 50, width: 200, height: 40)
        XCTAssertEqual(Motion.scaleOrigin(cursor: CGPoint(x: 150, y: 60), frame: f), CGPoint(x: 50, y: 10))
        // A cursor elsewhere: the nearest edge point.
        XCTAssertEqual(Motion.scaleOrigin(cursor: CGPoint(x: 900, y: 0), frame: f), CGPoint(x: 200, y: 0))
        XCTAssertEqual(Motion.scaleOrigin(cursor: CGPoint(x: -5, y: 500), frame: f), CGPoint(x: 0, y: 40))
    }

    func testShakeDiesOutAndEndsAtRest() {
        let o = Motion.shakeOffsets(amplitude: 6, swings: 3)
        XCTAssertEqual(o.first, 0)
        XCTAssertEqual(o.last, 0)
        XCTAssertEqual(o.count, 8)
        XCTAssertEqual(o[1], -6)
        XCTAssertEqual(o[2], 6)
        XCTAssertLessThan(abs(o[5]), abs(o[1]))
    }

    func testGlowBreathesUnlessReduced() {
        XCTAssertEqual(Motion.glow(at: 0, reduced: false), 0.45, accuracy: 0.001)
        XCTAssertEqual(Motion.glow(at: 0.6, reduced: false), 1, accuracy: 0.001)
        XCTAssertEqual(Motion.glow(at: 1.2, reduced: false), 0.45, accuracy: 0.001)
        XCTAssertEqual(Motion.glow(at: 0, reduced: true), Motion.glow(at: 0.6, reduced: true))
    }

    func testShimmerSweepsAcrossAndRepeats() {
        XCTAssertEqual(Motion.shimmer(at: 0), -0.3, accuracy: 0.001)
        XCTAssertEqual(Motion.shimmer(at: Motion.shimmerPeriod / 2), 0.5, accuracy: 0.001)
        XCTAssertEqual(Motion.shimmer(at: Motion.shimmerPeriod * 1.25), Motion.shimmer(at: Motion.shimmerPeriod * 0.25),
                       accuracy: 0.0001)
        XCTAssertLessThan(Motion.shimmer(at: 0.2), Motion.shimmer(at: 0.6))
    }

    func testSettleGlowFades() {
        XCTAssertEqual(Motion.settle(at: 0), 1)
        XCTAssertLessThan(Motion.settle(at: 0.1), 1)
        XCTAssertEqual(Motion.settle(at: Motion.settleGlow), 0)
    }

    func testCountdownTint() {
        XCTAssertEqual(CountdownTint.of(remaining: 1), .calm)
        XCTAssertEqual(CountdownTint.of(remaining: 0.3), .calm)
        XCTAssertEqual(CountdownTint.of(remaining: 0.25), .warning)
        XCTAssertEqual(CountdownTint.of(remaining: 0), .warning)
    }

    func testNewWordsStartAtTheWordThatChanged() {
        // A word that grew flows in whole.
        XCTAssertEqual(WordFlow.newTextStart(previous: "open my no", current: "open my notes"), 8)
        // A whole new word: from the space before it.
        XCTAssertEqual(WordFlow.newTextStart(previous: "open my", current: "open my notes"), 7)
        // The first words, or a rewrite: everything.
        XCTAssertEqual(WordFlow.newTextStart(previous: "", current: "open"), 0)
        XCTAssertEqual(WordFlow.newTextStart(previous: "Listening…", current: "open"), 0)
        // A correction mid-sentence: from the corrected word.
        XCTAssertEqual(WordFlow.newTextStart(previous: "open my nodes", current: "open my notes"), 8)
        // Nothing new.
        XCTAssertNil(WordFlow.newTextStart(previous: "open", current: "open"))
        XCTAssertNil(WordFlow.newTextStart(previous: "open my notes", current: "open my"))
        // UTF-16 offsets (what NSAttributedString counts).
        XCTAssertEqual(WordFlow.newTextStart(previous: "café", current: "café au lait"), 4)
        XCTAssertEqual(WordFlow.newTextStart(previous: "🙂 a", current: "🙂 ab"), 3)
    }

    func testWordAlphaRisesToFull() {
        XCTAssertEqual(WordFlow.alpha(at: 0), WordFlow.startAlpha)
        XCTAssertEqual(WordFlow.alpha(at: WordFlow.duration), 1)
        XCTAssertGreaterThan(WordFlow.alpha(at: WordFlow.duration / 2), 0.5)
    }

    func testPrefsDefaultsAndReduceMotion() {
        let d = UserDefaults(suiteName: "reflex.motion.tests")!
        d.removePersistentDomain(forName: "reflex.motion.tests")
        let fresh = MotionPrefs(defaults: d)
        XCTAssertTrue(fresh.showCursor)
        XCTAssertTrue(fresh.showFace)
        XCTAssertFalse(fresh.reduceAnimations)
        XCTAssertFalse(fresh.reduced(systemReduceMotion: false))
        XCTAssertTrue(fresh.reduced(systemReduceMotion: true))
        MotionPrefs(showCursor: false, reduceAnimations: true, showFace: false).save(to: d)
        let saved = MotionPrefs(defaults: d)
        XCTAssertFalse(saved.showCursor)
        XCTAssertFalse(saved.showFace)
        XCTAssertTrue(saved.reduced(systemReduceMotion: false))
        d.removePersistentDomain(forName: "reflex.motion.tests")
    }
}
