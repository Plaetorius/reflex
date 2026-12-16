// Voice practice, without AppKit: the user reads labeled phrases with the
// talk key so the engine can learn their voice (kept on this Mac only).
// This model holds what the practice window shows and which messages it
// sends; the engine picks the phrases, hears the presses and judges them,
// and executes nothing while practice runs.
//
// Wire (ReflexProtocol): the shell sends `practice_start` when the window
// opens, `practice_skip` for Skip, `practice_stop` for Done or closing the
// window; the engine answers each change with `practice`. An older engine
// answers `practice_start` with an error naming it: the window then says it
// needs a newer engine and sends nothing more.

import Foundation
import ReflexProtocol

public struct PracticeModel: Equatable, Sendable {
    public enum Phase: Equatable, Sendable {
        /// The window is closed; nothing runs.
        case closed
        /// `practice_start` went out; no answer yet.
        case starting
        /// The engine runs practice: a phrase to read.
        case active
        /// Every phrase was read (or skipped).
        case finished
        /// The engine ended practice before the end, or is not running.
        case stopped
        /// The engine does not know practice.
        case unsupported
    }

    public private(set) var phase: Phase = .closed
    public private(set) var state: PracticeState?

    public static let privacyLine = "Your voice is saved on this Mac only, to make Reflex hear you better. Nothing is uploaded."
    public static let unsupportedLine = "Voice practice needs a newer engine."
    public static let engineDownLine = "The engine is not running. Start it from the menu, then try again."

    public init() {}

    /// The window opened. Sends `practice_start` (nothing when the engine
    /// is down: the window says so).
    public mutating func open(engineUp: Bool) -> [ShellMessage] {
        state = nil
        guard engineUp else {
            phase = .stopped
            return []
        }
        phase = .starting
        return [.practiceStart]
    }

    /// "Short commands": practice the short spoken commands instead, five
    /// times each. Nothing when the engine is down or refuses practice.
    public mutating func startShortCommands(engineUp: Bool) -> [ShellMessage] {
        guard engineUp, canStartShortCommands else { return [] }
        state = nil
        phase = .starting
        return [.practiceShortCommands]
    }

    /// The "Short commands" button is offered: practice is known to the
    /// engine and not being started.
    public var canStartShortCommands: Bool {
        phase == .active || phase == .finished || phase == .stopped
    }

    /// Skip the current phrase.
    public mutating func skip() -> [ShellMessage] {
        phase == .active ? [.practiceSkip] : []
    }

    /// Done, or the window closed: stop, if anything may be running.
    public mutating func close() -> [ShellMessage] {
        let running = phase == .starting || phase == .active
        phase = .closed
        return running ? [.practiceStop] : []
    }

    /// The engine's `practice` message. Ignored while the window is closed
    /// (a late answer to a stop).
    public mutating func received(_ s: PracticeState) {
        guard phase != .closed, phase != .unsupported else { return }
        state = s
        if s.active {
            phase = .active
        } else {
            phase = s.total > 0 && s.index >= s.total ? .finished : .stopped
        }
    }

    /// An engine error. True when it refuses practice (an older engine):
    /// the window shows `unsupportedLine`; the caller shows nothing else.
    public mutating func error(_ message: String) -> Bool {
        guard ShellMessage.isPracticeError(message) else { return false }
        if phase != .closed { phase = .unsupported }
        return true
    }

    /// The engine exited: nothing runs any more.
    public mutating func engineGone() {
        if phase == .starting || phase == .active { phase = .stopped }
    }

    /// Practice runs (or is being started): the pill must not show
    /// listening, words or results for these presses.
    public var holdsTalkKey: Bool { phase == .starting || phase == .active }

    /// Whether an engine message about a request goes to the pill. While
    /// practice runs, the presses belong to the practice window.
    public func routesToPill(_ m: EngineMessage) -> Bool {
        guard holdsTalkKey else { return true }
        switch m {
        case .status, .partial, .corrected, .heard, .intended, .ask, .reply, .step, .notice: return false
        default: return true
        }
    }

    // MARK: Wording

    /// "Hold Right Option and say it".
    public static func instruction(talkKey: String) -> String { "Hold \(talkKey) and say it" }

    /// "12 of 60": the current phrase's number (from 1), never past the total.
    public var progress: String? {
        guard let s = state, s.total > 0 else { return nil }
        return "\(min(s.index + 1, s.total)) of \(s.total)"
    }

    /// Fraction done, 0 to 1 (phrases before the current one).
    public var fraction: Double {
        guard let s = state, s.total > 0 else { return 0 }
        return phase == .finished ? 1 : Double(min(s.index, s.total)) / Double(s.total)
    }

    /// The result of the last press: heard right, or what was heard
    /// (small and neutral). Nil before the first press.
    public enum Result: Equatable, Sendable {
        case right
        case heard(String)
        /// Judged wrong with nothing heard.
        case nothing
    }

    public var lastResult: Result? {
        guard let s = state, let ok = s.lastOk else { return nil }
        if ok { return .right }
        let heard = s.lastHeard?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return heard.isEmpty ? .nothing : .heard(heard)
    }

    /// The result as one line.
    public static func line(_ r: Result) -> String {
        switch r {
        case .right: return "Heard right"
        case .heard(let t): return "Heard \u{201C}\(t)\u{201D}"
        case .nothing: return "Nothing heard; try again"
        }
    }

    /// The card's title line for the phase (the phrase while active).
    public var headline: String {
        switch phase {
        case .closed, .starting: return "Getting ready…"
        case .active: return state?.phrase ?? "Getting ready…"
        case .finished: return "All done"
        case .stopped: return "Practice stopped"
        case .unsupported: return "Not available"
        }
    }

    /// The line under the headline.
    public func detail(talkKey: String, engineUp: Bool) -> String {
        switch phase {
        case .closed, .starting: return "Asking the engine for phrases."
        case .active: return PracticeModel.instruction(talkKey: talkKey)
        case .finished:
            let n = state?.total ?? 0
            return "You read \(n) phrase\(n == 1 ? "" : "s"). Reflex will hear you better."
        case .stopped: return engineUp ? "Open it again to go on." : PracticeModel.engineDownLine
        case .unsupported: return PracticeModel.unsupportedLine
        }
    }
}
