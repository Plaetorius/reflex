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
import Foundation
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
    /// Quit and open Reflex again (speech off until it restarts).
    case restartReflex

    /// The System Settings page to open; empty for Reflex's own Settings.
    public var url: String {
        switch self {
        case .openMicrophoneSettings: return "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        case .openReflexSettings, .restartReflex: return ""
        }
    }

    /// The line's tooltip after its text.
    public var hint: String {
        switch self {
        case .openMicrophoneSettings: return "Click to open Microphone settings."
        case .openReflexSettings: return "Click to open Reflex Settings."
        case .restartReflex: return "Click to restart Reflex."
        }
    }
}

/// One piece of what the user said; `corrected` marks a word the engine's
/// vocabulary correction changed.
public struct SaidPart: Equatable, Sendable {
    public let text: String
    public let corrected: Bool
    public init(_ text: String, corrected: Bool = false) {
        self.text = text
        self.corrected = corrected
    }
}

/// The user's own words for a request (the live or final transcript),
/// kept apart from what Reflex says it does, so the two are never shown
/// as one.
public struct Said: Equatable, Sendable {
    public let parts: [SaidPart]
    public init(_ text: String) { parts = [SaidPart(text)] }
    public init(parts: [SaidPart]) { self.parts = parts }
    public init(_ text: String, corrected: [CorrectedPart]) {
        parts = corrected.isEmpty ? [SaidPart(text)] : corrected.map { SaidPart($0.text, corrected: $0.heard != nil) }
    }

    public var text: String { parts.map(\.text).joined() }
    public var count: Int { text.count }
    public var hasCorrections: Bool { parts.contains { $0.corrected } }

    /// The first `n` characters, cut with "…" when shorter than the whole
    /// (trailing spaces before the "…" dropped).
    public func prefix(_ n: Int) -> Said {
        guard n < count else { return self }
        var left = max(0, n)
        var out: [SaidPart] = []
        for p in parts where left > 0 {
            let t = String(p.text.prefix(left))
            left -= t.count
            out.append(SaidPart(t, corrected: p.corrected))
        }
        while let last = out.last, last.text.last == " " {
            out[out.count - 1] = SaidPart(String(last.text.dropLast()), corrected: last.corrected)
            if out[out.count - 1].text.isEmpty { out.removeLast() }
        }
        out.append(SaidPart("…"))
        return Said(parts: out)
    }
}

public struct DisplayLine: Equatable, Sendable {
    /// Reflex's part: what it does, its progress or its result ("" when the
    /// line is only the user's words).
    public let text: String
    public let style: LineStyle
    /// Seconds until it hides; nil while it stays (only while busy).
    public let hideAfter: Double?
    /// A click on the line does this (nil: nothing).
    public let action: LineAction?
    /// What the user said, shown as their words before Reflex's part.
    public let said: Said?

    public init(text: String, style: LineStyle, hideAfter: Double?, action: LineAction? = nil, said: Said? = nil) {
        self.text = text
        self.style = style
        self.hideAfter = hideAfter
        self.action = action
        self.said = said
    }

    /// The whole line as plain text (tooltips, onboarding):
    /// “Switch back” → Back to Grok.
    public var plain: String {
        let shown = TwoPartLine.parts(self)
        switch (shown.said, shown.action.isEmpty) {
        case (nil, _): return text
        case (let s?, true): return TwoPartLine.quoted(s.text)
        case (let s?, false): return TwoPartLine.quoted(s.text) + TwoPartLine.arrow + shown.action
        }
    }
}

/// The compact pill's two-part line: the user's words, dimmer and quoted,
/// then an arrow and what Reflex does. The heard part is cut first when the
/// line is too long; an action that only repeats the words shows once.
public enum TwoPartLine {
    public static let arrow = " \u{2192} "
    /// Fewer heard characters than this are not worth showing.
    public static let minHeard = 6

    public static func quoted(_ s: String) -> String { "\u{201C}" + s + "\u{201D}" }

    /// Lower case, letters and digits only, single spaces.
    public static func normalized(_ s: String) -> String {
        let kept = s.lowercased().unicodeScalars.map { CharacterSet.alphanumerics.contains($0) ? Character($0) : " " }
        return String(kept).split(separator: " ").joined(separator: " ")
    }

