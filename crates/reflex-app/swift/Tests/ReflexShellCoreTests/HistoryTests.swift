import XCTest
@testable import ReflexShellCore

final class HistoryTests: XCTestCase {
    // A `run` line as reflex-log writes it (RequestRecord plus kind and ts).
    private let run = #"{"kind":"run","ts":"2026-12-16T10:00:00.000Z","request_id":"q1","request":"open calendar","tier":"reflex","routine":"calendar.open","app":"calendar","route":null,"request_end_unix_ms":1797415200000,"first_action_unix_ms":1797415200100,"done_unix_ms":1797415200412,"steps_run":1,"steps_skipped":0,"confirmations":0,"ok":true,"source":"typed","outcome":"done"}"#

    func testParsesARunLine() throws {
        let r = try XCTUnwrap(HistoryLog.parse(run))
        XCTAssertEqual(r.id, "q1")
        XCTAssertEqual(r.at, Date(timeIntervalSince1970: 1_797_415_200))
        XCTAssertEqual(r.heard, "open calendar")
        XCTAssertEqual(r.routine, "calendar.open")
        XCTAssertEqual(r.outcome, "done")
        XCTAssertTrue(r.ok)
        XCTAssertEqual(r.source, "typed")
        XCTAssertEqual(r.timeToDoneMs, 412)
        XCTAssertEqual(HistoryText.outcome(r).text, "Done")
        XCTAssertEqual(HistoryText.outcome(r).tone, .success)
    }

