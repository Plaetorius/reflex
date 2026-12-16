import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class EffectOrderTests: XCTestCase {
    func testANoIsAlwaysSent() {
        for (v, k) in [(false, false), (true, false), (false, true), (true, true)] {
            XCTAssertTrue(SendRule.mayDeliver(.confirm(id: 3, yes: false), panelVisible: v, panelKey: k))
        }
    }

    func testAYesAndTypedTextOnlyFromAClosedPanel() {
        XCTAssertTrue(SendRule.mayDeliver(.confirm(id: 3, yes: true), panelVisible: false, panelKey: false))
        XCTAssertFalse(SendRule.mayDeliver(.confirm(id: 3, yes: true), panelVisible: true, panelKey: false))
        XCTAssertFalse(SendRule.mayDeliver(.confirm(id: 3, yes: true), panelVisible: false, panelKey: true))
        XCTAssertTrue(SendRule.mayDeliver(.typed("open notes"), panelVisible: false, panelKey: false))
        XCTAssertFalse(SendRule.mayDeliver(.typed("open notes"), panelVisible: true, panelKey: false))
    }

    func testAYesStillNeedsTheWholePromptAndTheGuardTime() {
        var p = ConfirmPrompt()
        _ = p.open(id: 1, question: "Quit?", reasons: [], countdownMs: 5000, now: 0)
        XCTAssertEqual(p.answer(true, now: 1), [])  // not reported fully shown
        p.shown(fully: true)
        XCTAssertEqual(p.answer(true, now: 0.2), [])  // inside the guard time
        XCTAssertEqual(p.answer(false, now: 0.1), [.hide, .resignKey, .send(.confirm(id: 1, yes: false)), .showPill])
    }

    func testAListIsAppliedAtomicallyWithOneSyncAfterIt() {
        var b = EffectBatch()
        XCTAssertTrue(b.requestSync())  // nothing applying: sync at once
        b.begin()
        XCTAssertFalse(b.requestSync())  // inside a list: deferred
        // Ordering out calls back into the panel: a nested list.
        b.begin()
        XCTAssertFalse(b.requestSync())
        XCTAssertFalse(b.end())  // the nested one ends: still no sync
        XCTAssertTrue(b.applying)
        XCTAssertTrue(b.syncPending)
        XCTAssertTrue(b.end())  // the outermost ends: sync once, now
        XCTAssertFalse(b.applying)
        XCTAssertFalse(b.syncPending)
    }
}
