// What the pill's line shows for the engine's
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

import CoreGraphics
import ReflexProtocol

public enum LineStyle: Equatable, Sendable {
    case normal
    /// The talk key is held: a microphone glyph that pulses (no level).
    case listening
    /// A spinner while the engine works.
    case progress
    /// Quiet and short ("Learned: …").
    case subtle
    case success
    case failure
}

/// What a click on the line does.
public enum LineAction: Equatable, Sendable {
    /// System Settings, Privacy & Security, Microphone.
    case openMicrophoneSettings
    /// Reflex's own Settings window (no URL: the shell opens it).
    case openReflexSettings

    /// The System Settings page to open; empty for Reflex's own Settings.
    public var url: String {
        switch self {
        case .openMicrophoneSettings: return "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        case .openReflexSettings: return ""
        }
    }

    /// The line's tooltip after its text.
    public var hint: String {
        switch self {
        case .openMicrophoneSettings: return "Click to open Microphone settings."
        case .openReflexSettings: return "Click to open Reflex Settings."
        }
    }
}

public struct DisplayLine: Equatable, Sendable {
    public let text: String
    public let style: LineStyle
    /// Seconds until it hides; nil while it stays (only while busy).
    public let hideAfter: Double?
    /// A click on the line does this (nil: nothing).
    public let action: LineAction?

    public init(text: String, style: LineStyle, hideAfter: Double?, action: LineAction? = nil) {
        self.text = text
        self.style = style
        self.hideAfter = hideAfter
        self.action = action
    }
}

