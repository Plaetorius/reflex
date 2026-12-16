import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class CommandFieldTests: XCTestCase {
    private func upModel() -> CommandFieldModel {
        var m = CommandFieldModel()
        _ = m.engine(up: true)
        return m
    }

    func testSubmitClosesThenResignsKeyThenSends() {
        var m = upModel()
        XCTAssertEqual(m.toggle(), [.open(prefill: "", purpose: .request), .hideEngineDown])
        XCTAssertTrue(m.isOpen)
        // Exactly this order: nothing is sent while the field could still
        // take input.
        XCTAssertEqual(m.submit("  open notes \n"), [.close, .resignKey, .send(.typed("open notes"))])
        XCTAssertFalse(m.isOpen)
    }

    func testSendIsAlwaysLastAndAfterCloseAndResign() {
        var m = upModel()
        for line in ["a", "open notes", "send hi to maria"] {
            _ = m.toggle()
            let effects = m.submit(line)
            guard let sendAt = effects.firstIndex(where: { if case .send = $0 { true } else { false } })
            else { return XCTFail("no send") }
            XCTAssertEqual(sendAt, effects.count - 1)
            XCTAssertLessThan(effects.firstIndex(of: .close)!, sendAt)
            XCTAssertLessThan(effects.firstIndex(of: .resignKey)!, sendAt)
            XCTAssertLessThan(effects.firstIndex(of: .close)!, effects.firstIndex(of: .resignKey)!)
        }
    }

    func testEditTranscriptSendsEdit() {
        var m = upModel()
        _ = m.open(prefill: "open nots", purpose: .editTranscript)
        XCTAssertEqual(m.submit("open notes"), [.close, .resignKey, .send(.edit("open notes"))])
        // The next open is a plain request again.
        _ = m.toggle()
        XCTAssertEqual(m.submit("x"), [.close, .resignKey, .send(.typed("x"))])
    }

    func testEmptyLineEscAndToggleCloseWithoutSending() {
        var m = upModel()
        _ = m.toggle()
        XCTAssertEqual(m.submit("   "), [.close, .resignKey])
        _ = m.toggle()
        XCTAssertEqual(m.dismiss(), [.close, .resignKey])
        _ = m.toggle()
        XCTAssertEqual(m.toggle(), [.close, .resignKey])
        XCTAssertFalse(m.isOpen)
        // Closed: nothing to do.
        XCTAssertEqual(m.dismiss(), [])
        XCTAssertEqual(m.submit("open notes"), [])
        XCTAssertTrue(m.history.entries.isEmpty)
    }

    func testEngineDownShowsItAndNeverSends() {
        var m = CommandFieldModel()
        XCTAssertEqual(m.toggle(), [.open(prefill: "", purpose: .request), .showEngineDown])
        XCTAssertEqual(m.submit("open notes"), [.showEngineDown])
        XCTAssertTrue(m.isOpen)
        XCTAssertTrue(m.history.entries.isEmpty)
        // The engine comes back: the field says so, and still sends nothing
        // on its own.
        XCTAssertEqual(m.engine(up: true), [.hideEngineDown])
        XCTAssertEqual(m.submit("open notes"), [.close, .resignKey, .send(.typed("open notes"))])
        // Exits while closed: nothing to show until the field opens.
        XCTAssertEqual(m.engine(up: false), [])
        XCTAssertEqual(m.toggle(), [.open(prefill: "", purpose: .request), .showEngineDown])
    }

    func testHistoryRecall() {
        var m = upModel()
        for line in ["one", "two", "three"] {
            _ = m.toggle()
            _ = m.submit(line)
        }
        _ = m.toggle()
        XCTAssertEqual(m.up(current: "dra"), [.setText("three")])
        XCTAssertEqual(m.up(current: "three"), [.setText("two")])
        XCTAssertEqual(m.up(current: "two"), [.setText("one")])
        XCTAssertEqual(m.up(current: "one"), [])  // oldest: stays
        XCTAssertEqual(m.down(current: "one"), [.setText("two")])
        XCTAssertEqual(m.down(current: "two"), [.setText("three")])
        XCTAssertEqual(m.down(current: "three"), [.setText("dra")])  // the draft comes back
        XCTAssertEqual(m.down(current: "dra"), [])
        // Closed: no recall.
        _ = m.dismiss()
        XCTAssertEqual(m.up(current: ""), [])
    }

    func testHistoryCapacityAndRepeats() {
        var h = CommandHistory(capacity: 3)
        for line in ["a", "b", "b", "c", "d"] { h.record(line) }
        XCTAssertEqual(h.entries, ["b", "c", "d"])
        XCTAssertNil(h.down(current: ""))
        XCTAssertEqual(h.up(current: ""), "d")
        h.record("e")
        XCTAssertFalse(h.isBrowsing)
    }

    func testPanelSitsCentredNearTheTop() {
        let visible = CGRect(x: 0, y: 0, width: 1512, height: 944)
        let r = commandPanelFrame(visible: visible, size: CGSize(width: 600, height: 84))
        XCTAssertEqual(r.midX, visible.midX)
        XCTAssertGreaterThan(r.minY, visible.midY)
        XCTAssertLessThanOrEqual(r.maxY, visible.maxY)
        // A second screen to the left, offset.
        let other = CGRect(x: -1920, y: 200, width: 1920, height: 1050)
        let r2 = commandPanelFrame(visible: other, size: CGSize(width: 600, height: 84))
        XCTAssertEqual(r2.midX, other.midX)
        XCTAssertTrue(other.contains(r2))
    }
}

final class HotKeySpecTests: XCTestCase {
    func testDefaultIsOptionSpace() {
        let d = HotKeySpec.default
        XCTAssertEqual(d.keycode, 49)
        XCTAssertEqual(d.carbonModifiers, 0x0800)  // Carbon optionKey
        XCTAssertEqual(d.display, "⌥Space")
    }

    func testModifiersMapToCarbonFlags() {
        let k = HotKeySpec(CommandKey(name: "ctrl+shift+space", keycode: 49, modifiers: ["control", "shift"]))
        XCTAssertEqual(k?.carbonModifiers, 0x1000 | 0x0200)
        XCTAssertEqual(k?.display, "⌃⇧Space")
        let j = HotKeySpec(CommandKey(name: "cmd+k", keycode: 40, modifiers: ["command"]))
        XCTAssertEqual(j?.carbonModifiers, 0x0100)
        XCTAssertEqual(j?.display, "cmd+k")
    }

    func testBareOrUnknownModifierIsRefused() {
        XCTAssertNil(HotKeySpec(CommandKey(name: "space", keycode: 49, modifiers: [])))
        XCTAssertNil(HotKeySpec(CommandKey(name: "hyper+space", keycode: 49, modifiers: ["hyper"])))
    }
}
