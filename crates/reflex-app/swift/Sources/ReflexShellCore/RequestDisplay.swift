// What the result line (on the pill, or the overlay) shows for the engine's
// messages about a request, and for how long. Display only: the engine
// decides everything; this keeps the line truthful and makes sure it never
// stays up after a request ended.
//
// Rules:
// - A request is busy from its `working` / `listening` status until a
//   terminal one (`done`, `failed`, `stopped`) or `idle`, or an `error`
//   (the shell's line was not used, so nothing runs).
// - Every line shown after a request ended hides after a set time. Only
//   lines shown while it is busy may stay, and the terminal status always
//   replaces them with a line that hides.
// - Progress notices ("Looking for …", "Thinking…") show a spinner while the
//   request is busy; after 10 s the line reads "Still working…". A progress
//   notice that arrives after the request ended is an ordinary line.
// - "Learned: …" is subtle and short.
// - A question for a missing slot ("Several apps match: …") stays readable:
//   the failed status that follows it does not replace it.

import ReflexProtocol

public enum LineStyle: Equatable, Sendable {
    case normal
    /// A spinner while the engine works.
    case progress
    /// Quiet and short ("Learned: …").
    case subtle
    case success
    case failure
}

public struct DisplayLine: Equatable, Sendable {
    public let text: String
    public let style: LineStyle
    /// Seconds until it hides; nil while it stays (only while busy).
    public let hideAfter: Double?

    public init(text: String, style: LineStyle, hideAfter: Double?) {
        self.text = text
        self.style = style
        self.hideAfter = hideAfter
    }
}

/// The kinds of engine notice the line treats differently, from the
/// engine's fixed notice texts (reflex-app session).
public enum NoticeKind: Equatable, Sendable {
    case progress, found, learned, other

    public static func of(_ text: String) -> NoticeKind {
        if text.hasPrefix("Looking for ") || text == "Thinking…" { return .progress }
        if text.hasPrefix("Found ") { return .found }
        if text.hasPrefix("Learned: ") { return .learned }
        return .other
    }
}

public struct RequestDisplay: Equatable, Sendable {
    public private(set) var busy = false
    /// The latest line, nil when nothing is shown.
    public private(set) var line: DisplayLine?
    /// The engine's intended outcome for the current request.
    public private(set) var intended: String?
    /// A slot question asked during the current request.
    private var asked: String?
    /// Seconds a result stays.
    public var linger: Double

    public static let progressTimeout: Double = 10
    public static let stillWorking = "Still working…"
    public static let learnedTime: Double = 2

    public init(linger: Double = 2.5) {
        self.linger = linger
    }

    private mutating func show(_ text: String, _ style: LineStyle, _ hideAfter: Double?) -> DisplayLine {
        let l = DisplayLine(text: text, style: style, hideAfter: hideAfter)
        line = l
        return l
    }

    /// A line shown now: stays while busy, else hides after `after`.
    private func hold(_ after: Double) -> Double? { busy ? nil : after }

    public mutating func status(_ state: EngineState, line text: String, dryRun: Bool,
                                reason: String? = nil, guidance: String? = nil) -> DisplayLine? {
        switch state {
        case .working:
            if !busy { intended = nil; asked = nil }
            busy = true
            return nil
        case .listening:
            busy = true
            intended = nil
            asked = nil
            return show("Listening…", .progress, nil)
        case .idle:
            busy = false
            // Nothing may stay up once the engine is idle.
            if let l = line, l.hideAfter == nil { return show(l.text, l.style == .progress ? .normal : l.style, linger) }
            return nil
        case .done, .failed, .stopped:
            busy = false
            if state == .failed, guidance == nil, let asked {
                return show(asked, .normal, linger * 2.5)
            }
            let t = ResultLine.status(state, line: text, dryRun: dryRun, intended: intended,
                                      reason: reason, guidance: guidance)
            let isGuidance = t != text && state == .failed
            let style: LineStyle = state == .done ? .success : (state == .failed ? .failure : .normal)
            return show(t, style, isGuidance ? max(linger * 3, 8) : (state == .failed ? linger * 1.6 : linger))
        }
    }

    public mutating func notice(_ text: String) -> DisplayLine {
        switch NoticeKind.of(text) {
        case .progress where busy: return show(text, .progress, nil)
        case .learned: return show(text, .subtle, RequestDisplay.learnedTime)
        default: return show(text, .normal, hold(linger))
        }
    }

