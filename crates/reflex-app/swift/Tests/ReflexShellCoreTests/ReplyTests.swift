import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class ReplyCardTests: XCTestCase {
    let r = Reply(id: 1, text: "It is 14:05.", speak: true)

    func testStaysTwelveSecondsThenGoes() {
        var c = ReplyCard()
        c.show(r, now: 100)
        XCTAssertFalse(c.tick(now: 111.9))
        XCTAssertTrue(c.isShown)
        XCTAssertEqual(c.nextCheck, 112)
        XCTAssertTrue(c.tick(now: 112))
        XCTAssertFalse(c.isShown)
        XCTAssertFalse(c.tick(now: 200), "goes once")
    }

    func testANewReplyRestartsTheTime() {
        var c = ReplyCard()
        c.show(r, now: 0)
        c.show(Reply(text: "Second"), now: 10)
        XCTAssertFalse(c.tick(now: 15))
        XCTAssertEqual(c.reply?.text, "Second")
        XCTAssertTrue(c.tick(now: 22))
    }

    func testHoverAndSpeakingHoldIt() {
        var c = ReplyCard()
        c.show(r, now: 0)
        c.hover(true, now: 5)
        XCTAssertNil(c.nextCheck)
        XCTAssertFalse(c.tick(now: 30))
        c.hover(false, now: 30)
        // At least a few more seconds after the pointer left.
        XCTAssertFalse(c.tick(now: 33))
        XCTAssertTrue(c.tick(now: 30 + ReplyCard.afterHold))

        c.show(r, now: 100)
        c.speaking(true, now: 101)
        XCTAssertFalse(c.tick(now: 140), "never goes while it is read out")
        c.speaking(false, now: 140)
        XCTAssertTrue(c.tick(now: 140 + ReplyCard.afterHold))
    }

    func testDismissals() {
        for why in [ReplyDismissal.close, .escape, .nextRequest, .engineGone] {
            var c = ReplyCard()
            c.show(r, now: 0)
            XCTAssertEqual(c.dismiss(why), r)
            XCTAssertFalse(c.isShown)
            XCTAssertNil(c.dismiss(why), "nothing left to dismiss")
            XCTAssertNil(c.nextCheck)
        }
    }

    func testTheEngineListeningAgainEndsIt() {
        XCTAssertTrue(ReplyCard.endsReply(.status(state: .listening, line: "", ms: nil, dryRun: false, reason: nil)))
        // The end of the request that gave the reply does not.
        XCTAssertFalse(ReplyCard.endsReply(.status(state: .done, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertFalse(ReplyCard.endsReply(.status(state: .working, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertFalse(ReplyCard.endsReply(.reply(r)))
    }
}

final class ReplyFitTests: XCTestCase {
    /// A fake measure: `perLine` points of text fit on a line of `width`.
    func measure(_ total: CGFloat, lh: CGFloat = 15) -> (CGFloat) -> CGFloat {
        { w in ceil(total / w) * lh }
    }

    func testShortReplyIsOneLineAtThePillsHeight() {
        let l = ReplyFit.layout(singleLine: 80, lineHeight: 15, face: true, height: measure(80))
        XCTAssertEqual(l.size.height, PillGeometry.collapsed.height)
        XCTAssertFalse(l.cut)
        XCTAssertGreaterThanOrEqual(l.size.width, ReplyFit.minWidth)
        XCTAssertEqual(l.textX, Buddy.textX)
    }

    func testWrapsToThreeLinesThenCuts() {
        let two = ReplyFit.layout(singleLine: 600, lineHeight: 15, face: true, height: measure(600))
        XCTAssertEqual(two.size.width, ReplyFit.maxWidth)
        XCTAssertEqual(two.textHeight, 30)
        XCTAssertFalse(two.cut)
        XCTAssertGreaterThan(two.size.height, PillGeometry.collapsed.height)
        let long = ReplyFit.layout(singleLine: 3000, lineHeight: 15, face: false, height: measure(3000))
        XCTAssertTrue(long.cut)
        XCTAssertEqual(long.textHeight, 45, "three lines, no more")
        XCTAssertEqual(long.size.height, (ReplyFit.topPad + 45 + ReplyFit.bottomPad + ReplyFit.moreRow).rounded(.up))
        XCTAssertEqual(long.textX, PillGeometry.lineInset)
    }

    func testTheGrownPillGrowsTheWindowUpward() {
        let tall = PillGeometry.panelSize(pillWidth: 300, above: nil, pillHeight: 70)
        XCTAssertEqual(tall.height, 70 + 2 * PillGeometry.margin)
        // The anchor (the pill's bottom centre) does not move.
        let f = PillGeometry.panelFrame(anchor: CGPoint(x: 500, y: 40), pillWidth: 300, above: nil, pillHeight: 70)
        XCTAssertEqual(PillGeometry.anchor(ofPanel: f), CGPoint(x: 500, y: 40))
        XCTAssertEqual(PillFace.of(editing: false, hasReply: true, hasLine: true, engineDown: false), .reply)
        XCTAssertEqual(PillFace.of(editing: true, hasReply: true, hasLine: false, engineDown: false), .field)
        XCTAssertEqual(Buddy.expression(lineStyle: nil, reply: true, engineDown: false), .telling)
    }
}

final class ReplySpeechTests: XCTestCase {
    let spoken = Reply(id: 1, text: "It is 14:05.", speak: true)
    let quiet = Reply(id: 2, text: "Done.", speak: false)

    func testNeverSpeaksWithTheSettingOff() {
        var s = ReplySpeech()
        XCTAssertEqual(s.reply(spoken, readAloud: false), [])
        XCTAssertFalse(s.speaking)
        XCTAssertFalse(ReplySpeech.shouldSpeak(spoken, readAloud: false))
        XCTAssertFalse(ReplySpeech.shouldSpeak(quiet, readAloud: true), "the engine did not ask")
        XCTAssertFalse(ReplySpeech.shouldSpeak(Reply(text: "  ", speak: true), readAloud: true))
        XCTAssertEqual(s.reply(quiet, readAloud: true), [])
    }

    func testMicrophoneClosedBeforeTheFirstWordAndOpenedAfter() {
        var s = ReplySpeech()
        XCTAssertEqual(s.reply(spoken, readAloud: true), [.send(.speaking(on: true)), .speak(spoken.text)])
        XCTAssertTrue(s.speaking)
        XCTAssertEqual(s.finished(), [.send(.speaking(on: false))])
        XCTAssertEqual(s.finished(), [], "once")
    }

    func testTalkKeyStopsAtOnce() {
        var s = ReplySpeech()
        _ = s.reply(spoken, readAloud: true)
        XCTAssertEqual(s.interrupt(), [.stop, .send(.speaking(on: false))])
        XCTAssertEqual(s.interrupt(), [])
        XCTAssertEqual(s.finished(), [], "a stopped voice does not report again")
    }

    func testANewReplyWhileSpeaking() {
        var s = ReplySpeech()
        _ = s.reply(spoken, readAloud: true)
        // Another spoken one: no gap where the microphone opens.
        XCTAssertEqual(s.reply(Reply(text: "And more.", speak: true), readAloud: true), [.stop, .speak("And more.")])
        // One not to be spoken: the old voice stops.
        XCTAssertEqual(s.reply(quiet, readAloud: true), [.stop, .send(.speaking(on: false))])
        _ = s.reply(spoken, readAloud: true)
        XCTAssertEqual(s.engineGone(), [.stop])
    }
}

final class ShowMeTests: XCTestCase {
    func a(_ step: Int, label: String? = "Send") -> Annotation {
        Annotation(x: 10, y: 20, w: 80, h: 24, label: label, step: step, total: 3)
    }

    func testASequenceMovesOnAndStays() {
        var m = ShowMe()
        XCTAssertEqual(m.annotate(a(1), now: 0), [.point(a(1), caption: "Send · 1 of 3")])
        XCTAssertEqual(m.tick(now: 19), [], "it stays")
        XCTAssertEqual(m.annotate(a(2, label: "Archive"), now: 10), [.point(a(2, label: "Archive"), caption: "Archive · 2 of 3")])
        XCTAssertEqual(m.deadline, 30, "each step restarts the time")
        XCTAssertEqual(m.tick(now: 25), [])
        XCTAssertEqual(m.clear(), [.reelBack])
        XCTAssertFalse(m.active)
        XCTAssertEqual(m.clear(), [], "nothing to clear")
    }

    func testTwentySecondsReelsItBack() {
        var m = ShowMe()
        _ = m.annotate(a(1), now: 0)
        XCTAssertEqual(m.tick(now: ShowMe.holdFor), [.reelBack])
        XCTAssertEqual(m.tick(now: 100), [])
    }

    func testTheEnginesPointerTakesOverWithoutAReel() {
        var m = ShowMe()
        _ = m.annotate(a(1), now: 0)
        m.cancel()
        XCTAssertFalse(m.active)
        XCTAssertEqual(m.tick(now: 50), [])
    }

    func testCaptions() {
        XCTAssertEqual(ShowMe.stepText(step: 1, total: 3), "1 of 3")
        XCTAssertNil(ShowMe.stepText(step: 1, total: 1), "a single step needs no count")
        XCTAssertNil(ShowMe.stepText(step: nil, total: 3))
        XCTAssertEqual(ShowMe.caption(Annotation(x: 0, y: 0, w: 1, h: 1, label: nil, step: 2, total: 3)), "2 of 3")
        XCTAssertEqual(ShowMe.menuLine(MenuAnnotation(path: ["View", "Week"], step: nil, total: nil)), "View \u{203A} Week")
        XCTAssertEqual(ShowMe.menuLine(MenuAnnotation(path: ["View", "Week"], step: 2, total: 3)), "View \u{203A} Week · 2 of 3")
        XCTAssertEqual(ShowMe.menuLine(MenuAnnotation(path: ["Zoom In"], step: 1, total: 1)), "Zoom In")
        XCTAssertEqual(ShowMe.caption(Annotation(x: 0, y: 0, w: 1, h: 1, label: " Send ", step: nil, total: nil)), "Send")
        XCTAssertNil(ShowMe.caption(Annotation(x: 0, y: 0, w: 1, h: 1, label: "", step: nil, total: nil)))
    }

    func testTheBallRestsBesideTheElementNotOnIt() {
        let frame = CGRect(x: 100, y: 300, width: 80, height: 24)
        let below = ShowMe.rest(for: frame, below: 200)
        XCTAssertLessThan(below.y + Yarn.radius, frame.minY, "below, clear of the element")
        let above = ShowMe.rest(for: frame, below: 4)
        XCTAssertGreaterThan(above.y - Yarn.radius, frame.maxY, "above when there is no room below")
    }

    func testHoldStaysWithNoPatAndNoFade() {
        var p = YarnPointer()
        p.point(to: CGPoint(x: 300, y: 300), action: .focus, anchor: nil, pointer: CGPoint(x: 0, y: 0),
                screens: [], reduced: false, now: 0, hold: true)
        var f = p.tick(now: 1, anchor: nil)
        XCTAssertEqual(p.phase, .arrived)
        XCTAssertEqual(f.pose, YarnPose(), "nothing is pressed: no pat")
        f = p.tick(now: 60, anchor: nil)
        XCTAssertFalse(f.gone, "a free ball would have faded by now")
        XCTAssertEqual(f.alpha, 1)
        XCTAssertFalse(f.animating)
        XCTAssertNil(f.wake)
        p.hide(anchor: nil, now: 60)
        XCTAssertTrue(p.tick(now: 61, anchor: nil).gone)
    }
}

final class SpeedModeTests: XCTestCase {
    func testPaceScalesTheRoll() {
        XCTAssertGreaterThan(SpeedMode.deliberate.rollScale, SpeedMode.balanced.rollScale)
        XCTAssertLessThan(SpeedMode.fast.rollScale, SpeedMode.balanced.rollScale)
        let target = CGPoint(x: 600, y: 400)
        func arrival(_ m: SpeedMode) -> Double {
            var p = YarnPointer()
            p.point(to: target, action: .click, anchor: nil, pointer: .zero, screens: [], reduced: false, now: 0,
                    pace: m.rollScale)
            var t = 0.0
            while p.phase == .rolling && t < 5 { t += 0.005; _ = p.tick(now: t, anchor: nil) }
            return t
        }
        XCTAssertGreaterThan(arrival(.deliberate), arrival(.balanced))
        XCTAssertGreaterThan(arrival(.balanced), arrival(.fast))
    }

    func testStoredModeDefaultsToBalanced() {
        let d = UserDefaults(suiteName: "reflex-speed-test-\(UUID().uuidString)")!
        XCTAssertEqual(SpeedMode.stored(in: d), .balanced)
        SpeedMode.fast.store(in: d)
        XCTAssertEqual(SpeedMode.stored(in: d), .fast)
        d.set("turbo", forKey: SpeedMode.storeKey)
        XCTAssertEqual(SpeedMode.stored(in: d), .balanced)
    }

    func testReadAloudIsOffByDefault() {
        let d = UserDefaults(suiteName: "reflex-read-test-\(UUID().uuidString)")!
        XCTAssertFalse(MotionPrefs(defaults: d).readAloud)
        XCTAssertFalse(MotionPrefs().readAloud)
        var p = MotionPrefs(defaults: d)
        p.readAloud = true
        p.save(to: d)
        XCTAssertTrue(MotionPrefs(defaults: d).readAloud)
    }
}
