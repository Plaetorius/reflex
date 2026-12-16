// The `reflex serve` protocol, shell side: decode what the engine says,
// encode what the shell says. One JSON object per line, each with a "type".
// The Rust side (crates/reflex-app/src/protocol.rs) is the reference.

import Foundation

/// The protocol version this shell speaks. The engine's hello must match.
public let supportedProtocol: UInt32 = 1

/// Dry run (the default) or real input.
public enum Mode: String, Codable, Equatable, Sendable {
    case dryRun = "dry_run"
    case real
}

/// The engine's state in a status message.
public enum EngineState: String, Codable, Equatable, Sendable {
    case idle, listening, working, done, failed, stopped
}

/// The talk key from config.yaml.
public struct TalkKey: Codable, Equatable, Sendable {
    public let name: String
    public let keycode: UInt16
    public init(name: String, keycode: UInt16) {
        self.name = name
        self.keycode = keycode
    }
}

/// Where the overlay line sits and how long a result stays.
public struct OverlaySettings: Codable, Equatable, Sendable {
    public let position: String
    public let lingerMs: UInt64
    enum CodingKeys: String, CodingKey {
        case position
        case lingerMs = "linger_ms"
    }
    public init(position: String, lingerMs: UInt64) {
        self.position = position
        self.lingerMs = lingerMs
    }
}

/// One piece of a corrected transcript; `heard` is set on corrected ones.
public struct CorrectedPart: Codable, Equatable, Sendable {
    public let text: String
    public let heard: String?
    public init(text: String, heard: String?) {
        self.text = text
        self.heard = heard
    }
}

/// The engine's first message.
public struct Hello: Equatable, Sendable {
    public let protocolVersion: UInt32
    public let version: String
    public let mode: Mode
    public let talkKey: TalkKey
    public let overlay: OverlaySettings
    public let spend: String?
    public let notes: [String]
    public let routesDir: String?
    public let logFile: String?
}

/// A message from the engine.
public enum EngineMessage: Equatable, Sendable {
    case hello(Hello)
    case status(state: EngineState, line: String, ms: UInt64?, dryRun: Bool, reason: String?)
    case partial(String)
    /// The final transcript after vocabulary correction, in pieces.
    case corrected(text: String, parts: [CorrectedPart])
    case intended(String)
    case ask(String)
    case reply(String)
    case step(String)
    case notice(String)
    case mode(Mode)
    case confirm(id: UInt64, description: String, reasons: [String], countdownMs: UInt64)
    case confirmClosed(id: UInt64, confirmed: Bool, reason: String)
    case spend(String)
    case error(String)
    case bye
    /// A type this shell does not know (a newer engine). Ignored.
    case unknown(String)
}

/// Why a line could not be decoded.
public enum DecodeError: Error, Equatable {
    case notJSON
    case missing(type: String, field: String)
}

private struct Raw: Decodable {
    let type: String
    let protocolVersion: UInt32?
    let version: String?
    let mode: Mode?
    let talkKey: TalkKey?
    let overlay: OverlaySettings?
    let spend: String?
    let notes: [String]?
    let routesDir: String?
    let logFile: String?
    let state: EngineState?
    let line: String?
    let ms: UInt64?
    let dryRun: Bool?
    let reason: String?
    let text: String?
    let id: UInt64?
    let description: String?
    let reasons: [String]?
    let countdownMs: UInt64?
    let confirmed: Bool?
    let message: String?
    let parts: [CorrectedPart]?

    enum CodingKeys: String, CodingKey {
        case type, version, mode, overlay, spend, notes, state, line, ms, reason, text, id
        case description, reasons, confirmed, message, parts
        case protocolVersion = "protocol"
        case talkKey = "talk_key"
        case dryRun = "dry_run"
        case countdownMs = "countdown_ms"
        case routesDir = "routes_dir"
        case logFile = "log_file"
    }
}

