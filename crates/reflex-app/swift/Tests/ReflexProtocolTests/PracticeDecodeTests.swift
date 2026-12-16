import XCTest
@testable import ReflexProtocol

final class PracticeDecodeTests: XCTestCase {
    func testPracticeDecodes() throws {
        let line = #"{"type":"practice","active":true,"phrase":"open my notes","index":11,"total":60,"last_heard":"open my nose","last_ok":false}"#
        XCTAssertEqual(try EngineMessage.decode(line), .practice(PracticeState(
            active: true, phrase: "open my notes", index: 11, total: 60, lastHeard: "open my nose", lastOk: false)))
        let first = #"{"type":"practice","active":true,"phrase":"next tab","index":0,"total":3,"last_heard":null,"last_ok":null}"#
        XCTAssertEqual(try EngineMessage.decode(first), .practice(PracticeState(
            active: true, phrase: "next tab", index: 0, total: 3, lastHeard: nil, lastOk: nil)))
    }

    func testPracticeNeedsActiveAndKeepsIndexInRange() throws {
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"practice","index":0,"total":3}"#))
        let odd = #"{"type":"practice","active":false,"phrase":null,"index":9,"total":3}"#
        guard case .practice(let p) = try EngineMessage.decode(odd) else { return XCTFail() }
        XCTAssertEqual(p.index, 3)
        XCTAssertFalse(p.active)
    }

    func testPracticeMessagesEncode() {
        XCTAssertEqual(ShellMessage.practiceStart.encoded(), #"{"type":"practice_start"}"#)
        XCTAssertEqual(ShellMessage.practiceShortCommands.encoded(),
                       #"{"set":"short_commands","type":"practice_start"}"#)
        XCTAssertEqual(ShellMessage.practiceSkip.encoded(), #"{"type":"practice_skip"}"#)
        XCTAssertEqual(ShellMessage.practiceStop.encoded(), #"{"type":"practice_stop"}"#)
    }

    func testOlderEngineRefusalIsRecognised() {
        XCTAssertTrue(ShellMessage.isPracticeError("unknown message type: practice_start"))
        XCTAssertFalse(ShellMessage.isPracticeError("unknown message type: app_activated"))
    }
}
