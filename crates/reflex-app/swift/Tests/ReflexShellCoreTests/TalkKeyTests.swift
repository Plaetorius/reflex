import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class TalkKeyModelTests: XCTestCase {
    // Raw NSEvent modifier flags: Option family bit plus the device bit.
    let rightOptionDown: UInt = 0x8_0000 | 0x40 | 0x100
    let leftOptionDown: UInt = 0x8_0000 | 0x20 | 0x100
    let noneDown: UInt = 0x100

    func testDownThenUp() {
        var m = TalkKeyModel(keycode: 61)
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: rightOptionDown), [.down])
        XCTAssertTrue(m.held)
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: noneDown), [.up])
        XCTAssertFalse(m.held)
    }

    func testLeftOptionIsNotTheTalkKey() {
        var m = TalkKeyModel(keycode: 61)
        XCTAssertEqual(m.flagsChanged(keycode: 58, flags: leftOptionDown), [])
        // Even if an event said keycode 61, the right device bit decides.
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: leftOptionDown), [])
        XCTAssertFalse(m.held)
    }

    func testOtherKeyWhileHeldCancelsThenReleaseStillSendsUp() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        XCTAssertEqual(m.otherKeyDown(), [.cancel])
        // Key repeats of the other key: nothing more.
        XCTAssertEqual(m.otherKeyDown(), [])
        XCTAssertEqual(m.otherKeyDown(), [])
        // The release closes the microphone (the engine expects it).
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: noneDown), [.up])
        // A new press is a fresh utterance.
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: rightOptionDown), [.down])
        XCTAssertFalse(m.cancelled)
    }

    func testClickWhileHeldCancels() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        XCTAssertEqual(m.pointerDown(), [.cancel])
    }

    func testKeysAndClicksWhenNotHeldDoNothing() {
        var m = TalkKeyModel(keycode: 61)
        XCTAssertEqual(m.otherKeyDown(), [])
        XCTAssertEqual(m.pointerDown(), [])
    }

    func testRepeatedDownIgnored() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: rightOptionDown), [])
        // Another modifier going down while held changes nothing.
        XCTAssertEqual(m.flagsChanged(keycode: 56, flags: rightOptionDown | 0x2_0000 | 0x02), [])
        XCTAssertTrue(m.held)
    }

    func testUpWithoutDownIgnored() {
        var m = TalkKeyModel(keycode: 61)
        XCTAssertEqual(m.flagsChanged(keycode: 61, flags: noneDown), [])
        XCTAssertEqual(m.poll(flags: noneDown), [])
        XCTAssertEqual(m.stop(), [])
    }

    func testLostReleaseCaughtByAnotherModifierEvent() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        // Shift goes down; Option is no longer in the flags at all.
        XCTAssertEqual(m.flagsChanged(keycode: 56, flags: 0x2_0000 | 0x02 | 0x100), [.up])
    }

    func testLostReleaseCaughtByThePoll() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        XCTAssertEqual(m.poll(flags: 0x8_0000 | 0x40), [], "still down")
        XCTAssertEqual(m.poll(flags: 0), [.up])
        XCTAssertEqual(m.poll(flags: 0), [], "once")
    }

    func testStopReleasesAHeldKey() {
        var m = TalkKeyModel(keycode: 61)
        _ = m.flagsChanged(keycode: 61, flags: rightOptionDown)
        XCTAssertEqual(m.stop(), [.up])
        XCTAssertFalse(m.held)
    }

    func testUnsupportedKeyNeverFires() {
        var m = TalkKeyModel(keycode: 0)
        XCTAssertFalse(m.supported)
        XCTAssertEqual(m.flagsChanged(keycode: 0, flags: 0xFFFF_FFFF), [])
    }

    func testPermissionMissing() {
        XCTAssertEqual(TalkKeyWatch.of(keycode: 61, accessibility: false, inputMonitoring: false), .onlyInReflex)
        XCTAssertEqual(TalkKeyWatch.of(keycode: 61, accessibility: true, inputMonitoring: false), .everywhere)
        XCTAssertEqual(TalkKeyWatch.of(keycode: 61, accessibility: false, inputMonitoring: true), .everywhere)
        XCTAssertEqual(TalkKeyWatch.of(keycode: 0, accessibility: true, inputMonitoring: true), .unsupportedKey)
        XCTAssertEqual(TalkKeyWatch.onlyInReflex.menuLine(61),
                       "Talk key (Right Option) needs Accessibility to work in other apps. Permissions…")
        XCTAssertNil(TalkKeyWatch.everywhere.menuLine(61))
    }
}