    /// The action says the same as the words (case and punctuation aside).
    public static func same(_ said: String, _ action: String) -> Bool {
        let a = normalized(said)
        return !a.isEmpty && a == normalized(action)
    }

    /// What the line shows: the words (nil when none) and Reflex's part
    /// ("" when it only repeats the words, or there is none).
    public static func parts(_ line: DisplayLine) -> (said: Said?, action: String) {
        guard let s = line.said, !s.text.trimmingCharacters(in: .whitespaces).isEmpty else { return (nil, line.text) }
        return (s, same(s.text, line.text) ? "" : line.text)
    }

    /// How many characters of the heard words to keep so the line fits:
    /// `count` keeps them all, 0 drops them (then only Reflex's part shows,
    /// cut at its end if it must be). `fits(n)` says whether the line with
    /// the first n characters (cut with "…") fits.
    public static func heardKept(count: Int, fits: (Int) -> Bool) -> Int {
        if count <= 0 || fits(count) { return max(0, count) }
        var lo = min(minHeard, count), hi = count - 1
        guard fits(lo) else { return 0 }
        while lo < hi {
            let mid = (lo + hi + 1) / 2
            if fits(mid) { lo = mid } else { hi = mid - 1 }
        }
        return lo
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
    /// "Understood as: <command>": a safe pick about to run without asking.
    case understood

    public static let understoodPrefix = "Understood as: "

    /// The command of an "Understood as: …" note, or nil.
    public static func understoodCommand(_ text: String) -> String? {
        guard text.hasPrefix(understoodPrefix) else { return nil }
        let c = text.dropFirst(understoodPrefix.count).trimmingCharacters(in: .whitespacesAndNewlines)
        return c.isEmpty ? nil : c
    }

    public static func of(_ text: String) -> NoticeKind {
        if understoodCommand(text) != nil { return .understood }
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
    /// The user's words for the current request: the latest partial, then
    /// the final transcript when the engine sends it.
    public private(set) var said: Said?
    /// The talk key is held (from `listening` until `working` or the end).
    public private(set) var listening = false
    public static let listeningText = "Listening…"
    public static let speechLoadingText = "Speech is loading…"
    /// The engine heard no speech: a neutral line, not a failure.
    public static let noSpeechText = "Didn't hear anything"
    public static let noSpeechReason = "no_speech"
    /// Seconds a result stays.
    public var linger: Double

    public static let progressTimeout: Double = 10
    public static let stillWorking = "Still working…"
    public static let learnedTime: Double = 2

    public init(linger: Double = 2.5) {
        self.linger = linger
    }

    private mutating func show(_ text: String, _ style: LineStyle, _ hideAfter: Double?,
                               action: LineAction? = nil, said: Said? = nil) -> DisplayLine {
        let l = DisplayLine(text: text, style: style, hideAfter: hideAfter, action: action, said: said)
        line = l
        return l
    }

    /// A line shown now: stays while busy, else hides after `after`.
    private func hold(_ after: Double) -> Double? { busy ? nil : after }

    public mutating func status(_ state: EngineState, line engineLine: String, dryRun: Bool,
                                reason: String? = nil, guidance: String? = nil) -> DisplayLine? {
        // Never a time to done on the pill.
        let text = ResultLine.withoutDuration(engineLine)
        switch state {
        case .working:
            // Words that came with the request (`heard`) stay; the last
            // request's were cleared when it ended.
            if !busy { intended = nil; asked = nil }
            busy = true
            // Released: the mic glyph goes; the words stay as heard.
            if listening, let l = line, l.style == .listening {
                listening = false
                return l.said == nil ? show("Working…", .progress, nil) : show("", .normal, nil, said: l.said)
            }
            listening = false
            return nil
        case .listening:
            busy = true
            listening = true
            intended = nil
            asked = nil
            said = nil
            return show(RequestDisplay.listeningText, .listening, nil)
        case .idle:
            busy = false
            listening = false
            said = nil
            // Nothing may stay up once the engine is idle.
            if let l = line, l.hideAfter == nil {
                return show(l.text, l.style == .progress ? .normal : l.style, linger, action: l.action, said: l.said)
            }
            return nil
        case .done, .failed, .stopped:
            busy = false
            listening = false
            // This line is the request's last with its words.
            let said = self.said
            self.said = nil
            if state != .done, MicrophoneLine.saysPermissionMissing(text) {
                return show(text, .failure, max(linger * 3, 8), action: .openMicrophoneSettings)
            }
            if RequestDisplay.isNoSpeech(reason: reason, line: text) {
                // Neutral: nothing went wrong, nothing was said.
                return show(text.isEmpty ? RequestDisplay.noSpeechText : text, .normal, linger * 1.6)
            }
            if state == .failed, guidance == nil, let asked {
                return show(asked, .normal, linger * 2.5, said: said)
            }
            if state == .done, !dryRun {
                // No result text: what Reflex did stays (the pill gives a
                // brief green cue, then dims it), part of one flow.
                return show(intended ?? "", .success, SuccessCue.settledFor, said: said)
            }
            let t = ResultLine.status(state, line: text, dryRun: dryRun, intended: intended,
                                      reason: reason, guidance: guidance)
            let isGuidance = t != text && state == .failed
            let style: LineStyle = state == .done ? .success : (state == .failed ? .failure : .normal)
            return show(t, style, isGuidance ? max(linger * 3, 8) : (state == .failed ? linger * 1.6 : linger),
                        said: isGuidance ? nil : said)
        }
    }

    /// The request ended with no speech heard (outcome `no_speech`, or the
    /// engine's line says so).
    public static func isNoSpeech(reason: String?, line: String) -> Bool {
        reason == noSpeechReason
            || line.trimmingCharacters(in: CharacterSet(charactersIn: " .")) == noSpeechText
            || line.trimmingCharacters(in: CharacterSet(charactersIn: " .")) == "Didn\u{2019}t hear anything"
    }

    public mutating func notice(_ text: String) -> DisplayLine {
        switch NoticeKind.of(text) {
        case .progress where busy: return show(text, .progress, nil, said: said)
        case .learned: return show(text, .subtle, RequestDisplay.learnedTime)
        // What was understood, beside the user's words, as `intended` is.
        case .understood: return intendedOutcome(NoticeKind.understoodCommand(text) ?? text)
        default: return show(text, .normal, hold(linger), said: busy ? said : nil)
        }
    }

    /// No terminal status 10 s after a progress line: say so, keep the
    /// spinner. Nil when there is nothing to change.
    public mutating func progressTimedOut() -> DisplayLine? {
        guard busy, let l = line, l.style == .progress else { return nil }
        return show(RequestDisplay.stillWorking, .progress, nil, said: l.said)
    }

    public mutating func intendedOutcome(_ text: String) -> DisplayLine {
        intended = text
        return show(text, .normal, hold(linger), said: said)
    }

    /// Show-me, a menu command: its path as text ("View › Week"), shown
    /// like the intended outcome; the request's words stay.
    public mutating func menuStep(_ text: String) -> DisplayLine {
        show(text, .normal, hold(linger), said: said)
    }

    public mutating func ask(_ text: String) -> DisplayLine {
        asked = text
        return show(text, .normal, hold(linger * 2.5), said: said)
    }

    public mutating func reply(_ text: String) -> DisplayLine {
        show(text, .normal, hold(linger * 2.5))
    }

    /// A live partial transcript: the user's words replace "Listening…"
    /// while the key is held (the mic glyph stays), stay while busy.
    public mutating func partial(_ text: String) -> DisplayLine {
        said = Said(text)
        return show("", listening ? .listening : .normal, hold(linger), said: said)
    }

    /// The final transcript (with any corrected words marked). It replaces
    /// the words on the line shown; Reflex's part stays as it is.
    public mutating func heard(_ text: String, parts: [CorrectedPart] = []) -> DisplayLine {
        said = Said(text, corrected: parts)
        if let l = line, !l.text.isEmpty, l.style != .listening, l.text != RequestDisplay.listeningText {
            return show(l.text, l.style, l.hideAfter, action: l.action, said: said)
        }
        return show("", .normal, hold(linger * 2), said: said)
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
        said = nil
        return show("Engine: \(message)", .failure, linger * 2)
    }

    /// A shell-side line (permission guidance, engine stopped).
    public mutating func say(_ text: String, stays: Bool = false) -> DisplayLine {
        show(text, .normal, stays ? max(linger * 3, 8) : linger)
    }

    /// The speech helper's status changed (SpeechStatusLine): restarting
    /// shows while it lasts, ready again briefly, off stays longer and
    /// offers a restart on a click. It does not touch a request's words.
    public mutating func speech(_ text: String, style: LineStyle, action: LineAction?) -> DisplayLine {
        let after: Double
        switch style {
        case .failure: after = max(linger * 4, 10)
        case .progress: after = max(linger * 3, 8)
        default: after = linger
        }
        return show(text, style, busy && style != .failure ? nil : after, action: action)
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
        said = nil
        listening = false
        if let l = line, l.hideAfter == nil {
            line = DisplayLine(text: l.text, style: .normal, hideAfter: linger, action: l.action, said: l.said)
        }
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

    /// The reasons line, in plain words: each reason the gate gives is a
    /// code ("declared:send"), shown as a short phrase ("sends a message").
    /// A code with no phrase still shows, never silently dropped: an
    /// unknown `declared:<label>` is "marked as risky: <label>", any other
    /// unknown code "may be risky". Reasons already in words (the engine's
    /// own: "picked by the local model") are kept. Empty only when the gate
    /// gave no reason.
    public static func detail(_ reasons: [String]) -> String {
        var phrases: [String] = []
        for r in reasons {
            guard let p = reasonPhrase(r), !phrases.contains(p) else { continue }
            phrases.append(p)
        }
        return phrases.isEmpty ? "" : "Asks because: " + phrases.joined(separator: ", ")
    }

    /// A gate reason in plain words; nil only for an empty reason.
    public static func reasonPhrase(_ reason: String) -> String? {
        let r = reason.trimmingCharacters(in: .whitespaces)
        guard !r.isEmpty else { return nil }
        let quoted = { (w: String) in "\u{201C}" + w + "\u{201D}" }
        switch r {
        case "secure-field": return "password field"
        case "secure-unknown": return "may type into a password field"
        case "submit:unknown-effect": return "may submit something"
        case "unknown-target": return "its target has no name"
        case "key:outside-text-input": return "a key press outside a text field"
        case "context:unknown": return "a dialog it could not read"
        case "chord:unparsed": return "a shortcut it could not read"
        case "chord:cmd+q": return "quits the app"
        case "chord:cmd+w": return "closes a window"
        case "advisory:nan": return "may be risky"
        default: break
        }
        // Words with spaces are the engine's own reasons, already plain;
        // anything else is a code.
        if r.contains(" ") { return r }
        let unknown = "may be risky"
        guard let colon = r.firstIndex(of: ":") else { return unknown }
        let kind = String(r[..<colon]), value = String(r[r.index(after: colon)...])
        switch kind {
        case "declared":
            switch value {
            case "send": return "sends a message"
            case "delete": return "deletes something"
            case "quit": return "quits the app"
            case "close": return "closes windows"
            case "lock": return "locks the screen"
            case "sleep": return "puts the Mac to sleep"
            case "erase": return "erases for good"
            case "system": return "ends your session"
            case "menu": return "runs a menu command"
            case "pay": return "pays"
            case "post", "publish": return "posts publicly"
            default:
                let label = value.replacingOccurrences(of: "_", with: " ")
                    .replacingOccurrences(of: "-", with: " ")
                return label.isEmpty ? unknown : "marked as risky: " + label
            }
        case "chord": return "a risky shortcut"
        case "ctrl-chord": return "a Control-key shortcut"
        case "advisory": return "may be risky"
        case "word", "extra": return value.isEmpty ? unknown : "says " + quoted(value)
        case "context": return value.isEmpty ? unknown : "the dialog says " + quoted(value)
        default: return unknown
        }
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
