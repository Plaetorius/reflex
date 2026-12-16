import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class SettingsTests: XCTestCase {
    private let t0 = Date(timeIntervalSince1970: 1_000_000)
    private let sample = EngineSettings(keepAudio: false, logText: true, menusEnabled: false, fallbackEnabled: false,
                                        confirmCountdownMs: 15000, recordings: 3, spendTodayUsd: 0, spendMonthUsd: 0.5)

    func testEngineThatNeverAnswersDisablesTheControls() {
        var s = EngineSettingsSession()
        XCTAssertEqual(s.availability(now: t0), .engineDown)
        XCTAssertNotNil(s.note(now: t0))
        s.setEngineUp(true)
        s.asked(at: t0)
        XCTAssertEqual(s.availability(now: t0.addingTimeInterval(1)), .waiting)
        XCTAssertEqual(s.availability(now: t0.addingTimeInterval(EngineSettingsSession.answerTimeout)), .noAnswer)
        XCTAssertTrue(s.note(now: t0.addingTimeInterval(10))!.contains("does not report"))
        // A late answer still counts.
        s.received(sample)
        XCTAssertEqual(s.availability(now: t0.addingTimeInterval(10)), .ready(sample))
        XCTAssertNil(s.note(now: t0.addingTimeInterval(10)))
    }

    func testOlderEngineRefusesAtOnce() {
        XCTAssertTrue(EngineSettingsSession.isSettingsError("bad message: unknown variant `get_settings`, expected one of `hello`"))
        XCTAssertTrue(EngineSettingsSession.isSettingsError("bad message: unknown variant `set_setting`"))
        XCTAssertFalse(EngineSettingsSession.isSettingsError("no confirm is open"))
        var s = EngineSettingsSession()
        s.setEngineUp(true)
        s.asked(at: t0)
        s.refused()
        XCTAssertEqual(s.availability(now: t0), .noAnswer)
        // A new engine is asked again.
        s.setEngineUp(false)
        s.setEngineUp(true)
        s.asked(at: t0)
        XCTAssertEqual(s.availability(now: t0), .waiting)
    }

    func testChangeShowsUntilAnsweredAndFallsBackWhenNot() {
        var s = EngineSettingsSession()
        s.setEngineUp(true)
        s.asked(at: t0)
        s.received(sample)
        s.changed(.keepAudio(true), at: t0)
        guard case .ready(let shown) = s.availability(now: t0) else { return XCTFail() }
        XCTAssertTrue(shown.keepAudio)
        // Not answered in time: back to the engine's values, with a note.
        s.tick(now: t0.addingTimeInterval(1))
        XCTAssertNotNil(s.pending)
        s.tick(now: t0.addingTimeInterval(EngineSettingsSession.answerTimeout))
        XCTAssertEqual(s.availability(now: t0.addingTimeInterval(5)), .ready(sample))
        XCTAssertEqual(s.note(now: t0.addingTimeInterval(5)), "The engine did not confirm the last change.")
        // Answered: the engine's values win.
        s.changed(.confirmCountdownMs(20000), at: t0)
        var answer = sample
        answer.confirmCountdownMs = 20000
        s.received(answer)
        XCTAssertEqual(s.availability(now: t0), .ready(answer))
        XCTAssertNil(s.note(now: t0))
    }

    func testApplyingEachChange() {
        XCTAssertTrue(sample.applying(.keepAudio(true)).keepAudio)
        XCTAssertFalse(sample.applying(.logText(false)).logText)
        XCTAssertTrue(sample.applying(.menusEnabled(true)).menusEnabled)
        XCTAssertTrue(sample.applying(.fallbackEnabled(true)).fallbackEnabled)
        XCTAssertEqual(sample.applying(.confirmCountdownMs(9000)).confirmCountdownMs, 9000)
        XCTAssertEqual(sample.applying(.keepAudio(true)).recordings, 3)
    }

    func testWording() {
        XCTAssertEqual(SettingsText.countdownSeconds(15000), 15)
        XCTAssertEqual(SettingsText.countdownSeconds(1500), 3)
        XCTAssertEqual(SettingsText.countdownSeconds(600_000), 60)
        XCTAssertEqual(SettingsText.countdownMs(20), 20000)
        XCTAssertEqual(SettingsText.countdownMs(0), 3000)
        XCTAssertEqual(SettingsText.countdown(15000), "15 s")
        XCTAssertEqual(SettingsText.usd(0.04), "$0.04")
        XCTAssertEqual(SettingsText.usd(-1), "$0.00")
        XCTAssertEqual(SettingsText.usd(.nan), "$0.00")
        XCTAssertEqual(SettingsText.spend(today: 0.04, month: 1.2), "Today $0.04 · This month $1.20")
        XCTAssertEqual(SettingsText.spend(today: nil, month: 1), "This month $1.00")
        XCTAssertNil(SettingsText.spend(today: nil, month: nil))
        XCTAssertEqual(SettingsText.recordings(12), "12 recordings kept. Only on this Mac; nothing is uploaded.")
        XCTAssertEqual(SettingsText.recordings(1), "1 recording kept. Only on this Mac; nothing is uploaded.")
        XCTAssertEqual(SettingsText.recordings(nil), "Only on this Mac; nothing is uploaded.")
    }

    func testLoginItemState() {
        XCTAssertTrue(LoginItemState.enabled.isOn)
        XCTAssertTrue(LoginItemState.requiresApproval.isOn)
        XCTAssertFalse(LoginItemState.notRegistered.isOn)
        XCTAssertFalse(LoginItemState.notFound.isOn)
        XCTAssertNil(LoginItemState.enabled.note)
        XCTAssertNotNil(LoginItemState.requiresApproval.note)
        XCTAssertNotNil(LoginItemState.notFound.note)
    }

    func testDiagnosticsKeepTheKeyOnly() {
        XCTAssertEqual(DiagnosticsLog.kind(of: .setSetting(.logText(false))), "set_setting log_text")
        XCTAssertEqual(DiagnosticsLog.kind(of: .getSettings), "get_settings")
        XCTAssertEqual(DiagnosticsLog.kind(of: EngineMessage.settings(sample)), "settings")
    }
}

final class YarnBallSettingTests: XCTestCase {
    func testTheToggleIsToldToTheEngineAtStartAndWhenItChanges() {
        // At startup: the stored value, whatever it is.
        XCTAssertEqual(MotionPrefs(showCursor: false).engineSetting, .showCursor(false))
        XCTAssertEqual(MotionPrefs().engineSetting, .showCursor(true))
        // On a change of the toggle only.
        let on = MotionPrefs(showCursor: true)
        var off = on
        off.showCursor = false
        XCTAssertEqual(off.engineChange(from: on), .showCursor(false))
        XCTAssertEqual(on.engineChange(from: off), .showCursor(true))
        var reduced = on
        reduced.reduceAnimations = true
        XCTAssertNil(reduced.engineChange(from: on))
        XCTAssertNil(on.engineChange(from: on))
    }
}
