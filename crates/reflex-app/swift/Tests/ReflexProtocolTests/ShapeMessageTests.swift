import XCTest
@testable import ReflexProtocol

final class ShapeMessageTests: XCTestCase {
    func testBoxWithAStringIdNumberAndHold() throws {
        let m = try EngineMessage.decode(#"{"type":"shape","kind":"box","id":"s1","x":10,"y":20,"w":30,"h":40,"label":" Send ","number":2,"hold_ms":5000}"#)
        XCTAssertEqual(m, .shape(ScreenShape(id: "s1", kind: .box, x: 10, y: 20, w: 30, h: 40, label: "Send", number: 2, holdMs: 5000)))
    }

    func testNumericIdDefaultsAndCaps() throws {
        guard case .shape(let s) = try EngineMessage.decode(#"{"type":"shape","kind":"circle","id":7,"x":1,"y":2,"w":3,"h":4,"number":0,"hold_ms":9999999}"#)
        else { return XCTFail() }
        XCTAssertEqual(s.id, "7")
        XCTAssertNil(s.number)
        XCTAssertNil(s.label)
        XCTAssertEqual(s.holdMs, ScreenShape.maxHoldMs)
        guard case .shape(let d) = try EngineMessage.decode(#"{"type":"shape","kind":"box","id":"a","x":1,"y":2,"w":3,"h":4}"#)
        else { return XCTFail() }
        XCTAssertEqual(d.holdMs, ScreenShape.defaultHoldMs)
    }

    func testArrowNeedsItsEnd() throws {
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"shape","kind":"arrow","id":"a","x":1,"y":2,"w":0,"h":0,"to_x":50,"to_y":60}"#),
                       .shape(ScreenShape(id: "a", kind: .arrow, x: 1, y: 2, w: 0, h: 0, toX: 50, toY: 60)))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape","kind":"arrow","id":"a","x":1,"y":2,"w":0,"h":0,"to_x":50}"#))
    }

    func testLabelNeedsTextAndBadShapesAreRefused() {
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape","kind":"label","id":"a","x":1,"y":2,"w":0,"h":0,"label":"  "}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape","kind":"star","id":"a","x":1,"y":2,"w":3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape","kind":"box","x":1,"y":2,"w":3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape","kind":"box","id":"a","x":1,"y":2,"w":-3,"h":4}"#))
    }

    func testMoveAndClear() throws {
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"shape_move","id":"s1","x":5,"y":6,"w":7,"h":8}"#),
                       .shapeMove(id: "s1", frame: CircleFrame(x: 5, y: 6, w: 7, h: 8)))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"shape_move","x":5,"y":6,"w":7,"h":8}"#))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"shape_clear","id":"s1"}"#), .shapeClear(id: "s1"))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"shape_clear"}"#), .shapeClear(id: nil))
    }

    func testAStringIdDoesNotSinkOtherMessages() throws {
        // A reply's id is a number; a string there reads as none.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"reply","id":"x","text":"hi"}"#), .reply(Reply(id: nil, text: "hi")))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"reply","id":4,"text":"hi"}"#), .reply(Reply(id: 4, text: "hi")))
    }

    func testDrawingsClosedEncodes() {
        XCTAssertEqual(ShellMessage.drawingsClosed.encoded(), #"{"type":"drawings_closed"}"#)
    }
}

final class ListeningAndDestinationsTests: XCTestCase {
    func testListening() throws {
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"listening","on":true}"#), .listening(true))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"listening","on":false}"#), .listening(false))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"listening"}"#))
    }

    func testDestinations() throws {
        let line = #"{"type":"destinations","items":[{"name":"Cloud fallback","host":"api.example.com","local":false,"sends":["request text"]},{"name":"Speech","local":true},{"host":"no-name"}]}"#
        XCTAssertEqual(try EngineMessage.decode(line), .destinations([
            Destination(name: "Cloud fallback", host: "api.example.com", local: false, sends: ["request text"]),
            Destination(name: "Speech", host: "", local: true, sends: []),
        ]))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"destinations","items":[]}"#), .destinations([]))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"destinations"}"#))
    }

    func testMuteAndHandsFreeSettings() throws {
        XCTAssertEqual(ShellMessage.setSetting(.micMuted(true)).encoded(),
                       #"{"key":"mic_muted","type":"set_setting","value":true}"#)
        XCTAssertEqual(ShellMessage.setSetting(.handsFree(false)).encoded(),
                       #"{"key":"hands_free","type":"set_setting","value":false}"#)
        let line = #"{"type":"settings","settings":{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000,"mic_muted":true,"hands_free":false}}"#
        guard case .settings(let s) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(s.micMuted, true)
        XCTAssertEqual(s.handsFree, false)
        XCTAssertEqual(s.applying(.handsFree(true)).handsFree, true)
        XCTAssertEqual(s.applying(.micMuted(false)).micMuted, false)
    }
}
