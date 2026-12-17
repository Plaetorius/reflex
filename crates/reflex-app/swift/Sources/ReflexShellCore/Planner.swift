// Settings' "Planner" and "Custom instructions" groups, without SwiftUI:
// the wording, the limits the engine enforces (so the window says so
// before sending), and the lists. The engine owns every value (`settings`,
// `set_setting`); a key is never typed or kept here: Settings only names
// the Keychain item the engine reads it from.

import Foundation
import ReflexProtocol

public enum PlannerText {
    public static let title = "Planner"
    public static let detail = "Works out steps when no command fits. Off: Reflex only runs its own commands."

    public static func name(_ p: FallbackProvider) -> String {
        switch p {
        case .none: return "Off"
        case .anthropic: return "Claude (Anthropic)"
        case .openaiCompatible: return "OpenAI-compatible server"
        }
    }

    /// Where the OpenAI-compatible server is.
    public static func location(_ s: OpenAIServer) -> String {
        s.local ? "On this Mac \u{2014} nothing leaves" : "Cloud server"
    }

    /// Which Keychain item holds the key, or nil when none is needed.
    public static func keyHint(provider: FallbackProvider, server: OpenAIServer?) -> String? {
        switch provider {
        case .none: return nil
        case .anthropic: return keyLine(account: OpenAIServer.anthropicAccount) + " (or ANTHROPIC_API_KEY)."
        case .openaiCompatible:
            guard let server else { return nil }
            if server.local { return "No key needed: the server is on this Mac." }
            guard !server.keyAccount.isEmpty else { return nil }
            return keyLine(account: server.keyAccount) + "."
        }
    }

    private static func keyLine(account: String) -> String {
        "Key: Keychain item \u{201C}\(OpenAIServer.keychainService)\u{201D}, account \u{201C}\(account)\u{201D}"
    }

    /// The Terminal command that stores a key there; `-w` with no value
    /// asks for it, so it is never on the command line or in the shell's
    /// history.
    public static func keyCommand(account: String) -> String {
        "security add-generic-password -U -s \(OpenAIServer.keychainService) -a \(account) -w"
    }

    public static let notBuiltIn = "This build of Reflex cannot use an OpenAI-compatible server."
    public static let pricesNeeded = "A server off this Mac needs both prices and a key."

    /// A one-line value the engine takes (`openai_label`, `_base_url`,
    /// `_model`): one line, at most 256 bytes.
    public static func isOneLine(_ s: String) -> Bool {
        !s.contains(where: \.isNewline) && s.utf8.count <= 256
    }

    /// A price as typed: empty clears it (`.some(nil)`); a number from 0 to
    /// 1000 is taken; anything else is refused (nil).
    public static func price(_ text: String) -> Double?? {
        let t = text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: "$", with: "")
        if t.isEmpty { return .some(nil) }
        guard let v = Double(t), v.isFinite, v >= 0, v <= 1000 else { return nil }
        return .some(v)
    }

    /// A price for its field: "" when unset.
    public static func priceText(_ v: Double?) -> String {
        guard let v else { return "" }
        return v == v.rounded() ? String(Int(v)) : String(v)
    }
}

/// The custom instructions and the per-app notes.
public enum InstructionsText {
    /// The engine's limit for the instructions and for each note.
    public static let limit = 1024

    public static func bytes(_ s: String) -> Int { s.utf8.count }
    public static func fits(_ s: String) -> Bool { bytes(s) <= limit }

    /// "120 / 1024 bytes".
    public static func counter(_ s: String) -> String { "\(bytes(s)) / \(limit) bytes" }

    public static let detail =
        "Told to the planner with every step-planning call, below its own rules: they can choose among ways "
        + "to do something, never skip a check or a confirmation."
    public static let notesDetail = "A note for one app is sent only when a request is for that app."
    public static let planMemoryTitle = "Remember recent requests for the planner"
    /// Under the switch: what is sent, and when.
    public static let planMemoryDetail =
        "When the planner works out steps for an app it may plan in, it also gets your last 5 requests in that "
        + "app and how each ended. Commands with names or messages are sent as their pattern, never what you "
        + "said for them. Off by default; turning it off forgets them."
}

/// One app's note as the list shows it.
public struct AppNoteRow: Equatable, Sendable, Identifiable {
    public var id: String { bundleId }
    public let bundleId: String
    public let name: String
    public let text: String
}

/// An app that can get a note.
public struct NoteableApp: Equatable, Sendable, Identifiable {
    public var id: String { bundleId }
    public let bundleId: String
    public let name: String
    public init(bundleId: String, name: String) {
        self.bundleId = bundleId
        self.name = name
    }
}

public enum AppNotesList {
    /// The notes, by app name (`name` gives a bundle id's name; the bundle
    /// id when it gives none).
    public static func rows(_ notes: [String: String]?, name: (String) -> String?) -> [AppNoteRow] {
        (notes ?? [:]).compactMap { b, t in
            t.isEmpty ? nil : AppNoteRow(bundleId: b, name: name(b) ?? b, text: t)
        }
        .sorted {
            let c = $0.name.localizedStandardCompare($1.name)
            return c == .orderedSame ? $0.bundleId < $1.bundleId : c == .orderedAscending
        }
    }

    /// The running apps to pick from: once each, by name, without Reflex
    /// itself, those without a bundle id, or those that have a note.
    public static func choices(running: [NoteableApp], own: String?, noted: Set<String>) -> [NoteableApp] {
        var seen = Set<String>()
        return running.filter { a in
            guard !a.bundleId.isEmpty, a.bundleId != own, !noted.contains(a.bundleId),
                  !seen.contains(a.bundleId) else { return false }
            seen.insert(a.bundleId)
            return true
        }
        .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}
