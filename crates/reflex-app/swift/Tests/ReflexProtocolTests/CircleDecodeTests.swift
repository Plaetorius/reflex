import XCTest
@testable import ReflexProtocol

final class CircleDecodeTests: XCTestCase {
    func testCircleDecodes() throws {
        let line = #"{"type":"circle","x":120.5,"y":40,"w":220,"h":44,"label":"Design review","hold_ms":2500}"#
        XCTAssertEqual(try EngineMessage.decode(line),
                       .circle(CircleTarget(x: 120.5, y: 40, w: 220, h: 44, label: "Design review", holdMs: 2500)))
        // Another display (negative x), no label, no hold: the default.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle","x":-1440,"y":10,"w":0,"h":0}"#),
                       .circle(CircleTarget(x: -1440, y: 10, w: 0, h: 0, label: nil, holdMs: 4000)))
        XCTAssertEqual(CircleTarget.defaultHoldMs, 4000)
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle_clear"}"#), .circleClear)
    }

    func testOddOptionalFieldsFallBackToDefaults() throws {
        func hold(_ json: String) throws -> UInt64? {
            guard case .circle(let c) = try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":3,"h":4,"# + json + "}")
            else { return nil }
            return c.holdMs
        }
        XCTAssertEqual(try hold(#""hold_ms":null"#), 4000)
        XCTAssertEqual(try hold(#""hold_ms":"soon""#), 4000)
        XCTAssertEqual(try hold(#""hold_ms":-5"#), 4000)
        XCTAssertEqual(try hold(#""hold_ms":0"#), 0)
        XCTAssertEqual(try hold(#""hold_ms":1200.4"#), 1200)
        // A loop never stays for good.
        XCTAssertEqual(try hold(#""hold_ms":99999999999"#), CircleTarget.maxHoldMs)
        // A blank label is no label; one with spaces is trimmed.
        guard case .circle(let c) = try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":3,"h":4,"label":"  "}"#)
        else { return XCTFail() }
        XCTAssertNil(c.label)
        guard case .circle(let d) = try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":3,"h":4,"label":" Send \n"}"#)
        else { return XCTFail() }
        XCTAssertEqual(d.label, "Send")
    }

    func testBadCircleIsRefusedNotGuessed() {
        // A missing or bad frame drops the line: nothing is drawn.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":3}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":-3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":"a","y":2,"w":3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","y":2,"w":3,"h":4}"#))
    }
}
