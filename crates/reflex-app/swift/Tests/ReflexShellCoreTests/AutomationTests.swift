import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class AutomationRowTests: XCTestCase {
    func testTargetsDefaultToSystemEventsAndFinderUntilTheEngineSays() {
        XCTAssertEqual(AutomationRow.targets(nil).map(\.name), ["System Events", "Finder"])
        XCTAssertEqual(AutomationRow.targets([]).map(\.state), [.unknown, .unknown])
        let answer = [AutomationTarget(bundleId: "com.apple.finder", name: "Finder", state: .granted)]
        XCTAssertEqual(AutomationRow.targets(answer), answer)
    }

    func testEachStateGetsItsButtonAndUnknownIsNeutral() {
        XCTAssertEqual(AutomationRow.action(.granted), .none)
        XCTAssertEqual(AutomationRow.action(.notAsked), .allow)
        XCTAssertEqual(AutomationRow.action(.unknown), .allow)
        XCTAssertEqual(AutomationRow.action(.denied), .openSettings)
        // The engine cannot ask here: System Settings instead of Allow.
        XCTAssertEqual(AutomationRow.action(.unknown, canAsk: false), .openSettings)
        XCTAssertEqual(AutomationRow.action(.granted, canAsk: false), .none)
        // Neutral words, never an error.
        XCTAssertEqual(AutomationRow.label(.unknown), "Not checked yet")
        for s in [AutomationState.granted, .denied, .notAsked, .unknown] {
            XCTAssertFalse(AutomationRow.label(s).lowercased().contains("error"))
        }
        XCTAssertTrue(AutomationRow.settingsURL.contains("Privacy_Automation"))
        XCTAssertEqual(AutomationRow.help, "Needed only for dark mode, empty trash, log out, restart and shut down.")
    }

    func testOptionalItNeverBlocksOnboarding() {
        let denied = AutomationRow.defaultTargets.map { AutomationTarget(bundleId: $0.bundleId, name: $0.name, state: .denied) }
        XCTAssertFalse(AutomationRow.blocksOnboarding(denied))
        XCTAssertFalse(AutomationRow.blocksOnboarding([]))
    }
}
