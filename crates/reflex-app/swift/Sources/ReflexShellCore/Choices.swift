// The engine's numbered question ("Which one? 1. Archive (Inbox) or 2.
// Archive (Drafts)?", an `ask`) as rows the user can click, and the speech
// helper's status (restarting, ready again, off) as pill lines. Without
// AppKit: the parsing, when the rows go, and the wording.
//
// A click answers as typing would: the row's number is sent as a typed
// line ("2"), which the engine takes as the answer to its question, just
// as a spoken "the second one" is.

import Foundation
import ReflexProtocol

/// A question with numbered choices.
public struct AskChoices: Equatable, Sendable {
    /// The question without the choices ("Which one?").
    public let question: String
    /// The choices, in order (choice 1 first).
    public let options: [String]

    public init(question: String, options: [String]) {
        self.question = question
        self.options = options
    }

    /// The choices in an `ask` text, or nil when it has fewer than two
    /// numbered ones. The engine's form (src/session.rs, `which_one`):
    /// "Which one? 1. A, 2. B or 3. C?". A choice may itself contain
    /// commas or "or": only ", <n+1>. " and " or <n+1>. " end one.
    public static func parse(_ text: String) -> AskChoices? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let first = t.range(of: "1. ") else { return nil }
        let question = t[..<first.lowerBound].trimmingCharacters(in: .whitespaces)
        // "1. " must start the choices: after the question's "?" or ":".
        guard let last = question.last, "?:".contains(last) else { return nil }
        var options: [String] = []
        var start = first.upperBound
        var n = 1
        while true {
            let next = n + 1
            let markers = [", \(next). ", " or \(next). "]
            let found = markers.compactMap { t.range(of: $0, range: start..<t.endIndex) }
                .min { $0.lowerBound < $1.lowerBound }
            guard let m = found else {
                var tail = String(t[start...]).trimmingCharacters(in: .whitespaces)
                if tail.hasSuffix("?") { tail.removeLast() }
                options.append(tail.trimmingCharacters(in: .whitespaces))
                break
            }
            options.append(String(t[start..<m.lowerBound]).trimmingCharacters(in: .whitespaces))
            start = m.upperBound
            n = next
        }
        guard options.count >= 2, options.allSatisfy({ !$0.isEmpty }) else { return nil }
        return AskChoices(question: question, options: options)
    }

    /// What a click on choice `index` (from 0) sends: its number, typed.
    public func answer(_ index: Int) -> ShellMessage? {
        guard options.indices.contains(index) else { return nil }
        return .typed("\(index + 1)")
    }

    /// The row's text: "1  Archive (Inbox)".
    public func rowTitle(_ index: Int) -> String { "\(index + 1)  \(options[index])" }
}

/// Which choices show, and until when. A new question replaces them; the
/// answer (typed, spoken or clicked), a new request, a stop, the engine
/// going on (`intended`, `circle`) or 30 s take them away.
public struct ChoicePrompt: Equatable, Sendable {
    public static let shownFor: Double = 30

    public private(set) var choices: AskChoices?
    public private(set) var deadline: Double?

    public init() {}

    /// An `ask`: rows when it is numbered, else none (and any shown go).
    public mutating func ask(_ text: String, now: Double) {
        choices = AskChoices.parse(text)
        deadline = choices == nil ? nil : now + ChoicePrompt.shownFor
    }

    /// True when this engine message takes the rows away.
    public static func ends(_ m: EngineMessage) -> Bool {
        switch m {
        case .status(let s, _, _, _, _): return s == .listening || s == .stopped || s == .working
        case .intended, .circle, .confirm, .reply, .error: return true
        default: return false
        }
    }

    /// True when this shell message takes the rows away (it is an answer,
    /// a new request or a stop).
    public static func ends(_ m: ShellMessage) -> Bool {
        switch m {
        case .typed, .talkDown, .cancel: return true
        default: return false
        }
    }

    public mutating func dismiss() {
        choices = nil
        deadline = nil
    }

    /// True when the rows timed out (and are gone).
    public mutating func tick(now: Double) -> Bool {
        guard let deadline, now >= deadline else { return false }
        dismiss()
        return true
    }
}

/// The speech helper's status as the pill and the menu show it.
public enum SpeechStatusLine {
    /// The menu item and the pill's action when speech is off for good.
    public static let restartTitle = "Restart Reflex"

    /// The engine restarts the helper ("Speech: restarting (… attempt n of
    /// 3)").
    public static func isRestarting(_ s: SpeechInfo) -> Bool {
        s.state == .loading && s.line.localizedCaseInsensitiveContains("restarting")
    }

    /// The line the pill shows for a change from `previous`, or nil (the
    /// first models load at start, and plain loading, are menu-only).
    public static func pillLine(_ s: SpeechInfo, previous: SpeechInfo?) -> (text: String, style: LineStyle, action: LineAction?)? {
        let line = s.line.isEmpty ? nil : s.line
        switch s.state {
        case .loading:
            guard isRestarting(s) else { return nil }
            return (line ?? "Speech: restarting", .progress, nil)
        case .ready:
            guard let p = previous, isRestarting(p) || p.state == .unavailable else { return nil }
            return ("Speech is ready again.", .success, nil)
        case .unavailable:
            // Only once it was working or restarting: at start, an off
            // speech is the menu's line (typing works).
            guard let p = previous, p.state != .unavailable, p.state != .off else { return nil }
            return ((line ?? "Speech is off") + " Click to restart Reflex.", .failure, .restartReflex)
        case .off:
            return nil
        }
    }

    /// Whether the menu offers "Restart Reflex".
    public static func offersRestart(_ s: SpeechInfo?) -> Bool { s?.state == .unavailable }

    /// The menu bar's tooltip addition, or nil.
    public static func menuBarNote(_ s: SpeechInfo?) -> String? {
        guard let s else { return nil }
        if isRestarting(s) { return "speech restarting" }
        if s.state == .unavailable { return "speech off" }
        return nil
    }
}
