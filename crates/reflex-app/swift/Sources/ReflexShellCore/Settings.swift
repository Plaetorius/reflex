// The Settings window's state for the engine's settings: what to show,
// whether the controls are usable, and the note when they are not. The
// engine owns the values (`get_settings`, `set_setting`, answered by
// `settings`); this only tracks what was asked and what came back, so an
// engine that never answers leaves the controls disabled with a short note
// instead of showing values nobody confirmed.

import Foundation
import ReflexProtocol

/// Whether the engine settings can be used.
public enum EngineSettingsAvailability: Equatable, Sendable {
    /// The engine is not running.
    case engineDown
    /// Asked; no answer yet (and not yet past the timeout).
    case waiting
    /// The engine answered: show these, controls enabled.
    case ready(EngineSettings)
    /// Asked and never answered: an engine without settings support.
    case noAnswer
}

public struct EngineSettingsSession: Equatable, Sendable {
    /// How long to wait for a `settings` answer.
    public static let answerTimeout: TimeInterval = 3

    /// The values the engine last sent.
    public private(set) var confirmed: EngineSettings?
    /// A change sent and not yet answered, applied on top of `confirmed`.
    public private(set) var pending: SettingChange?
    private var askedAt: Date?
    /// A change that the engine never confirmed (shown as a note).
    public private(set) var lastChangeUnconfirmed = false
    public private(set) var engineUp = false
    /// The engine answered a settings message with an error: it does not
    /// know them (an older engine).
    public private(set) var unsupported = false

    public init() {}

    /// An engine `error` caused by a settings message (an older engine
    /// answers "bad message: unknown variant `get_settings`…"). The shell
    /// treats it as "no settings support" and does not show it as a
    /// request error.
    public static func isSettingsError(_ message: String) -> Bool {
        message.contains("get_settings") || message.contains("set_setting")
    }

    /// The engine refused a settings message.
    public mutating func refused() {
        unsupported = true
        pending = nil
        askedAt = nil
    }

    /// The engine started or stopped. A new engine is asked again.
    public mutating func setEngineUp(_ up: Bool) {
        engineUp = up
        if !up {
            askedAt = nil
            pending = nil
            unsupported = false
        }
    }

    /// `get_settings` was sent.
    public mutating func asked(at now: Date) {
        if askedAt == nil { askedAt = now }
    }

    /// `set_setting` was sent. The change shows until the answer.
    public mutating func changed(_ c: SettingChange, at now: Date) {
        pending = c
        askedAt = now
        lastChangeUnconfirmed = false
    }

    /// The engine's `settings` message.
    public mutating func received(_ s: EngineSettings) {
        confirmed = s
        pending = nil
        askedAt = nil
        unsupported = false
        lastChangeUnconfirmed = false
    }

    /// Called on a timer while the window is open: a change past the
    /// timeout falls back to the engine's last values.
    public mutating func tick(now: Date) {
        guard let askedAt, pending != nil, now.timeIntervalSince(askedAt) >= Self.answerTimeout else { return }
        pending = nil
        self.askedAt = nil
        lastChangeUnconfirmed = true
    }

    public func availability(now: Date) -> EngineSettingsAvailability {
        guard engineUp else { return .engineDown }
        if let confirmed { return .ready(pending.map(confirmed.applying) ?? confirmed) }
        if unsupported { return .noAnswer }
        guard let askedAt else { return .waiting }
        return now.timeIntervalSince(askedAt) >= Self.answerTimeout ? .noAnswer : .waiting
    }

    /// The short note under the engine settings, or nil.
    public func note(now: Date) -> String? {
        switch availability(now: now) {
        case .engineDown: return "The engine is not running. Restart it from the menu to change these."
        case .waiting: return "Asking the engine…"
        case .noAnswer: return "This engine does not report its settings. Edit config.yaml, or update Reflex."
        case .ready:
            return lastChangeUnconfirmed ? "The engine did not confirm the last change." : nil
        }
    }
}

/// Wording and units for the Settings window.
public enum SettingsText {
    /// The countdown stepper's range, in seconds.
    public static let countdownRange: ClosedRange<Int> = 3...60

