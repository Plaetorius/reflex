// The History window's rows: the last requests from the engine's request
// log (`logs/requests.jsonl` in the support folder), newest first. Read
// only. The format is reflex-log's `run` line: the engine's RequestRecord
// (crates/reflex-types/src/clock.rs) plus `kind`, `ts` and
// `request_hashed`. Every field is optional here: a line that is not JSON
// is skipped, a field that is missing or of the wrong type is left out.

import Foundation
import ReflexProtocol

public struct HistoryRow: Equatable, Sendable, Identifiable {
    /// The request id, or the line number when the line has none.
    public let id: String
    /// The engine's request id; nil when the line has none (such a row
    /// cannot be replayed).
    public let requestId: String?
    public let at: Date?
    /// What was heard or typed; nil when the log has no text (`log_text`
    /// off, or hashed).
    public let heard: String?
    /// The text is a salted hash, not the request.
    public let hashed: Bool
    /// The routine that ran.
    public let routine: String?
    /// The engine's outcome kind (`done`, `no_match`, …), when logged.
    public let outcome: String?
    public let ok: Bool
    public let dryRun: Bool
    /// `typed` or `spoken`, when logged.
    public let source: String?
    /// From the end of the request to the goal observed true.
    public let timeToDoneMs: UInt64?

    public init(id: String, at: Date?, heard: String?, hashed: Bool = false, routine: String?,
                outcome: String?, ok: Bool, dryRun: Bool = false, source: String? = nil,
                timeToDoneMs: UInt64? = nil, requestId: String? = nil) {
        self.id = id
        self.requestId = requestId
        self.at = at
        self.heard = heard
        self.hashed = hashed
        self.routine = routine
        self.outcome = outcome
        self.ok = ok
        self.dryRun = dryRun
        self.source = source
        self.timeToDoneMs = timeToDoneMs
    }
}

public enum HistoryLog {
    /// Rows shown.
    public static let limit = 200
    /// Read at most this much from the end of the file.
    public static let tailBytes = 4 << 20

    /// The request log: `$REFLEX_HOME/logs/requests.jsonl` when set (the
    /// engine moves it there too), else
    /// `~/Library/Application Support/Reflex/logs/requests.jsonl`, as the
    /// engine resolves it (crates/reflex-app/src/paths.rs). The engine's
    /// hello also names it (`log_file`); that wins when present.
    public static func defaultURL(environment: [String: String], home: String?) -> URL? {
        if let dir = environment["REFLEX_HOME"], !dir.isEmpty {
            return URL(fileURLWithPath: dir, isDirectory: true)
                .appendingPathComponent("logs").appendingPathComponent("requests.jsonl")
        }
        guard let home = environment["HOME"].flatMap({ $0.isEmpty ? nil : $0 }) ?? home, !home.isEmpty else {
            return nil
        }
        return URL(fileURLWithPath: home, isDirectory: true)
            .appendingPathComponent("Library/Application Support/Reflex/logs/requests.jsonl")
    }

