import XCTest
@testable import ReflexProtocol

final class DecodeTests: XCTestCase {
    // Lines exactly as the engine writes them (see the Rust protocol tests).
    func testHello() throws {
        let line = #"{"type":"hello","protocol":1,"version":"0.1.0","mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"notes":["speech is off"]}"#
        guard case .hello(let h) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(h.protocolVersion, supportedProtocol)
        XCTAssertEqual(h.mode, .dryRun)
        XCTAssertEqual(h.talkKey, TalkKey(name: "right_option", keycode: 61))
        XCTAssertEqual(h.overlay.lingerMs, 2500)
        XCTAssertNil(h.spend)
        XCTAssertEqual(h.notes, ["speech is off"])
    }

    func testHelloCommandKeyIsOptional() throws {
        let without = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let a) = try EngineMessage.decode(without) else { return XCTFail() }
        XCTAssertNil(a.commandKey)
        let with = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"command_key":{"name":"option+space","keycode":49,"modifiers":["option"]},"overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let b) = try EngineMessage.decode(with) else { return XCTFail() }
        XCTAssertEqual(b.commandKey, CommandKey(name: "option+space", keycode: 49, modifiers: ["option"]))
        // A malformed command_key does not lose the hello.
        let bad = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"command_key":"option+space","overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let c) = try EngineMessage.decode(bad) else { return XCTFail() }
        XCTAssertNil(c.commandKey)
    }

    func testSpeechStatus() throws {
        let hello = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"speech":{"state":"unavailable","line":"Speech: off (no speech helper); typing works"}}"#
        guard case .hello(let h) = try EngineMessage.decode(hello) else { return XCTFail() }
        XCTAssertEqual(h.speech, SpeechInfo(state: .unavailable, line: "Speech: off (no speech helper); typing works"))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"speech","state":"ready","line":"speech ready (models loaded in 900 ms)"}"#),
            .speech(SpeechInfo(state: .ready, line: "speech ready (models loaded in 900 ms)")))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"speech","state":"sleepy","line":"x"}"#))
        // A status line still needs an engine state.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"status","state":"ready","line":"x"}"#))
    }

    func testEnginePermissions() throws {
        let hello = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"permissions":{"accessibility":true,"input_monitoring":false}}"#
        guard case .hello(let h) = try EngineMessage.decode(hello) else { return XCTFail() }
        XCTAssertEqual(h.permissions, EnginePermissions(accessibility: true, inputMonitoring: false))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"permissions","permissions":{"accessibility":false,"input_monitoring":true}}"#),
            .permissions(EnginePermissions(accessibility: false, inputMonitoring: true)))
        XCTAssertEqual(ShellMessage.checkPermissions.encoded(), #"{"type":"check_permissions"}"#)
    }

    func testStatusAndLines() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"status","state":"done","line":"Done in 12 ms","ms":12,"dry_run":false}"#),
            .status(state: .done, line: "Done in 12 ms", ms: 12, dryRun: false, reason: nil))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"status","state":"failed","line":"Failed: no match","dry_run":false,"reason":"no match"}"#),
            .status(state: .failed, line: "Failed: no match", ms: nil, dryRun: false, reason: "no match"))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"intended","text":"Open Notes"}"#), .intended("Open Notes"))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"mode","mode":"real"}"#), .mode(.real))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"bye"}"#), .bye)
    }

    func testConfirm() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"confirm","id":3,"description":"Send hello","reasons":["word:send"],"countdown_ms":8000}"#),
            .confirm(id: 3, description: "Send hello", reasons: ["word:send"], countdownMs: 8000))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"confirm_closed","id":3,"confirmed":false,"reason":"timed_out"}"#),
            .confirmClosed(id: 3, confirmed: false, reason: "timed_out"))
    }

    func testCorrected() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"corrected","text":"send hi to Maria Garcia","parts":[{"text":"send hi to "},{"text":"Maria Garcia","heard":"marie garcia"}]}"#),
            .corrected(text: "send hi to Maria Garcia", parts: [
                CorrectedPart(text: "send hi to ", heard: nil),
                CorrectedPart(text: "Maria Garcia", heard: "marie garcia"),
            ]))
        XCTAssertEqual(ShellMessage.undo.encoded(), #"{"type":"undo"}"#)
        XCTAssertEqual(ShellMessage.edit("open notes").encoded(), #"{"text":"open notes","type":"edit"}"#)
    }

    func testBadAndUnknownLines() {
        XCTAssertThrowsError(try EngineMessage.decode("not json"))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"confirm","id":3}"#))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"from_the_future","x":1}"#), .unknown("from_the_future"))
    }

    func testShellMessagesEncodeAsTheEngineExpects() {
        XCTAssertEqual(ShellMessage.talkDown.encoded(), #"{"type":"talk_down"}"#)
        XCTAssertEqual(ShellMessage.confirm(id: 3, yes: false).encoded(), #"{"id":3,"type":"confirm","yes":false}"#)
        XCTAssertEqual(ShellMessage.confirmShown(id: 3, fully: true).encoded(),
                       #"{"fully":true,"id":3,"type":"confirm_shown"}"#)
        XCTAssertEqual(ShellMessage.setMode(.real).encoded(), #"{"mode":"real","type":"set_mode"}"#)
        XCTAssertEqual(ShellMessage.hello.encoded(), #"{"protocol":1,"type":"hello"}"#)
        XCTAssertEqual(ShellMessage.typed("open notes").encoded(), #"{"text":"open notes","type":"typed"}"#)
    }
}