/// The engine's final line says the microphone permission is missing.
/// Today only the text says so; a typed event is planned, and then only
/// this function changes.
public enum MicrophoneLine {
    public static func saysPermissionMissing(_ line: String) -> Bool {
        line.range(of: "microphone permission", options: .caseInsensitive) != nil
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
    /// The talk key is held (from `listening` until `working` or the end).
    public private(set) var listening = false
    public static let listeningText = "Listening…"
    public static let speechLoadingText = "Speech is loading…"
    public static let heardPrefix = "Heard: "
    /// Seconds a result stays.
    public var linger: Double

    public static let progressTimeout: Double = 10
    public static let stillWorking = "Still working…"
    public static let learnedTime: Double = 2

    public init(linger: Double = 2.5) {
        self.linger = linger
    }

    private mutating func show(_ text: String, _ style: LineStyle, _ hideAfter: Double?,
                               action: LineAction? = nil) -> DisplayLine {
        let l = DisplayLine(text: text, style: style, hideAfter: hideAfter, action: action)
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
            // Released: the mic glyph goes; the heard line follows.
            if listening, let l = line, l.style == .listening {
                listening = false
                return show(l.text == RequestDisplay.listeningText ? "Working…" : l.text,
                            l.text == RequestDisplay.listeningText ? .progress : .normal, nil)
            }
            listening = false
            return nil
        case .listening:
            busy = true
            listening = true
            intended = nil
            asked = nil
            return show(RequestDisplay.listeningText, .listening, nil)
        case .idle:
            busy = false
            listening = false
            // Nothing may stay up once the engine is idle.
            if let l = line, l.hideAfter == nil { return show(l.text, l.style == .progress ? .normal : l.style, linger) }
            return nil
        case .done, .failed, .stopped:
            busy = false
            listening = false
            if state != .done, MicrophoneLine.saysPermissionMissing(text) {
                return show(text, .failure, max(linger * 3, 8), action: .openMicrophoneSettings)
            }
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
        guard busy, let l = line, l.style == .progress else { return nil }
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

    /// A live partial transcript: replaces "Listening…" while the key is
    /// held (the mic glyph stays), stays while busy.
    public mutating func partial(_ text: String) -> DisplayLine {
        show(text, listening ? .listening : .normal, hold(linger))
    }

    /// The final transcript, after release: "Heard: …".
    public mutating func heard(_ text: String) -> DisplayLine {
        show(RequestDisplay.heardPrefix + text, .normal, hold(linger * 2))
    }

    /// A transcript the user edits (kept for the old path).
    public mutating func transcript(_ text: String) -> DisplayLine {
        show(text, .normal, hold(linger))
    }

    /// The talk key went down while the speech models are still loading:
    /// say so instead of showing nothing (nothing is sent).
    public mutating func speechLoading() -> DisplayLine {
        show(RequestDisplay.speechLoadingText, .progress, linger * 1.6)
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

    /// Reflex was opened again while running (Finder, Dock, Spotlight):
    /// the pill says it is here and offers Settings on a click.
    public static func reopenedText(shortcut: String) -> String {
        "Reflex is running. \(shortcut) to type."
    }
    public mutating func reopened(shortcut: String) -> DisplayLine {
        show(RequestDisplay.reopenedText(shortcut: shortcut), .normal, max(linger * 3, 8), action: .openReflexSettings)
    }

    /// The engine stopped: nothing is running any more.
    public mutating func engineGone() {
        busy = false
        listening = false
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
    /// The whole question and every reason are on screen, nothing cut.
    /// Until the view says so, yes is refused (no is always accepted).
    public private(set) var fullyShown = false
    public private(set) var shownAt: Double = 0
    public private(set) var deadline: Double = 0
    /// Seconds after the prompt appears during which yes is ignored. The
    /// engine uses the same number for a spoken yes (`CONFIRM_GUARD` in
    /// protocol.rs; a Rust test checks they agree).
    public static let guardTime: Double = 0.5

    public init() {}

    public var isOpen: Bool { id != nil }

    public mutating func open(id: UInt64, question: String, reasons: [String], countdownMs: UInt64,
                              now: Double) -> [ConfirmEffect] {
        self.id = id
        fullyShown = false
        shownAt = now
        deadline = now + Double(countdownMs) / 1000
        return [.show(id: id, question: question, detail: ConfirmPrompt.detail(reasons))]
    }

    /// The reasons line: every reason, none dropped.
    public static func detail(_ reasons: [String]) -> String {
        reasons.isEmpty ? "" : "Asks because: " + reasons.joined(separator: ", ")
    }

    /// The view laid the prompt out: `fully` only when no text is cut and
    /// the prompt is on screen.
    public mutating func shown(fully: Bool) {
        guard isOpen else { return }
        fullyShown = fully
    }

    /// Return (yes) or Esc (no).
    public mutating func answer(_ yes: Bool, now: Double) -> [ConfirmEffect] {
        guard let id else { return [] }
        if yes && (!fullyShown || now - shownAt < ConfirmPrompt.guardTime) { return [] }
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

/// Whether the confirm prompt fits attached above the pill with the whole
/// question and every reason readable, and how big it is then. The text
/// wraps in a column of `textWidth`; the prompt grows upward up to
/// `maxHeight`. Past that it does not fit and the separate panel is used:
/// a prompt never shows cut text.
public enum ConfirmFit {
    public static let width: CGFloat = 340
    /// Ring on the left (42 pt), margin on the right.
    public static let textX: CGFloat = 42
    public static let textWidth: CGFloat = width - textX - 12
    public static let minHeight: CGFloat = 62
    public static let maxHeight: CGFloat = 240
    public static let topPad: CGFloat = 10
    public static let textGap: CGFloat = 4
    public static let buttonsGap: CGFloat = 8
    public static let buttonsHeight: CGFloat = 20
    public static let bottomPad: CGFloat = 9

    public enum Placement: Equatable, Sendable {
        case attached(size: CGSize, questionHeight: CGFloat, detailHeight: CGFloat)
        /// Too long to show in full above the pill.
        case panel
    }

    /// `measure(text, bold, width)` is the full wrapped height of the text
    /// (the view measures with its real labels; tests use a fake).
    public static func place(question: String, detail: String,
                             measure: (String, Bool, CGFloat) -> CGFloat) -> Placement {
        let q = measure(question, true, textWidth).rounded(.up)
        let d = detail.isEmpty ? 0 : measure(detail, false, textWidth).rounded(.up)
        let h = topPad + q + (d > 0 ? textGap + d : 0) + buttonsGap + buttonsHeight + bottomPad
        guard h <= maxHeight else { return .panel }
        return .attached(size: CGSize(width: width, height: max(minHeight, h)), questionHeight: q, detailHeight: d)
    }

    /// Nothing cut: each label is at least as tall as its full text needs.
    public static func nothingCut(question: (shown: CGFloat, needed: CGFloat),
                                  detail: (shown: CGFloat, needed: CGFloat)) -> Bool {
        question.shown + 0.5 >= question.needed && detail.shown + 0.5 >= detail.needed
    }
}
