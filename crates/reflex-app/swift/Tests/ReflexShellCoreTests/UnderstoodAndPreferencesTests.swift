import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class UnderstoodNoteTests: XCTestCase {
    func testUnderstoodShowsBesideTheWordsAsIntendedDoes() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: false, reason: nil)
        _ = d.heard("make it quiet")
        let l = d.notice("Understood as: Mute the sound")
        XCTAssertEqual(l.text, "Mute the sound")
        XCTAssertEqual(l.style, .normal)
        XCTAssertEqual(l.said, Said("make it quiet"))
        XCTAssertEqual(d.intended, "Mute the sound")
        var e = RequestDisplay()
        _ = e.status(.working, line: "Working", dryRun: false, reason: nil)
        _ = e.heard("make it quiet")
        XCTAssertEqual(l, e.intendedOutcome("Mute the sound"))
    }

    func testKind() {
        XCTAssertEqual(NoticeKind.of("Understood as: Mute"), .understood)
        XCTAssertEqual(NoticeKind.understoodCommand("Understood as:  Mute "), "Mute")
        XCTAssertEqual(NoticeKind.of("Understood as: "), .other)
        XCTAssertEqual(NoticeKind.of("Learned: x"), .learned)
    }

    func testPreferenceRowsInPlainWordsWithTheirForget() {
        let p = RememberedPreferences(nicknames: ["cal": "com.apple.iCal", "old": "com.gone"],
                                      defaults: ["music": "com.spotify.client", "browser": "com.apple.Safari"],
                                      notes: ["prefer keyboard shortcuts", " "])
        let names = ["com.apple.iCal": "Calendar", "com.apple.Safari": "Safari", "com.spotify.client": "Spotify"]
        let rows = PreferencesList.rows(p, appName: { names[$0] })
        XCTAssertEqual(rows.map(\.text), ["\u{201C}cal\u{201D} means Calendar", "\u{201C}old\u{201D} means com.gone",
                                          "Browser: Safari", "Music: Spotify", "prefer keyboard shortcuts"])
        XCTAssertEqual(rows.map(\.forget), [.typed("forget that cal"), .typed("forget that old"),
                                            .typed("forget that browser"), .typed("forget that music"),
                                            .typed("forget that prefer keyboard shortcuts")])
        XCTAssertEqual(rows.map(\.kind), [.nickname, .nickname, .defaultApp, .defaultApp, .note])
        XCTAssertTrue(PreferencesList.rows(nil, appName: { _ in nil }).isEmpty)
        XCTAssertTrue(PreferencesList.rows(RememberedPreferences(), appName: { _ in nil }).isEmpty)
    }

    func testSwitchWording() {
        XCTAssertTrue(SettingsText.pickAutoRunDetail.contains("anything else still asks"))
        XCTAssertTrue(SettingsText.ocrLocateDetail.contains("Screen Recording"))
    }
}