final class VoiceDisplayTests: XCTestCase {
    func testSpokenRequestLines() {
        var d = RequestDisplay()
        XCTAssertEqual(d.status(.listening, line: "Listening", dryRun: false),
                       DisplayLine(text: "Listening…", style: .listening, hideAfter: nil))
        // The words are the user's, apart from Reflex's part (none yet).
        XCTAssertEqual(d.partial("open my"),
                       DisplayLine(text: "", style: .listening, hideAfter: nil, said: Said("open my")))
        XCTAssertEqual(d.partial("open my notes"),
                       DisplayLine(text: "", style: .listening, hideAfter: nil, said: Said("open my notes")))
        // Released: the words stay without the mic.
        XCTAssertEqual(d.status(.working, line: "Working", dryRun: false),
                       DisplayLine(text: "", style: .normal, hideAfter: nil, said: Said("open my notes")))
        XCTAssertFalse(d.listening)
        XCTAssertEqual(d.heard("open my notes").said, Said("open my notes"))
        let intended = d.intendedOutcome("Open Notes")
        XCTAssertEqual(intended.text, "Open Notes")
        XCTAssertEqual(intended.said, Said("open my notes"))
        let end = d.status(.done, line: "Done in 300 ms", dryRun: true)
        XCTAssertEqual(end?.text, "Dry run: would open Notes. Turn on Real input in the menu to act.")
        XCTAssertNotNil(end?.hideAfter)
        XCTAssertFalse(d.busy)
    }

    func testReleaseWithNoWordsShowsWorking() {
        var d = RequestDisplay()
        _ = d.status(.listening, line: "Listening", dryRun: false)
        XCTAssertEqual(d.status(.working, line: "Working", dryRun: false),
                       DisplayLine(text: "Working…", style: .progress, hideAfter: nil))
    }

    func testMicrophonePermissionFailureOnTalkDown() {
        var d = RequestDisplay()
        // The engine fails the request at once, no listening status.
        let l = d.status(.failed, line: "Failed: Microphone permission needed", dryRun: false)
        XCTAssertEqual(l?.action, .openMicrophoneSettings)
        XCTAssertEqual(l?.style, .failure)
    }

    func testSpeechLoadingHides() {
        var d = RequestDisplay()
        let l = d.speechLoading()
        XCTAssertEqual(l.text, "Speech is loading…")
        XCTAssertNotNil(l.hideAfter)
        XCTAssertFalse(d.busy)
    }

    func testCancelledUtteranceEnds() {
        var d = RequestDisplay()
        _ = d.status(.listening, line: "Listening", dryRun: false)
        _ = d.notice("talk key used in a shortcut: request dropped")
        _ = d.status(.idle, line: "Ready", dryRun: false)
        XCTAssertFalse(d.busy)
        XCTAssertFalse(d.listening)
        XCTAssertNotNil(d.line?.hideAfter)
    }
}

final class DiagnosticsTests: XCTestCase {
    func testNoRequestTextIsKept() {
        var log = DiagnosticsLog()
        let t = Date(timeIntervalSince1970: 0)
        log.sent(.typed("send secret plan to bob"), at: t)
        log.sent(.talkDown, at: t)
        log.received(.status(state: .listening, line: "Listening", ms: nil, dryRun: false, reason: nil), at: t)
        log.received(.partial("secret words"), at: t)
        log.received(.corrected(text: "secret words", parts: [CorrectedPart(text: "secret", heard: "secrit")]), at: t)
        log.received(.intended("Send secret plan"), at: t)
        log.received(.status(state: .failed, line: "No match for “secret”", ms: nil, dryRun: false,
                             reason: "no match for secret"), at: t)
        log.received(.notice("Looking for secret…"), at: t)
        log.received(.error("bad line: secret"), at: t)
        log.received(.confirmClosed(id: 1, confirmed: false, reason: "secret"), at: t)
        log.received(.spend("spent"), at: t)
        let report = DiagnosticsLog.report(app: "Reflex 0.1.0", engine: "version 0", permissions: ["a: Granted"],
                                           talkKey: "Right Option", speech: "ready", mode: "dry_run", log: log)
        XCTAssertFalse(report.lowercased().contains("secret"), report)
        XCTAssertFalse(report.contains("bob"))
        XCTAssertTrue(report.contains("> talk_down"))
        XCTAssertTrue(report.contains("< status failed"))
        XCTAssertTrue(report.contains("< corrected (1 fixed)"))
        XCTAssertTrue(report.contains("< confirm_closed no other"))
        XCTAssertFalse(report.contains("spend"))
    }

    func testKeepsTheLastTwenty() {
        var log = DiagnosticsLog()
        for i in 0..<25 { log.add("e\(i)", at: Date()) }
        XCTAssertEqual(log.entries.count, 20)
        XCTAssertEqual(log.entries.first?.what, "e5")
        XCTAssertEqual(log.entries.last?.what, "e24")
    }
}