    /// No terminal status 10 s after a progress line: say so, keep the
    /// spinner. Nil when there is nothing to change.
    public mutating func progressTimedOut() -> DisplayLine? {
        guard busy, let l = line, l.style == .progress, l.text != "Listening…" else { return nil }
        return show(RequestDisplay.stillWorking, .progress, nil)
    }

    public mutating func intendedOutcome(_ text: String) -> DisplayLine {
        intended = text
        return show(text, .normal, hold(linger))
    }

    public mutating func ask(_ text: String) -> DisplayLine {
        asked = text
        return show(text, .normal, hold(linger * 2.5))
    }

    public mutating func reply(_ text: String) -> DisplayLine {
        show(text, .normal, hold(linger * 2.5))
    }

    /// A live or corrected transcript: stays while listening.
    public mutating func transcript(_ text: String) -> DisplayLine {
        show(text, .normal, hold(linger))
    }

    /// The engine could not use a line from the shell: nothing runs.
    public mutating func error(_ message: String) -> DisplayLine {
        busy = false
        return show("Engine: \(message)", .failure, linger * 2)
    }

    /// A shell-side line (permission guidance, engine stopped).
    public mutating func say(_ text: String, stays: Bool = false) -> DisplayLine {
        show(text, .normal, stays ? max(linger * 3, 8) : linger)
    }

    /// The engine stopped: nothing is running any more.
    public mutating func engineGone() {
        busy = false
        if let l = line, l.hideAfter == nil { line = DisplayLine(text: l.text, style: .normal, hideAfter: linger) }
    }

    /// The line hid (its time ran out).
    public mutating func hidden(_ l: DisplayLine) {
        if line == l { line = nil }
    }
}

/// The confirm prompt attached to the pill: the engine's question, Yes
/// (Return) and No (Esc), a countdown. The order on an answer matches the
/// submit path: hide, give the keyboard back, then send, then show the
/// pill again. Keys in the first half second cannot say yes, so a Return
/// already being typed cannot confirm. A timeout sends nothing (the engine
/// treats silence as no and closes the prompt itself).
public enum ConfirmEffect: Equatable, Sendable {
    case show(id: UInt64, question: String, detail: String)
    case hide
    case resignKey
    case send(ShellMessage)
    case showPill
}

public struct ConfirmPrompt: Equatable, Sendable {
    public private(set) var id: UInt64?
    public private(set) var shownAt: Double = 0
    public private(set) var deadline: Double = 0
    public static let guardTime: Double = 0.5

    public init() {}

    public var isOpen: Bool { id != nil }

    public mutating func open(id: UInt64, question: String, reasons: [String], countdownMs: UInt64,
                              now: Double) -> [ConfirmEffect] {
        self.id = id
        shownAt = now
        deadline = now + Double(countdownMs) / 1000
        let detail = reasons.isEmpty ? "" : "Asks because: " + reasons.joined(separator: ", ")
        return [.show(id: id, question: question, detail: detail)]
    }

    /// Return (yes) or Esc (no).
    public mutating func answer(_ yes: Bool, now: Double) -> [ConfirmEffect] {
        guard let id else { return [] }
        if yes && now - shownAt < ConfirmPrompt.guardTime { return [] }
        self.id = nil
        return [.hide, .resignKey, .send(.confirm(id: id, yes: yes)), .showPill]
    }

    /// The countdown, 1 at the start and 0 at the end.
    public func remaining(now: Double) -> Double {
        guard isOpen, deadline > shownAt else { return 0 }
        return max(0, min(1, (deadline - now) / (deadline - shownAt)))
    }

    /// Time is up: close, send nothing.
    public mutating func tick(now: Double) -> [ConfirmEffect] {
        guard isOpen, now >= deadline else { return [] }
        id = nil
        return [.hide, .resignKey, .showPill]
    }

    /// The engine closed the prompt (answered elsewhere, timed out, a stop).
    public mutating func closed(id closedId: UInt64) -> [ConfirmEffect] {
        guard id == closedId else { return [] }
        id = nil
        return [.hide, .resignKey, .showPill]
    }

    /// The engine went away.
    public mutating func reset() -> [ConfirmEffect] {
        guard isOpen else { return [] }
        id = nil
        return [.hide, .resignKey, .showPill]
    }
}
