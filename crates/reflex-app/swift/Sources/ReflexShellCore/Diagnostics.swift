// Copy diagnostics: a short text for a bug report. Only kinds and outcome
// words are kept, never what was typed or said, never an engine line (a
// line can quote the request: "No match for “…”").

import Foundation
import ReflexProtocol

public struct DiagnosticEntry: Equatable, Sendable {
    public let at: Date
    /// "> talk_down", "< status listening", "< partial", ...
    public let what: String
}

public struct DiagnosticsLog: Equatable, Sendable {
    public private(set) var entries: [DiagnosticEntry] = []
    public let capacity: Int

    public init(capacity: Int = 20) { self.capacity = capacity }

    public mutating func add(_ what: String, at: Date) {
        entries.append(DiagnosticEntry(at: at, what: what))
        if entries.count > capacity { entries.removeFirst(entries.count - capacity) }
    }

    /// The talk key or another message the shell sent (kind only).
    public mutating func sent(_ m: ShellMessage, at: Date) {
        add("> " + DiagnosticsLog.kind(of: m), at: at)
    }

    /// An engine message, by kind and outcome word only. Nil kinds (spend,
    /// unknown) are not kept.
    public mutating func received(_ m: EngineMessage, at: Date) {
        guard let k = DiagnosticsLog.kind(of: m) else { return }
        add("< " + k, at: at)
    }

    public static func kind(of m: ShellMessage) -> String {
        switch m {
        case .typed: return "typed"
        case .talkDown: return "talk_down"
        case .talkUp: return "talk_up"
        case .talkCancel: return "talk_cancel"
        case .confirm(_, let yes): return "confirm " + (yes ? "yes" : "no")
        case .confirmShown(_, let fully): return "confirm_shown " + (fully ? "fully" : "cut")
        case .setMode(let m): return "set_mode \(m.rawValue)"
        case .cancel: return "cancel"
        // The key only: never the value.
        case .getSettings: return "get_settings"
        case .setSetting(let c): return "set_setting \(c.key)"
        case .practiceStart: return "practice_start"
        case .practiceShortCommands: return "practice_start short_commands"
        case .practiceSkip: return "practice_skip"
        case .practiceStop: return "practice_stop"
        case .checkAutomation: return "check_automation"
        // An app's bundle id is not user content; kept for support.
        case .requestAutomation(let b): return "request_automation \(b)"
        case .speaking(let on): return "speaking " + (on ? "on" : "off")
        // The kind only: never the request id.
        case .replay: return "replay"
        case .drawingsClosed: return "drawings_closed"
        default: return "other"
        }
    }

    public static func kind(of m: EngineMessage) -> String? {
        switch m {
        case .hello(let h): return "hello protocol \(h.protocolVersion)"
        case .status(let state, _, let ms, let dryRun, _):
            var s = "status \(state.rawValue)"
            if dryRun { s += " dry_run" }
            if let ms { s += " \(ms) ms" }
            return s
        case .partial: return "partial"
        case .corrected(_, let parts): return "corrected (\(parts.filter { $0.heard != nil }.count) fixed)"
        case .heard(_, let parts): return "heard (\(parts.filter { $0.heard != nil }.count) fixed)"
        case .intended: return "intended"
        case .ask: return "ask"
        // Never the text.
        case .reply(let r): return "reply" + (r.speak ? " speak" : "")
        case .step: return "step"
        case .notice(let t):
            switch NoticeKind.of(t) {
            case .progress: return "notice progress"
            case .found: return "notice found"
            case .learned: return "notice learned"
            case .understood: return "notice understood"
            case .other: return MicrophoneLine.saysPermissionMissing(t) ? "notice microphone" : "notice"
            }
        case .mode(let m): return "mode \(m.rawValue)"
        case .confirm: return "confirm"
        case .confirmClosed(_, let confirmed, let reason):
            let r = ["answered", "timed_out", "cancelled"].contains(reason) ? reason : "other"
            return "confirm_closed \(confirmed ? "yes" : "no") \(r)"
        case .error: return "error"
        case .speech(let sp): return "speech \(sp.state.rawValue)"
        case .permissions(let p):
            return "permissions accessibility=\(p.accessibility) input_monitoring=\(p.inputMonitoring)"
        case .settings: return "settings"
        case .automation(let ts):
            return "automation " + ts.map { "\($0.bundleId)=\($0.state.rawValue)" }.joined(separator: " ")
        case .bye: return "bye"
        // The action only: a label can be on-screen text.
        case .pointer(let p): return "pointer \(p.action.rawValue)"
        case .pointerHide: return "pointer_hide"
        // The step only: a label can be on-screen text.
        case .annotate(let a): return "annotate" + (a.step.map { s in a.total.map { " \(s)/\($0)" } ?? "" } ?? "")
        case .annotateMenu(let m): return "annotate_menu" + (m.step.map { s in m.total.map { " \(s)/\($0)" } ?? "" } ?? "")
        case .annotateClear: return "annotate_clear"
        // The hold only: a label can be on-screen text.
        case .circle(let c): return "circle \(c.holdMs)ms"
        case .circleMove: return "circle_move"
        case .circleClear: return "circle_clear"
        // The kind only: a label can be on-screen text.
        case .shape(let sh): return "shape \(sh.kind.rawValue)"
        case .shapeMove: return "shape_move"
        case .shapeClear(let id): return id == nil ? "shape_clear all" : "shape_clear"
        case .listening(let on): return "listening " + (on ? "on" : "off")
        // How many only: names and hosts are the engine's own.
        case .destinations(let d): return "destinations \(d.count)"
        // Never the phrase or what was heard.
        case .practice(let p):
            return "practice " + (p.active ? "active" : "inactive") + (p.lastOk.map { $0 ? " ok" : " miss" } ?? "")
        case .spend, .unknown: return nil
        }
    }

    /// The text to copy. Everything here is already free of request text.
    public static func report(app: String, engine: String?, permissions: [String], talkKey: String,
                              speech: String?, mode: String?, log: DiagnosticsLog) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "HH:mm:ss.SSS"
        var lines = ["Reflex diagnostics", "App: \(app)", "Engine: \(engine ?? "not connected")"]
        if let mode { lines.append("Mode: \(mode)") }
        lines.append("Talk key: \(talkKey)")
        lines.append("Speech: \(speech ?? "unknown")")
        lines.append("Permissions:")
        lines += permissions.map { "  " + $0 }
        lines.append("Last \(log.entries.count) engine events:")
        lines += log.entries.map { "  \(f.string(from: $0.at)) \($0.what)" }
        return lines.joined(separator: "\n") + "\n"
    }
}