    /// One log line, or nil when it is not a request the app ran (not JSON,
    /// a hand-captured line, another kind).
    public static func parse(_ line: String, number: Int = 0) -> HistoryRow? {
        let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              let obj = try? JSONSerialization.jsonObject(with: Data(trimmed.utf8)),
              let o = obj as? [String: Any] else { return nil }
        let kind = o["kind"] as? String
        let end = uint(o["request_end_unix_ms"])
        // Only the app's own records: `kind: run`, or an unmarked line that
        // carries a request end (never a hand-captured line).
        guard kind == "run" || (kind == nil && end != nil) else { return nil }

        var at = end.map { Date(timeIntervalSince1970: Double($0) / 1000) }
        if at == nil, let ts = o["ts"] as? String { at = parseISO(ts) }
        let hashed = (o["request_hashed"] as? Bool) ?? false
        let text = (o["request"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let rid = (o["request_id"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        var ttd: UInt64?
        if let end, let done = uint(o["done_unix_ms"]), done >= end { ttd = done - end }
        return HistoryRow(
            id: rid ?? "line-\(number)",
            at: at,
            heard: hashed || (text?.isEmpty ?? true) ? nil : text,
            hashed: hashed && !(text?.isEmpty ?? true),
            routine: (o["routine"] as? String).flatMap { $0.isEmpty ? nil : $0 },
            outcome: (o["outcome"] as? String).flatMap { $0.isEmpty ? nil : $0 },
            ok: (o["ok"] as? Bool) ?? false,
            dryRun: (o["dry_run"] as? Bool) ?? false,
            source: o["source"] as? String,
            timeToDoneMs: ttd,
            requestId: rid)
    }

    /// The rows of a log's text, newest (last written) first, at most
    /// `limit`. `partialFirstLine`: the text starts mid-line (a tail read),
    /// so its first line is dropped.
    public static func rows(_ text: String, limit: Int = limit, partialFirstLine: Bool = false) -> [HistoryRow] {
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        if partialFirstLine, !lines.isEmpty { lines.removeFirst() }
        var out: [HistoryRow] = []
        var seen = Set<String>()
        for (i, l) in lines.enumerated().reversed() {
            guard out.count < limit else { break }
            guard let r = parse(String(l), number: i), !seen.contains(r.id) else { continue }
            seen.insert(r.id)
            out.append(r)
        }
        return out
    }

    /// Reads the file's last `tailBytes` and returns its rows. A missing
    /// or unreadable file gives no rows.
    public static func read(_ url: URL, limit: Int = limit, tailBytes: Int = tailBytes) -> [HistoryRow] {
        guard let h = try? FileHandle(forReadingFrom: url) else { return [] }
        defer { try? h.close() }
        guard let size = try? h.seekToEnd() else { return [] }
        let start = size > UInt64(tailBytes) ? size - UInt64(tailBytes) : 0
        guard (try? h.seek(toOffset: start)) != nil, let data = try? h.readToEnd() else { return [] }
        return rows(String(decoding: data, as: UTF8.self), limit: limit, partialFirstLine: start > 0)
    }

    private static func uint(_ v: Any?) -> UInt64? {
        guard let n = v as? NSNumber, CFGetTypeID(n) != CFBooleanGetTypeID() else { return nil }
        let d = n.doubleValue
        guard d.isFinite, d >= 0 else { return nil }
        return n.uint64Value
    }

    private static func parseISO(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: s) { return d }
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: s)
    }
}

/// How a row's outcome reads.
public enum HistoryTone: Equatable, Sendable {
    case success, neutral, failure
}

/// Wording for the History window.
public enum HistoryText {
    private static let outcomes: [String: (String, HistoryTone)] = [
        "done": ("Done", .success),
        "goal_already_true": ("Already done", .success),
        "dry_run": ("Dry run", .neutral),
        "not_confirmed": ("Not confirmed", .neutral),
        "stopped": ("Stopped", .neutral),
        "needs_slot": ("Asked for more", .neutral),
        "pick_declined": ("Choice declined", .neutral),
        "correction_not_confirmed": ("Correction not confirmed", .neutral),
        "no_speech": ("Nothing heard", .neutral),
        "no_match": ("No match", .failure),
        "permission": ("Missing permission", .failure),
        "permission_accessibility": ("Needs Accessibility", .failure),
        "permission_input_monitoring": ("Needs Input Monitoring", .failure),
        "mic_not_permitted": ("Needs Microphone", .failure),
        "check_failed": ("Check failed", .failure),
        "app_unreachable": ("App not reachable", .failure),
        "unlocated": ("Not found on screen", .failure),
        "refused_by_gate": ("Refused by the safety gate", .failure),
        "wrong_app_in_front": ("Wrong app in front", .failure),
        "no_window": ("No window", .failure),
        "unverified_app": ("Unverified app", .failure),
        "engine_error": ("Engine error", .failure),
        "planner_failed": ("Fallback failed", .failure),
        "heard_differently": ("Heard differently", .failure),
        "correction_refused": ("Correction refused", .failure),
    ]

    /// The action on a row.
    public static let replayTitle = "Replay as dry run"
    public static let replayHelp = "Runs this request again as a dry run: Reflex says what it would do; nothing is sent."
    /// History's note when the engine refuses `replay`.
    public static let replayUnsupported = "This engine cannot replay requests yet. Update Reflex."
    /// History's note when the engine is not running.
    public static let replayEngineDown = "The engine is not running. Restart it from the menu to replay."

    /// The message that replays a row (dry run, on the engine's side), or
    /// nil for a row without a request id.
    public static func replay(_ r: HistoryRow) -> ShellMessage? {
        r.requestId.map { .replay(requestId: $0) }
    }

    /// The outcome word and its tone. Without a logged outcome: from `ok`
    /// and `dry_run`. An unknown kind reads as its words.
    public static func outcome(_ r: HistoryRow) -> (text: String, tone: HistoryTone) {
        if let o = r.outcome {
            if let known = outcomes[o] { return (known.0, known.1) }
            let words = o.replacingOccurrences(of: "_", with: " ")
            return (words.prefix(1).uppercased() + words.dropFirst(), r.ok ? .success : .failure)
        }
        if r.ok { return ("Done", .success) }
        if r.dryRun { return ("Dry run", .neutral) }
        return ("Failed", .failure)
    }

    /// "Text not logged" when there is no text.
    public static func heard(_ r: HistoryRow) -> String {
        if let h = r.heard { return h }
        return r.hashed ? "Text hashed" : "Text not logged"
    }

    /// "—" when nothing ran.
    public static func routine(_ r: HistoryRow) -> String { r.routine ?? "—" }

    /// The entry's detail, shown only on hover, never in the row: its
    /// source, then how long it took (secondary; the row shows no time).
    public static func detail(_ r: HistoryRow) -> String {
        var lines: [String] = []
        if let s = r.source { lines.append("Source: \(s)") }
        if let ms = r.timeToDoneMs { lines.append("Took \(duration(ms))") }
        return lines.joined(separator: "\n")
    }

    /// "412 ms", "1.2 s", "1 min 5 s".
    public static func duration(_ ms: UInt64) -> String {
        if ms < 1000 { return "\(ms) ms" }
        if ms < 60_000 { return String(format: "%.1f s", Double(ms) / 1000) }
        let s = ms / 1000
        return "\(s / 60) min \(s % 60) s"
    }

    /// The time: "14:02:31" today, "Yesterday 14:02", else "12 Dec 14:02"
    /// (in the given locale's order), "—" when unknown.
    public static func time(_ date: Date?, now: Date, calendar: Calendar = .current,
                            locale: Locale = .current) -> String {
        guard let date else { return "—" }
        let f = DateFormatter()
        f.locale = locale
        f.timeZone = calendar.timeZone
        f.calendar = calendar
        if calendar.isDate(date, inSameDayAs: now) {
            f.setLocalizedDateFormatFromTemplate("jjmmss")
            return f.string(from: date)
        }
        f.setLocalizedDateFormatFromTemplate("jjmm")
        if let y = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(date, inSameDayAs: y) {
            return "Yesterday " + f.string(from: date)
        }
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        f.setLocalizedDateFormatFromTemplate(sameYear ? "dMMMjjmm" : "dMMMyyyyjjmm")
        return f.string(from: date)
    }
}