extension EngineMessage {
    /// Decodes one line from the engine.
    public static func decode(_ line: String) throws -> EngineMessage {
        let raw: Raw
        do {
            raw = try JSONDecoder().decode(Raw.self, from: Data(line.utf8))
        } catch {
            throw DecodeError.notJSON
        }
        func need<T>(_ v: T?, _ field: String) throws -> T {
            guard let v else { throw DecodeError.missing(type: raw.type, field: field) }
            return v
        }
        switch raw.type {
        case "hello":
            return .hello(Hello(
                protocolVersion: try need(raw.protocolVersion, "protocol"),
                version: raw.version ?? "",
                mode: try need(raw.mode, "mode"),
                talkKey: try need(raw.talkKey, "talk_key"),
                overlay: try need(raw.overlay, "overlay"),
                spend: raw.spend,
                notes: raw.notes ?? [],
                routesDir: raw.routesDir,
                logFile: raw.logFile))
        case "status":
            return .status(
                state: try need(raw.state, "state"), line: try need(raw.line, "line"),
                ms: raw.ms, dryRun: raw.dryRun ?? false, reason: raw.reason)
        case "partial": return .partial(try need(raw.text, "text"))
        case "corrected":
            return .corrected(text: try need(raw.text, "text"), parts: try need(raw.parts, "parts"))
        case "intended": return .intended(try need(raw.text, "text"))
        case "ask": return .ask(try need(raw.text, "text"))
        case "reply": return .reply(try need(raw.text, "text"))
        case "step": return .step(try need(raw.text, "text"))
        case "notice": return .notice(try need(raw.text, "text"))
        case "mode": return .mode(try need(raw.mode, "mode"))
        case "confirm":
            return .confirm(
                id: try need(raw.id, "id"), description: try need(raw.description, "description"),
                reasons: raw.reasons ?? [], countdownMs: try need(raw.countdownMs, "countdown_ms"))
        case "confirm_closed":
            return .confirmClosed(
                id: try need(raw.id, "id"), confirmed: try need(raw.confirmed, "confirmed"),
                reason: raw.reason ?? "")
        case "spend": return .spend(try need(raw.line, "line"))
        case "error": return .error(try need(raw.message, "message"))
        case "bye": return .bye
        default: return .unknown(raw.type)
        }
    }
}

/// A message from the shell.
public enum ShellMessage: Equatable, Sendable {
    case hello
    case typed(String)
    case talkDown
    case talkUp
    case talkCancel
    /// `yes` is true only for an explicit Confirm by the user.
    case confirm(id: UInt64, yes: Bool)
    case cancel
    case setMode(Mode)
    case reload
    /// "Undo that": revert the last correction.
    case undo
    /// The user edited the last transcript into this text.
    case edit(String)
    case spend
    case quit

    private struct Wire: Encodable {
        let type: String
        var text: String? = nil
        var id: UInt64? = nil
        var yes: Bool? = nil
        var mode: Mode? = nil
        var protocolVersion: UInt32? = nil
        enum CodingKeys: String, CodingKey {
            case type, text, id, yes, mode
            case protocolVersion = "protocol"
        }
    }

    /// One line for the engine, without the newline.
    public func encoded() -> String {
        let w: Wire
        switch self {
        case .hello: w = Wire(type: "hello", protocolVersion: supportedProtocol)
        case .typed(let t): w = Wire(type: "typed", text: t)
        case .talkDown: w = Wire(type: "talk_down")
        case .talkUp: w = Wire(type: "talk_up")
        case .talkCancel: w = Wire(type: "talk_cancel")
        case .confirm(let id, let yes): w = Wire(type: "confirm", id: id, yes: yes)
        case .cancel: w = Wire(type: "cancel")
        case .setMode(let m): w = Wire(type: "set_mode", mode: m)
        case .reload: w = Wire(type: "reload")
        case .undo: w = Wire(type: "undo")
        case .edit(let t): w = Wire(type: "edit", text: t)
        case .spend: w = Wire(type: "spend")
        case .quit: w = Wire(type: "quit")
        }
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        // Encoding a struct of strings, numbers and booleans cannot fail.
        let data = (try? enc.encode(w)) ?? Data("{\"type\":\"quit\"}".utf8)
        return String(decoding: data, as: UTF8.self)
    }
}