    /// Milliseconds to whole seconds, inside the stepper's range.
    public static func countdownSeconds(_ ms: UInt64) -> Int {
        let s = Int((Double(ms) / 1000).rounded())
        return min(max(s, countdownRange.lowerBound), countdownRange.upperBound)
    }

    public static func countdownMs(_ seconds: Int) -> UInt64 {
        UInt64(min(max(seconds, countdownRange.lowerBound), countdownRange.upperBound)) * 1000
    }

    /// Under "Learn new commands from what I ask".
    public static let learnDetail =
        "When Reflex does not know a request, the cloud model works out the steps and Reflex keeps them "
        + "as a command. Needs the cloud fallback on. Off by default."

    /// Under "Show me before acting".
    public static let showMeDetail =
        "Before each step, Reflex points at what it will press. Menu commands are named, never pointed at."

    /// Under "Learn the sound of my short commands".
    public static let soundMatchDetail =
        "Helps Reflex hear short commands like \u{201C}back\u{201D}. Sound summaries only, on this Mac."

    /// Under "Start before I finish speaking".
    public static let actEarlyDetail =
        "Starts a clear, safe command while you are still holding the key. Anything risky, "
        + "irreversible or unclear waits for you to finish. Off by default."

    /// Under "Local decision model". The sizes are the model files'
    /// download sizes (reflex-decide MODELS.md); its memory use while
    /// running was not measured.
    public static let tier2Detail =
        "Picks between close matches on this Mac. Uses memory: it loads a model of about 1.4 to 3.1 GB "
        + "(file size). Off by default."

    public static let pickAutoRunTitle = "Run what I clearly meant without asking"
    public static let pickAutoRunDetail =
        "Only undoable commands with no risky step run at once; anything else still asks. On by default."
    public static let ocrLocateTitle = "Find text on screen when an element has no name"
    public static let ocrLocateDetail =
        "Reads the screen on this Mac only, and needs Screen Recording. Nothing is sent or stored. Off by default."
    public static let preferencesTitle = "Preferences Reflex remembers"
    public static let preferencesEmpty = "Nothing remembered yet."
    public static let preferencesUnknown = "This engine does not report what it remembers."


    /// The menu's and Settings' item.
    public static let muteTitle = "Mute microphone"
    /// Under "Mute microphone".
    public static let muteDetail = "Reflex does not listen until you unmute, even when you hold the talk key."

    /// Under "Hands-free listening".
    public static let handsFreeDetail =
        "Listens without the talk key, and acts only on speech that starts with \u{201C}Reflex\u{201D}. "
        + "Off by default."
    /// Added while the engine says it listens.
    public static let listeningNow = "Listening now."

    /// The line under "Hands-free listening".
    public static func handsFree(listening: Bool, muted: Bool) -> String {
        if muted { return handsFreeDetail + " Muted: not listening." }
        return listening ? handsFreeDetail + " " + listeningNow : handsFreeDetail
    }

    /// "15 s".
    public static func countdown(_ ms: UInt64) -> String { "\(countdownSeconds(ms)) s" }

    /// "$0.42". Negative or not-a-number reads as $0.00.
    public static func usd(_ v: Double) -> String {
        String(format: "$%.2f", v.isFinite && v > 0 ? v : 0)
    }

    /// "Today $0.04 · This month $1.20", or nil when the engine sent neither.
    public static func spend(today: Double?, month: Double?) -> String? {
        var parts: [String] = []
        if let today { parts.append("Today \(usd(today))") }
        if let month { parts.append("This month \(usd(month))") }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// "12 recordings kept. Nothing is uploaded."
    public static func recordings(_ n: UInt64?) -> String {
        let count: String
        switch n {
        case nil: count = ""
        case 0?: count = "No recordings kept. "
        case 1?: count = "1 recording kept. "
        case let n?: count = "\(n) recordings kept. "
        }
        return count + "Only on this Mac; nothing is uploaded."
    }
}

/// Settings' read-only "Where data can go", from the engine's
/// `destinations`.
public enum DestinationsText {
    public static let title = "Where data can go"
    /// The engine sent an empty list.
    public static let empty = "Nothing leaves this Mac"
    /// No list yet (an engine that does not send it, or not yet).
    public static let unknown = "The engine has not said yet."

