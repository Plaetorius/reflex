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

    func testCircleMoveDecodes() throws {
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle_move","x":40.0,"y":12.0,"w":60.0,"h":24.0}"#),
                       .circleMove(CircleFrame(x: 40, y: 12, w: 60, h: 24)))
        // Another display.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle_move","x":-1440,"y":-30,"w":0,"h":0}"#),
                       .circleMove(CircleFrame(x: -1440, y: -30, w: 0, h: 0)))
        // A bad frame drops the line: the loop stays where it was.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle_move","x":1,"y":2,"w":3}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle_move","x":1,"y":2,"w":3,"h":-4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle_move","x":"a","y":2,"w":3,"h":4}"#))
    }

    func testTheEnginesCircleLinesDecode() throws {
        // As the engine writes them (see tests/draw.rs on the Rust side).
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle","x":10.0,"y":10.0,"w":60.0,"h":24.0,"label":"Send","hold_ms":6000}"#),
                       .circle(CircleTarget(x: 10, y: 10, w: 60, h: 24, label: "Send", holdMs: 6000)))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"circle","x":10.0,"y":10.0,"w":60.0,"h":24.0,"hold_ms":6000}"#),
                       .circle(CircleTarget(x: 10, y: 10, w: 60, h: 24, label: nil, holdMs: 6000)))
    }

    func testBadCircleIsRefusedNotGuessed() {
        // A missing or bad frame drops the line: nothing is drawn.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":3}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":1,"y":2,"w":-3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","x":"a","y":2,"w":3,"h":4}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"circle","y":2,"w":3,"h":4}"#))
    }
}