    func testToleratesMissingAndOddFields() throws {
        // log_text off: empty request. No routine, no done time, ts only.
        let bare = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","ts":"2026-12-16T10:00:00Z","request":"","ok":false,"outcome":"no_match"}"#, number: 7))
        XCTAssertEqual(bare.id, "line-7")
        XCTAssertEqual(bare.at, Date(timeIntervalSince1970: 1_797_415_200))
        XCTAssertNil(bare.heard)
        XCTAssertNil(bare.routine)
        XCTAssertNil(bare.timeToDoneMs)
        XCTAssertEqual(HistoryText.heard(bare), "Text not logged")
        XCTAssertEqual(HistoryText.routine(bare), "—")
        XCTAssertEqual(HistoryText.outcome(bare).text, "No match")
        XCTAssertEqual(HistoryText.outcome(bare).tone, .failure)
        // Wrong types are left out, not fatal.
        let odd = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","request":42,"routine":["x"],"request_end_unix_ms":"soon","done_unix_ms":true,"ok":"yes"}"#))
        XCTAssertNil(odd.heard)
        XCTAssertNil(odd.routine)
        XCTAssertNil(odd.at)
        XCTAssertNil(odd.timeToDoneMs)
        XCTAssertFalse(odd.ok)
        XCTAssertEqual(HistoryText.outcome(odd).text, "Failed")
        // Hashed text is never shown.
        let hashed = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","request":"9f3a","request_hashed":true,"request_end_unix_ms":5,"ok":true}"#))
        XCTAssertNil(hashed.heard)
        XCTAssertEqual(HistoryText.heard(hashed), "Text hashed")
        // A done time before the request end is not a duration.
        XCTAssertNil(HistoryLog.parse(#"{"kind":"run","request_end_unix_ms":10,"done_unix_ms":5}"#)?.timeToDoneMs)
    }

    func testSkipsWhatIsNotARun() {
        XCTAssertNil(HistoryLog.parse("not json"))
        XCTAssertNil(HistoryLog.parse(""))
        XCTAssertNil(HistoryLog.parse("[1,2]"))
        XCTAssertNil(HistoryLog.parse(#"{"kind":"run""#))
        // A hand-captured line (kind captured, or no kind and no request end).
        XCTAssertNil(HistoryLog.parse(#"{"kind":"captured","id":"c1","ts":"2026-12-16T10:00:00Z","source":"voice","text":"hi"}"#))
        XCTAssertNil(HistoryLog.parse(#"{"id":"c1","ts":"2026-12-16T10:00:00Z","source":"voice","text":"hi"}"#))
        // An unmarked line from the app (a request end) is kept.
        XCTAssertNotNil(HistoryLog.parse(#"{"request_id":"a","request_end_unix_ms":1,"ok":true}"#))
    }

    func testNewestFirstLimitedAndDeduplicated() {
        var lines: [String] = []
        for i in 0..<250 {
            lines.append(#"{"kind":"run","request_id":"r\#(i)","request_end_unix_ms":\#(1000 + i),"ok":true}"#)
            if i % 50 == 0 { lines.append("garbage {") }
        }
        // A later line for the same request replaces the earlier one.
        lines.append(#"{"kind":"run","request_id":"r249","request_end_unix_ms":9999,"ok":false}"#)
        let rows = HistoryLog.rows(lines.joined(separator: "\n") + "\n")
        XCTAssertEqual(rows.count, HistoryLog.limit)
        XCTAssertEqual(rows.first?.id, "r249")
        XCTAssertEqual(rows.first?.ok, false)
        XCTAssertEqual(rows[1].id, "r248")
        XCTAssertEqual(rows.last?.id, "r50")
        XCTAssertEqual(HistoryLog.rows("", limit: 10), [])
    }

    func testTailReadDropsThePartialFirstLine() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("reflex-history-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("requests.jsonl")
        let a = #"{"kind":"run","request_id":"a","request":"first one, long enough to be cut","request_end_unix_ms":1,"ok":true}"#
        let b = #"{"kind":"run","request_id":"b","request_end_unix_ms":2,"ok":true}"#
        try (a + "\n" + b + "\n").write(to: url, atomically: true, encoding: .utf8)
        XCTAssertEqual(HistoryLog.read(url).map(\.id), ["b", "a"])
        // Only the end of the file: the cut first line is dropped, not misread.
        XCTAssertEqual(HistoryLog.read(url, tailBytes: b.utf8.count + 20).map(\.id), ["b"])
        XCTAssertEqual(HistoryLog.read(dir.appendingPathComponent("missing.jsonl")), [])
    }

    func testLogLocation() {
        XCTAssertEqual(HistoryLog.defaultURL(environment: ["REFLEX_HOME": "/rx-home"], home: "/h")?.path,
                       "/rx-home/logs/requests.jsonl")
        XCTAssertEqual(HistoryLog.defaultURL(environment: ["HOME": "/h"], home: nil)?.path,
                       "/h/Library/Application Support/Reflex/logs/requests.jsonl")
        XCTAssertEqual(HistoryLog.defaultURL(environment: ["REFLEX_HOME": ""], home: "/h")?.path,
                       "/h/Library/Application Support/Reflex/logs/requests.jsonl")
        XCTAssertNil(HistoryLog.defaultURL(environment: [:], home: nil))
    }

    func testFormatting() {
        XCTAssertEqual(HistoryText.duration(412), "412 ms")
        XCTAssertEqual(HistoryText.duration(1234), "1.2 s")
        XCTAssertEqual(HistoryText.duration(65_000), "1 min 5 s")
        func row(_ outcome: String?, ok: Bool = false, dry: Bool = false) -> HistoryRow {
            HistoryRow(id: "x", at: nil, heard: nil, routine: nil, outcome: outcome, ok: ok, dryRun: dry)
        }
        XCTAssertEqual(HistoryText.outcome(row("dry_run")).text, "Dry run")
        XCTAssertEqual(HistoryText.outcome(row("dry_run")).tone, .neutral)
        XCTAssertEqual(HistoryText.outcome(row("some_new_kind")).text, "Some new kind")
        XCTAssertEqual(HistoryText.outcome(row(nil, dry: true)).text, "Dry run")
        XCTAssertEqual(HistoryText.outcome(row(nil, ok: true)).text, "Done")

        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(identifier: "UTC")!
        let locale = Locale(identifier: "en_GB")
        let now = Date(timeIntervalSince1970: 1_797_415_200)  // 2026-12-16 10:00 UTC
        XCTAssertEqual(HistoryText.time(nil, now: now, calendar: cal, locale: locale), "—")
        XCTAssertEqual(HistoryText.time(now.addingTimeInterval(-60), now: now, calendar: cal, locale: locale), "09:59:00")
        XCTAssertEqual(HistoryText.time(now.addingTimeInterval(-86_400), now: now, calendar: cal, locale: locale),
                       "Yesterday 10:00")
        let older = HistoryText.time(now.addingTimeInterval(-4 * 86_400), now: now, calendar: cal, locale: locale)
        XCTAssertTrue(older.contains("12") && older.contains("Dec") && older.contains("10:00"), older)
        let lastYear = HistoryText.time(now.addingTimeInterval(-400 * 86_400), now: now, calendar: cal, locale: locale)
        XCTAssertTrue(lastYear.contains("2025"), lastYear)
    }
}

final class HistoryReplayTests: XCTestCase {
    func testARowWithARequestIdReplaysByIt() throws {
        let row = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","request_id":"req-7","request_end_unix_ms":1700000000000,"ok":true}"#))
        XCTAssertEqual(row.requestId, "req-7")
        XCTAssertEqual(HistoryText.replay(row), .replay(requestId: "req-7"))
        XCTAssertEqual(HistoryText.replay(row)?.encoded(), #"{"id":"req-7","type":"replay"}"#)
    }

    func testARowWithoutARequestIdCannotBeReplayed() throws {
        let row = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","request_end_unix_ms":1700000000000,"ok":true}"#, number: 3))
        XCTAssertEqual(row.id, "line-3")
        XCTAssertNil(row.requestId)
        XCTAssertNil(HistoryText.replay(row))
        let blank = try XCTUnwrap(HistoryLog.parse(#"{"kind":"run","request_id":"","request_end_unix_ms":1,"ok":false}"#))
        XCTAssertNil(HistoryText.replay(blank))
    }
}
