import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class PracticeTests: XCTestCase {
    private func state(active: Bool = true, phrase: String? = "open my notes", index: Int = 11, total: Int = 60,
                       heard: String? = nil, ok: Bool? = nil) -> PracticeState {
        PracticeState(active: active, phrase: phrase, index: index, total: total, lastHeard: heard, lastOk: ok)
    }

    func testOpenStartsAndCloseStops() {
        var m = PracticeModel()
        XCTAssertEqual(m.open(engineUp: true), [.practiceStart])
        XCTAssertEqual(m.phase, .starting)
        XCTAssertTrue(m.holdsTalkKey)
        m.received(state())
        XCTAssertEqual(m.phase, .active)
        XCTAssertEqual(m.skip(), [.practiceSkip])
        XCTAssertEqual(m.close(), [.practiceStop])
        XCTAssertEqual(m.phase, .closed)
        XCTAssertFalse(m.holdsTalkKey)
        // A late answer after the stop changes nothing.
        m.received(state())
        XCTAssertEqual(m.phase, .closed)
    }

    func testShortCommandsStartsTheShortSet() {
        var m = PracticeModel()
        _ = m.open(engineUp: true)
        // Not while the first list is being asked for.
        XCTAssertFalse(m.canStartShortCommands)
        XCTAssertEqual(m.startShortCommands(engineUp: true), [])
        m.received(state())
        XCTAssertTrue(m.canStartShortCommands)
        XCTAssertEqual(m.startShortCommands(engineUp: false), [])
        XCTAssertEqual(m.startShortCommands(engineUp: true), [.practiceShortCommands])
        XCTAssertEqual(m.phase, .starting)
        XCTAssertNil(m.state)
        m.received(state(phrase: "back", index: 0, total: 40))
        XCTAssertEqual(m.headline, "back")
        XCTAssertEqual(m.close(), [.practiceStop])
    }

        func testEngineDownSendsNothing() {
        var m = PracticeModel()
        XCTAssertEqual(m.open(engineUp: false), [])
        XCTAssertEqual(m.phase, .stopped)
        XCTAssertEqual(m.detail(talkKey: "Right Option", engineUp: false), PracticeModel.engineDownLine)
        XCTAssertEqual(m.skip(), [])
        XCTAssertEqual(m.close(), [])
    }

    func testOlderEngineSaysItNeedsANewerOne() {
        var m = PracticeModel()
        _ = m.open(engineUp: true)
        XCTAssertFalse(m.error("could not parse line"))
        XCTAssertTrue(m.error("unknown message type: practice_start"))
        XCTAssertEqual(m.phase, .unsupported)
        XCTAssertEqual(m.detail(talkKey: "Right Option", engineUp: true), PracticeModel.unsupportedLine)
        XCTAssertFalse(m.holdsTalkKey)
        // Nothing to stop: the engine never started it.
        XCTAssertEqual(m.close(), [])
    }

    func testWordingAndProgress() {
        var m = PracticeModel()
        _ = m.open(engineUp: true)
        m.received(state())
        XCTAssertEqual(m.headline, "open my notes")
        XCTAssertEqual(m.detail(talkKey: "Right Option", engineUp: true), "Hold Right Option and say it")
        XCTAssertEqual(m.progress, "12 of 60")
        XCTAssertEqual(m.fraction, 11.0 / 60, accuracy: 1e-9)
        XCTAssertNil(m.lastResult)
    }

    func testResultIsACheckOrWhatWasHeard() {
        var m = PracticeModel()
        _ = m.open(engineUp: true)
        m.received(state(heard: "open my notes", ok: true))
        XCTAssertEqual(m.lastResult, .right)
        m.received(state(heard: " open my nose ", ok: false))
        XCTAssertEqual(m.lastResult, .heard("open my nose"))
        XCTAssertEqual(PracticeModel.line(.heard("open my nose")), "Heard \u{201C}open my nose\u{201D}")
        m.received(state(heard: nil, ok: false))
        XCTAssertEqual(m.lastResult, .nothing)
    }

    func testFinishedOrStopped() {
        var m = PracticeModel()
        _ = m.open(engineUp: true)
        m.received(state(active: false, phrase: nil, index: 60, total: 60))
        XCTAssertEqual(m.phase, .finished)
        XCTAssertEqual(m.fraction, 1)
        XCTAssertFalse(m.holdsTalkKey)
        XCTAssertEqual(m.close(), [])
        _ = m.open(engineUp: true)
        m.received(state(active: false, phrase: nil, index: 4, total: 60))
        XCTAssertEqual(m.phase, .stopped)
        _ = m.open(engineUp: true)
        m.engineGone()
        XCTAssertEqual(m.phase, .stopped)
    }

    func testPillGetsNothingAboutPracticePresses() {
        var m = PracticeModel()
        let listening = EngineMessage.status(state: .listening, line: "Listening", ms: nil, dryRun: true, reason: nil)
        XCTAssertTrue(m.routesToPill(listening))
        _ = m.open(engineUp: true)
        for msg: EngineMessage in [listening, .partial("open"), .corrected(text: "x", parts: []), .intended("x"),
                                   .notice("Thinking…"), .ask("x"), .reply(Reply(text: "x"))] {
            XCTAssertFalse(m.routesToPill(msg))
        }
        XCTAssertTrue(m.routesToPill(.mode(.real)))
        XCTAssertTrue(m.routesToPill(.error("x")))
        _ = m.close()
        XCTAssertTrue(m.routesToPill(listening))
    }
}