    /// One row: its title and the line under it ("api.example.com · sends
    /// request text, routine names"; "On this Mac · keeps recordings").
    public static func row(_ d: Destination) -> (title: String, detail: String) {
        let name = d.name.trimmingCharacters(in: .whitespacesAndNewlines)
        let host = d.host.trimmingCharacters(in: .whitespacesAndNewlines)
        let place = d.local ? "On this Mac" : (host.isEmpty ? "Off this Mac" : host)
        let sends = d.sends.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        let what = sends.isEmpty ? nil : (d.local ? "keeps " : "sends ") + sends.joined(separator: ", ")
        return (name.isEmpty ? (host.isEmpty ? "Unnamed" : host) : name,
                [place, what].compactMap { $0 }.joined(separator: " · "))
    }

    /// The note under the list: nil while the list has rows.
    public static func note(_ items: [Destination]?) -> String? {
        guard let items else { return unknown }
        return items.isEmpty ? empty : nil
    }
}

/// One remembered preference as Settings lists it, with the typed request
/// that forgets it (a form the engine's `prefs::forget` takes: "forget that
/// <nickname>", "forget that <category>", "forget that <note as said>").
public struct PreferenceRow: Equatable, Sendable, Identifiable {
    public enum Kind: Equatable, Sendable { case nickname, defaultApp, note }
    public let id: String
    public let kind: Kind
    public let text: String
    public let forget: ShellMessage
}

public enum PreferencesList {
    /// The engine's categories, in its order, with their names.
    static let categories: [(key: String, name: String)] = [
        ("browser", "Browser"), ("music", "Music"), ("mail", "Mail"), ("notes", "Notes"),
    ]

    private static func forget(_ words: String) -> ShellMessage {
        .typed("forget that " + words.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Nicknames ("\u{201C}cal\u{201D} means Calendar"), then default apps
    /// ("Browser: Safari"), then notes as said. `appName` names a bundle id
    /// (the bundle id is shown when it gives none).
    public static func rows(_ p: RememberedPreferences?, appName: (String) -> String?) -> [PreferenceRow] {
        guard let p else { return [] }
        var rows: [PreferenceRow] = []
        for (nick, bundle) in p.nicknames.sorted(by: { $0.key < $1.key }) {
            let n = nick.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !n.isEmpty else { continue }
            rows.append(PreferenceRow(id: "nickname:" + n, kind: .nickname,
                                      text: "\u{201C}\(n)\u{201D} means \(appName(bundle) ?? bundle)", forget: forget(n)))
        }
        let known = Set(categories.map(\.key))
        let ordered = categories.filter { p.defaults[$0.key] != nil }
            + p.defaults.keys.filter { !known.contains($0) }.sorted().map { ($0, $0.prefix(1).uppercased() + $0.dropFirst()) }
        for (key, name) in ordered {
            guard let bundle = p.defaults[key] else { continue }
            rows.append(PreferenceRow(id: "default:" + key, kind: .defaultApp,
                                      text: "\(name): \(appName(bundle) ?? bundle)", forget: forget(key)))
        }
        for (i, note) in p.notes.enumerated() {
            let t = note.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !t.isEmpty else { continue }
            rows.append(PreferenceRow(id: "note:\(i):" + t, kind: .note, text: t, forget: forget(t)))
        }
        return rows
    }
}

/// The launch-at-login state as the system reports it (SMAppService),
/// without the framework, so the wording is tested.
public enum LoginItemState: Equatable, Sendable {
    case enabled
    case requiresApproval
    case notRegistered
    /// Not found: Reflex is not running from an app bundle.
    case notFound

    /// What the switch shows.
    public var isOn: Bool { self == .enabled || self == .requiresApproval }

    /// The line under the switch, or nil.
    public var note: String? {
        switch self {
        case .enabled, .notRegistered: return nil
        case .requiresApproval:
            return "Waiting for your approval in System Settings > General > Login Items."
        case .notFound: return "Only available when Reflex runs from Reflex.app."
        }
    }
}
