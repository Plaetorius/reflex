import XCTest
@testable import ReflexProtocol

final class PointerDecodeTests: XCTestCase {
    func testPointerDecodes() throws {
        let line = #"{"type":"pointer","x":120.5,"y":40,"w":80,"h":24,"action":"click","label":"Send"}"#
        XCTAssertEqual(try EngineMessage.decode(line),
                       .pointer(PointerTarget(x: 120.5, y: 40, w: 80, h: 24, action: .click, label: "Send")))
        let noLabel = #"{"type":"pointer","x":-1440,"y":10,"w":0,"h":0,"action":"type","label":null}"#
        XCTAssertEqual(try EngineMessage.decode(noLabel),
                       .pointer(PointerTarget(x: -1440, y: 10, w: 0, h: 0, action: .type, label: nil)))
        for a in ["press", "focus"] {
            guard case .pointer(let p) = try EngineMessage.decode(
                #"{"type":"pointer","x":1,"y":2,"w":3,"h":4,"action":"\#(a)"}"#) else { return XCTFail() }
            XCTAssertEqual(p.action.rawValue, a)
        }
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"pointer_hide"}"#), .pointerHide)
    }

    func testBadPointerIsRefusedNotGuessed() {
        // Missing field, unknown action, negative size: the line is dropped
        // (the shell then draws nothing).
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"pointer","x":1,"y":2,"w":3,"action":"click"}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"pointer","x":1,"y":2,"w":3,"h":4,"action":"drag"}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"pointer","x":1,"y":2,"w":-3,"h":4,"action":"click"}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"pointer","x":"a","y":2,"w":3,"h":4,"action":"click"}"#))
    }
}
