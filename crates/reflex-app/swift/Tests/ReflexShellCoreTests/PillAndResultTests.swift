import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class PillTests: XCTestCase {
    private func pinnedModel() -> CommandFieldModel {
        var m = CommandFieldModel()
        _ = m.engine(up: true)
        XCTAssertEqual(m.setPinned(true), [.close, .resignKey, .showPill, .hideEngineDown])
        return m
    }

    func testPillSubmitGivesFocusBackBeforeSendingThenShowsAgain() {
        var m = pinnedModel()
        XCTAssertEqual(m.toggle(current: ""), [.open(prefill: "", purpose: .request), .hideEngineDown])
        // Close (keyboard back to the app in front), resign key, send, and
        // only then the pill comes back, unfocused.
        XCTAssertEqual(m.submit("open obsidian"),
                       [.close, .resignKey, .send(.typed("open obsidian")), .showPill, .hideEngineDown])
        XCTAssertFalse(m.isOpen)
        XCTAssertTrue(m.pinned)
    }

    func testPillEscClearsAndGivesFocusBack() {
        var m = pinnedModel()
        _ = m.toggle(current: "")
        XCTAssertEqual(m.dismiss(), [.close, .resignKey, .showPill, .hideEngineDown])
    }

    func testClickFocusesAndClickAwayKeepsText() {
        var m = pinnedModel()
        XCTAssertEqual(m.focused(), [.hideEngineDown])
        XCTAssertTrue(m.isOpen)
        XCTAssertEqual(m.submit("x"), [.close, .resignKey, .send(.typed("x")), .showPill, .hideEngineDown])
        _ = m.focused()
        // Clicking another app: the pill just stops taking typing.
        XCTAssertEqual(m.blurred(), [])
        XCTAssertFalse(m.isOpen)
        // The shortcut brings the kept text back into focus.
        XCTAssertEqual(m.toggle(current: "half typed"), [.open(prefill: "half typed", purpose: .request), .hideEngineDown])
    }

    func testPopUpClosesOnClickAway() {
        var m = CommandFieldModel()
        _ = m.engine(up: true)
        _ = m.toggle(current: "ignored")
        XCTAssertEqual(m.blurred(), [.close, .resignKey])
    }

    func testPillShowsEngineDownWhileShown() {
        var m = CommandFieldModel()
        XCTAssertEqual(m.setPinned(true), [.close, .resignKey, .showPill, .showEngineDown])
        XCTAssertEqual(m.engine(up: true), [.hideEngineDown])
        XCTAssertEqual(m.setPinned(false), [.close, .resignKey])
        XCTAssertEqual(m.engine(up: false), [])
    }

    func testPillPlacement() {
        let visible = CGRect(x: 0, y: 80, width: 1512, height: 864)  // the Dock below
        let size = CGSize(width: 520, height: 44)
        let o = pillDefaultOrigin(visible: visible, size: size)
        XCTAssertEqual(o.x + size.width / 2, visible.midX)
        XCTAssertGreaterThanOrEqual(o.y, visible.minY)
        XCTAssertTrue(pillOriginIsUsable(o, size: size, screens: [visible]))
        XCTAssertFalse(pillOriginIsUsable(CGPoint(x: 5000, y: 5000), size: size, screens: [visible]))
        XCTAssertFalse(pillOriginIsUsable(CGPoint(x: 1400, y: 100), size: size, screens: [visible]))
    }
}

final class ResultLineTests: XCTestCase {
    func testDryRunDoneSaysSoPlainly() {
        XCTAssertEqual(
            ResultLine.status(.done, line: "Dry run done in 12 ms", dryRun: true, intended: "Open Obsidian"),
            "Dry run: would open Obsidian. Turn on Real input in the menu to act.")
        XCTAssertEqual(
            ResultLine.status(.done, line: "Dry run done in 12 ms", dryRun: true, intended: nil),
            "Dry run: nothing was sent. Turn on Real input in the menu to act.")
        XCTAssertEqual(ResultLine.status(.done, line: "Done in 12 ms", dryRun: false, intended: "Open Obsidian"),
                       "Done in 12 ms")
        XCTAssertEqual(ResultLine.status(.failed, line: "Failed: no match", dryRun: true, intended: nil),
                       "Failed: no match")
        XCTAssertEqual(ResultLine.badge(.dryRun), "DRY")
        XCTAssertEqual(ResultLine.badge(.real), "REAL")
    }

    func testPermissionFailuresReadAsGuidance() {
        let im = ResultLine.status(.failed, line: "Failed: refusing to act live: the stop key cannot be monitored",
                                   dryRun: false, intended: nil,
                                   reason: "refusing to act live: the stop key cannot be monitored")
        XCTAssertEqual(im, Permission.inputMonitoring.message)
        XCTAssertTrue(im.contains("Input Monitoring"))
        XCTAssertEqual(ResultLine.status(.failed, line: "Failed: accessibility permission is not granted",
                                         dryRun: true, intended: nil),
                       Permission.accessibility.message)
        XCTAssertEqual(ResultLine.status(.failed, line: "Failed: no match", dryRun: true, intended: nil,
                                         guidance: "allow it"), "allow it")
        XCTAssertEqual(ResultLine.status(.done, line: "Done", dryRun: false, intended: nil, guidance: "allow it"), "Done")
    }
}
