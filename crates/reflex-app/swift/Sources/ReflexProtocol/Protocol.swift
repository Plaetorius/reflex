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

/// The global shortcut that brings up the command field, from
/// config.yaml. Optional in the hello: an engine that does not send it
/// leaves the shell on its default (Option+Space). `keycode` is a macOS
/// virtual key code; `modifiers` are any of "command", "option", "control",
/// "shift".
public struct CommandKey: Codable, Equatable, Sendable {
    public let name: String
    public let keycode: UInt16
    public let modifiers: [String]
    public init(name: String, keycode: UInt16, modifiers: [String]) {
        self.name = name
        self.keycode = keycode
        self.modifiers = modifiers
    }
}

/// Whether speech input can be used. Typed requests work in every state.
public enum SpeechState: String, Codable, Equatable, Sendable {
    case off, loading, ready, unavailable
}

/// The speech status, for a line in the menu.
public struct SpeechInfo: Codable, Equatable, Sendable {
    public let state: SpeechState
    public let line: String
    public init(state: SpeechState, line: String) {
        self.state = state
        self.line = line
    }
}

/// The engine's own permission checks, made in its process (`reflex
/// serve`), which is what acting depends on. Not sent by the engine yet:
/// optional in the hello, and as a `permissions` message.
public struct EnginePermissions: Codable, Equatable, Sendable {
    public let accessibility: Bool
    public let inputMonitoring: Bool
    enum CodingKeys: String, CodingKey {
        case accessibility
        case inputMonitoring = "input_monitoring"
    }
    public init(accessibility: Bool, inputMonitoring: Bool) {
        self.accessibility = accessibility
        self.inputMonitoring = inputMonitoring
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

/// The engine's settings the Settings window shows, in a `settings`
/// message (the answer to `get_settings` and to every `set_setting`).
///
/// The five settable fields are required; `recordings` and the two spend
/// figures are information only and may be absent (nil). Numbers may come
/// as integers or decimals.
public struct EngineSettings: Decodable, Equatable, Sendable {
    public var keepAudio: Bool
    public var logText: Bool
    public var menusEnabled: Bool
    public var fallbackEnabled: Bool
    public var confirmCountdownMs: UInt64
    /// Whether the engine reads where it acts, for Reflex's drawn yarn ball
    /// (`show_cursor`); nil from an engine that does not say.
    public var showCursor: Bool?
    /// How fast Reflex acts (`speed_mode`); nil from an engine that does
    /// not say, or a mode this shell does not know.
    public var speedMode: SpeedMode?
    /// Act in the background when possible (`background_mode`); nil from
    /// an engine that does not say.
    public var backgroundMode: Bool?
    /// Learn new commands from requests (`learn_enabled`, uses the cloud
    /// model); nil from an engine that does not say.
    public var learnEnabled: Bool?
    /// The local decision model (`tier2_enabled`); nil from an engine that
    /// does not say.
    public var tier2Enabled: Bool?
    /// Show-me mode (`show_me`); nil from an engine that does not say.
    public var showMe: Bool?
    /// Learn the sound of short commands (`sound_match_enabled`); nil
    /// from an engine that does not say.
    public var soundMatchEnabled: Bool?
    /// Start before I finish speaking (`act_early`); nil from an engine
    /// that does not say.
    public var actEarly: Bool?
    /// The microphone (`mic_device`): an input device's unique id, "" for
    /// the system default; nil from an engine that does not say.
    public var micDevice: String?
    /// The microphone muted (`mic_muted`); nil from an engine that does
    /// not say.
    public var micMuted: Bool?
    /// Hands-free listening (`hands_free`): acts only on speech that starts
    /// with "Reflex"; nil from an engine that does not say.
    public var handsFree: Bool?
    /// The planner's custom instructions (`instructions`, at most 1024
    /// bytes); nil from an engine that does not say.
    public var instructions: String?
    /// The planner's note per app, by bundle id (`app_notes`).
    public var appNotes: [String: String]?
    /// The planner sees the last few requests (`plan_memory`).
    public var planMemory: Bool?
    /// Run a safe model pick without asking (`pick_auto_run`).
    public var pickAutoRun: Bool?
    /// Find text on screen when an element has no name (`ocr_locate`).
    public var ocrLocate: Bool?
    /// What the user asked Reflex to remember (`preferences`), read only.
    public var preferences: RememberedPreferences?
    /// Who plans when no routine fits (`fallback_provider`); nil from an
    /// engine that does not say, or a provider this shell does not know.
    public var fallbackProvider: FallbackProvider?
    /// The OpenAI-compatible server (`openai`).
    public var openai: OpenAIServer?
    /// How many voice recordings are kept on this Mac.
    public var recordings: UInt64?
    public var spendTodayUsd: Double?
    public var spendMonthUsd: Double?

    enum CodingKeys: String, CodingKey {
        case keepAudio = "keep_audio"
        case logText = "log_text"
        case menusEnabled = "menus_enabled"
        case fallbackEnabled = "fallback_enabled"
        case confirmCountdownMs = "confirm_countdown_ms"
        case showCursor = "show_cursor"
        case speedMode = "speed_mode"
        case backgroundMode = "background_mode"
        case learnEnabled = "learn_enabled"
        case tier2Enabled = "tier2_enabled"
        case showMe = "show_me"
        case soundMatchEnabled = "sound_match_enabled"
        case actEarly = "act_early"
        case micDevice = "mic_device"
        case micMuted = "mic_muted"
        case handsFree = "hands_free"
        case instructions
        case appNotes = "app_notes"
        case planMemory = "plan_memory"
        case pickAutoRun = "pick_auto_run"
        case ocrLocate = "ocr_locate"
        case preferences
        case fallbackProvider = "fallback_provider"
        case openai
        case recordings
        case spendTodayUsd = "spend_today_usd"
        case spendMonthUsd = "spend_month_usd"
    }

    public init(keepAudio: Bool, logText: Bool, menusEnabled: Bool, fallbackEnabled: Bool,
                confirmCountdownMs: UInt64, showCursor: Bool? = nil, speedMode: SpeedMode? = nil,
                backgroundMode: Bool? = nil, learnEnabled: Bool? = nil, tier2Enabled: Bool? = nil,
                showMe: Bool? = nil, soundMatchEnabled: Bool? = nil, actEarly: Bool? = nil,
                micDevice: String? = nil, micMuted: Bool? = nil, handsFree: Bool? = nil,
                instructions: String? = nil, appNotes: [String: String]? = nil, planMemory: Bool? = nil,
                fallbackProvider: FallbackProvider? = nil, openai: OpenAIServer? = nil,
                pickAutoRun: Bool? = nil, ocrLocate: Bool? = nil, preferences: RememberedPreferences? = nil, recordings: UInt64? = nil,
                spendTodayUsd: Double? = nil, spendMonthUsd: Double? = nil) {
        self.showCursor = showCursor
        self.speedMode = speedMode
        self.backgroundMode = backgroundMode
        self.learnEnabled = learnEnabled
        self.tier2Enabled = tier2Enabled
        self.showMe = showMe
        self.soundMatchEnabled = soundMatchEnabled
        self.actEarly = actEarly
        self.micDevice = micDevice
        self.micMuted = micMuted
        self.handsFree = handsFree
        self.instructions = instructions
        self.appNotes = appNotes
        self.planMemory = planMemory
        self.pickAutoRun = pickAutoRun
        self.ocrLocate = ocrLocate
        self.preferences = preferences
        self.fallbackProvider = fallbackProvider
        self.openai = openai
        self.keepAudio = keepAudio
        self.logText = logText
        self.menusEnabled = menusEnabled
        self.fallbackEnabled = fallbackEnabled
        self.confirmCountdownMs = confirmCountdownMs
        self.recordings = recordings
        self.spendTodayUsd = spendTodayUsd
        self.spendMonthUsd = spendMonthUsd
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func count(_ k: CodingKeys) throws -> UInt64? {
            guard let d = try c.decodeIfPresent(Double.self, forKey: k), d.isFinite, d >= 0 else { return nil }
            return UInt64(d.rounded())
        }
        keepAudio = try c.decode(Bool.self, forKey: .keepAudio)
        logText = try c.decode(Bool.self, forKey: .logText)
        menusEnabled = try c.decode(Bool.self, forKey: .menusEnabled)
        fallbackEnabled = try c.decode(Bool.self, forKey: .fallbackEnabled)
        guard let ms = try count(.confirmCountdownMs) else {
            throw DecodingError.dataCorruptedError(
                forKey: .confirmCountdownMs, in: c, debugDescription: "not a count")
        }
        confirmCountdownMs = ms
        showCursor = try? c.decodeIfPresent(Bool.self, forKey: .showCursor)
        speedMode = (try? c.decodeIfPresent(String.self, forKey: .speedMode)).flatMap { $0.flatMap(SpeedMode.init(rawValue:)) }
        backgroundMode = try? c.decodeIfPresent(Bool.self, forKey: .backgroundMode)
        learnEnabled = try? c.decodeIfPresent(Bool.self, forKey: .learnEnabled)
        tier2Enabled = try? c.decodeIfPresent(Bool.self, forKey: .tier2Enabled)
        showMe = try? c.decodeIfPresent(Bool.self, forKey: .showMe)
        soundMatchEnabled = try? c.decodeIfPresent(Bool.self, forKey: .soundMatchEnabled)
        actEarly = try? c.decodeIfPresent(Bool.self, forKey: .actEarly)
        micDevice = try? c.decodeIfPresent(String.self, forKey: .micDevice)
        micMuted = try? c.decodeIfPresent(Bool.self, forKey: .micMuted)
        handsFree = try? c.decodeIfPresent(Bool.self, forKey: .handsFree)
        instructions = try? c.decodeIfPresent(String.self, forKey: .instructions)
        appNotes = try? c.decodeIfPresent([String: String].self, forKey: .appNotes)
        planMemory = try? c.decodeIfPresent(Bool.self, forKey: .planMemory)
        pickAutoRun = try? c.decodeIfPresent(Bool.self, forKey: .pickAutoRun)
        ocrLocate = try? c.decodeIfPresent(Bool.self, forKey: .ocrLocate)
        preferences = try? c.decodeIfPresent(RememberedPreferences.self, forKey: .preferences)
        fallbackProvider = (try? c.decodeIfPresent(String.self, forKey: .fallbackProvider))
            .flatMap { $0.flatMap(FallbackProvider.init(rawValue:)) }
        openai = try? c.decodeIfPresent(OpenAIServer.self, forKey: .openai)
        recordings = try? count(.recordings)
        spendTodayUsd = try? c.decodeIfPresent(Double.self, forKey: .spendTodayUsd)
        spendMonthUsd = try? c.decodeIfPresent(Double.self, forKey: .spendMonthUsd)
    }

    /// These settings with one change applied (what the window shows until
    /// the engine answers).
    public func applying(_ change: SettingChange) -> EngineSettings {
        var s = self
        switch change {
        case .keepAudio(let v): s.keepAudio = v
        case .logText(let v): s.logText = v
        case .menusEnabled(let v): s.menusEnabled = v
        case .fallbackEnabled(let v): s.fallbackEnabled = v
        case .confirmCountdownMs(let v): s.confirmCountdownMs = v
        case .showCursor(let v): s.showCursor = v
        case .speedMode(let v): s.speedMode = v
        case .backgroundMode(let v): s.backgroundMode = v
        case .learnEnabled(let v): s.learnEnabled = v
        case .tier2Enabled(let v): s.tier2Enabled = v
        case .showMe(let v): s.showMe = v
        case .soundMatchEnabled(let v): s.soundMatchEnabled = v
        case .actEarly(let v): s.actEarly = v
        case .micDevice(let v): s.micDevice = v
        case .micMuted(let v): s.micMuted = v
        case .handsFree(let v): s.handsFree = v
        case .instructions(let v): s.instructions = v
        case .appNote(let bundle, let text):
            var notes = s.appNotes ?? [:]
            notes[bundle] = text.isEmpty ? nil : text
            s.appNotes = notes
        case .planMemory(let v): s.planMemory = v
        case .pickAutoRun(let v): s.pickAutoRun = v
        case .ocrLocate(let v): s.ocrLocate = v
        case .fallbackProvider(let v): s.fallbackProvider = v
        case .openaiLabel(let v): s.openai?.label = v
        case .openaiBaseURL(let v): s.openai?.baseURL = v
        case .openaiModel(let v): s.openai?.model = v
        case .openaiOutput(let v): s.openai?.output = v
        case .openaiInputPrice(let v): s.openai?.inputUsdPerMtok = v
        case .openaiOutputPrice(let v): s.openai?.outputUsdPerMtok = v
        }
        return s
    }
}

/// One change for `set_setting`: the key and its typed value.
public enum SettingChange: Equatable, Sendable {
    case keepAudio(Bool)
    case logText(Bool)
    case menusEnabled(Bool)
    case fallbackEnabled(Bool)
    case confirmCountdownMs(UInt64)
    /// Reflex's yarn ball (Settings, "Show Reflex's yarn ball when it
    /// acts"): off, the engine reads no target frames at all.
    case showCursor(Bool)
    /// Settings, "Action speed": deliberate, balanced (the default) or fast.
    case speedMode(SpeedMode)
    /// Settings, "Act in the background when possible".
    case backgroundMode(Bool)
    /// Settings, "Learn new commands from what I ask".
    case learnEnabled(Bool)
    /// Settings, "Local decision model".
    case tier2Enabled(Bool)
    /// Settings, "Show me before acting".
    case showMe(Bool)
    /// Settings, "Learn the sound of my short commands".
    case soundMatchEnabled(Bool)
    /// Settings, "Start before I finish speaking".
    case actEarly(Bool)
    /// Settings, "Microphone": an input device's unique id
    /// (AVCaptureDevice.uniqueID), "" for the system default.
    case micDevice(String)
    /// The menu's and Settings' "Mute microphone".
    case micMuted(Bool)
    /// Settings, "Hands-free listening".
    case handsFree(Bool)
    /// Settings, "Custom instructions" (at most 1024 bytes).
    case instructions(String)
    /// Settings, a note for one app (empty text removes it).
    case appNote(bundleId: String, text: String)
    /// Settings, "Remember recent requests for the planner".
    case planMemory(Bool)
    /// Settings, "Run what I clearly meant without asking".
    case pickAutoRun(Bool)
    /// Settings, "Find text on screen when an element has no name".
    case ocrLocate(Bool)
    /// Settings, "Planner".
    case fallbackProvider(FallbackProvider)
    case openaiLabel(String)
    case openaiBaseURL(String)
    case openaiModel(String)
    case openaiOutput(OpenAIOutput)
    /// US dollars per million tokens; nil clears it.
    case openaiInputPrice(Double?)
    case openaiOutputPrice(Double?)

    /// The `key` on the wire.
    public var key: String {
        switch self {
        case .keepAudio: return "keep_audio"
        case .logText: return "log_text"
        case .menusEnabled: return "menus_enabled"
        case .fallbackEnabled: return "fallback_enabled"
        case .confirmCountdownMs: return "confirm_countdown_ms"
        case .showCursor: return "show_cursor"
        case .speedMode: return "speed_mode"
        case .backgroundMode: return "background_mode"
        case .learnEnabled: return "learn_enabled"
        case .tier2Enabled: return "tier2_enabled"
        case .showMe: return "show_me"
        case .soundMatchEnabled: return "sound_match_enabled"
        case .actEarly: return "act_early"
        case .micDevice: return "mic_device"
        case .micMuted: return "mic_muted"
        case .handsFree: return "hands_free"
        case .instructions: return "instructions"
        case .appNote: return "app_note"
        case .planMemory: return "plan_memory"
        case .pickAutoRun: return "pick_auto_run"
        case .ocrLocate: return "ocr_locate"
        case .fallbackProvider: return "fallback_provider"
        case .openaiLabel: return "openai_label"
        case .openaiBaseURL: return "openai_base_url"
        case .openaiModel: return "openai_model"
        case .openaiOutput: return "openai_output"
        case .openaiInputPrice: return "openai_input_usd_per_mtok"
        case .openaiOutputPrice: return "openai_output_usd_per_mtok"
        }
    }
}

/// What the user asked Reflex to remember (`settings.preferences`; the
/// engine's `prefs::Preferences`). A missing or malformed part is empty.
public struct RememberedPreferences: Decodable, Equatable, Sendable {
    /// Nickname (lowercase words) → bundle id.
    public var nicknames: [String: String]
    /// Category (`browser`, `music`, `mail`, `notes`) → bundle id.
    public var defaults: [String: String]
    /// Anything else, as said.
    public var notes: [String]

    enum CodingKeys: String, CodingKey { case nicknames, defaults, notes }

    public init(nicknames: [String: String] = [:], defaults: [String: String] = [:], notes: [String] = []) {
        self.nicknames = nicknames
        self.defaults = defaults
        self.notes = notes
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        nicknames = (try? c.decodeIfPresent([String: String].self, forKey: .nicknames)) ?? [:]
        defaults = (try? c.decodeIfPresent([String: String].self, forKey: .defaults)) ?? [:]
        notes = (try? c.decodeIfPresent([String].self, forKey: .notes)) ?? []
    }

    public var isEmpty: Bool { nicknames.isEmpty && defaults.isEmpty && notes.isEmpty }
}

/// Who plans when no routine fits (`fallback_provider`).
public enum FallbackProvider: String, CaseIterable, Equatable, Sendable {
    case none, anthropic
    case openaiCompatible = "openai_compatible"
}

/// How an OpenAI-compatible server answers (`openai_output`).
public enum OpenAIOutput: String, CaseIterable, Equatable, Sendable {
    case lines, tools
}

/// The OpenAI-compatible server in `settings` (`openai`). `local`,
/// `keyAccount` and `builtIn` are read only.
public struct OpenAIServer: Decodable, Equatable, Sendable {
    public var label: String
    public var baseURL: String
    public var model: String
    public var output: OpenAIOutput
    public var inputUsdPerMtok: Double?
    public var outputUsdPerMtok: Double?
    /// The base URL is this Mac: no key, nothing leaves.
    public var local: Bool
    /// The Keychain account its key is read from (service
    /// `OpenAIServer.keychainService`).
    public var keyAccount: String
    /// This build has the OpenAI-compatible transport.
    public var builtIn: Bool

    /// The Keychain service the engine reads planner keys from.
    public static let keychainService = "dev.reflex.tier3"
    /// Claude's key's account.
    public static let anthropicAccount = "anthropic"

    enum CodingKeys: String, CodingKey {
        case label, model, output, local
        case baseURL = "base_url"
        case inputUsdPerMtok = "input_usd_per_mtok"
        case outputUsdPerMtok = "output_usd_per_mtok"
        case keyAccount = "key_account"
        case builtIn = "built_in"
    }

    public init(label: String, baseURL: String, model: String, output: OpenAIOutput = .lines,
                inputUsdPerMtok: Double? = nil, outputUsdPerMtok: Double? = nil, local: Bool,
                keyAccount: String, builtIn: Bool = true) {
        self.label = label
        self.baseURL = baseURL
        self.model = model
        self.output = output
        self.inputUsdPerMtok = inputUsdPerMtok
        self.outputUsdPerMtok = outputUsdPerMtok
        self.local = local
        self.keyAccount = keyAccount
        self.builtIn = builtIn
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = (try? c.decodeIfPresent(String.self, forKey: .label)) ?? ""
        baseURL = (try? c.decodeIfPresent(String.self, forKey: .baseURL)) ?? ""
        model = (try? c.decodeIfPresent(String.self, forKey: .model)) ?? ""
        output = (try? c.decodeIfPresent(String.self, forKey: .output)).flatMap { $0.flatMap(OpenAIOutput.init(rawValue:)) } ?? .lines
        func price(_ k: CodingKeys) -> Double? {
            guard let v = try? c.decodeIfPresent(Double.self, forKey: k), v.isFinite, v >= 0 else { return nil }
            return v
        }
        inputUsdPerMtok = price(.inputUsdPerMtok)
        outputUsdPerMtok = price(.outputUsdPerMtok)
        local = (try? c.decodeIfPresent(Bool.self, forKey: .local)) ?? false
        keyAccount = (try? c.decodeIfPresent(String.self, forKey: .keyAccount)) ?? ""
        builtIn = (try? c.decodeIfPresent(Bool.self, forKey: .builtIn)) ?? false
    }
}

/// How fast Reflex acts (`speed_mode`, a string on the wire).
public enum SpeedMode: String, CaseIterable, Equatable, Sendable {
    case deliberate, balanced, fast
}

/// An answer from Reflex (`reply`): text for the pill, and whether the
/// engine wants it read aloud (the shell also needs its own setting on).
public struct Reply: Equatable, Sendable {
    /// The engine's id for it; nil from an engine that sends none.
    public let id: UInt64?
    public let text: String
    public let speak: Bool
    public init(id: UInt64? = nil, text: String, speak: Bool = false) {
        self.id = id
        self.text = text
        self.speak = speak
    }
}

/// Show-me mode, a menu command (`annotate_menu`): its path as text
/// ("View", "Week"), never a position: nothing points at the menu bar.
public struct MenuAnnotation: Equatable, Sendable {
    /// The menu levels, top first; never empty.
    public let path: [String]
    /// From 1, within 1...total; both set or both nil.
    public let step: Int?
    public let total: Int?
    public init(path: [String], step: Int?, total: Int?) {
        self.path = path
        self.step = step
        self.total = total
    }
}

/// Show-me mode (`annotate`): the element to point at, in the same space
/// as `pointer` (global screen points, origin at the top-left of the main
/// display, y down), a short label, and where it is in the steps (both nil
/// when the engine does not say). Nothing is pressed.
public struct Annotation: Equatable, Sendable {
    public let x: Double
    public let y: Double
    public let w: Double
    public let h: Double
    public let label: String?
    /// From 1, within 1...total; both set or both nil.
    public let step: Int?
    public let total: Int?
    public init(x: Double, y: Double, w: Double, h: Double, label: String?, step: Int?, total: Int?) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
        self.label = label
        self.step = step
        self.total = total
    }
}

/// "Draw around …" (`circle`): the element to loop yarn round, in the same
/// space as `pointer` (global screen points, origin at the top-left of the
/// main display, y down), a short label, and how long the loop stays once
/// drawn. Drawing only: nothing is pressed.
public struct CircleTarget: Equatable, Sendable {
    /// When the engine does not say how long.
    public static let defaultHoldMs: UInt64 = 4000
    /// Longer than this is taken as this (a loop never stays for good).
    public static let maxHoldMs: UInt64 = 60_000

    public let x: Double
    public let y: Double
    public let w: Double
    public let h: Double
    public let label: String?
    public let holdMs: UInt64
    public init(x: Double, y: Double, w: Double, h: Double, label: String? = nil,
                holdMs: UInt64 = CircleTarget.defaultHoldMs) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
        self.label = label
        self.holdMs = holdMs
    }
}

/// `circle_move`: the held loop's element moved; where it is now (the
/// same space as `circle`).
public struct CircleFrame: Equatable, Sendable {
    public let x: Double
    public let y: Double
    public let w: Double
    public let h: Double
    public init(x: Double, y: Double, w: Double, h: Double) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
    }
}

/// A drawn shape's kind.
public enum ShapeKind: String, Equatable, Sendable, CaseIterable {
    case box, circle, arrow, label
}

/// `shape`: something to draw over the screen and hold, in the same space
/// as `pointer` (global screen points, origin at the top-left of the main
/// display, y down). An arrow goes from the frame to (`toX`, `toY`).
/// Drawing only: nothing is pressed.
public struct ScreenShape: Equatable, Sendable {
    public static let defaultHoldMs: UInt64 = 8000
    public static let maxHoldMs: UInt64 = 60_000

    public let id: String
    public let kind: ShapeKind
    public let x: Double
    public let y: Double
    public let w: Double
    public let h: Double
    public let toX: Double?
    public let toY: Double?
    public let label: String?
    /// A step number shown in a badge (1 and up), or nil.
    public let number: Int?
    public let holdMs: UInt64

    public init(id: String, kind: ShapeKind, x: Double, y: Double, w: Double, h: Double,
                toX: Double? = nil, toY: Double? = nil, label: String? = nil, number: Int? = nil,
                holdMs: UInt64 = ScreenShape.defaultHoldMs) {
        self.id = id
        self.kind = kind
        self.x = x
        self.y = y
        self.w = w
        self.h = h
        self.toX = toX
        self.toY = toY
        self.label = label
        self.number = number
        self.holdMs = holdMs
    }
}

/// One place data can go (`destinations`): a name, its host, whether it
/// is on this Mac, and what is sent there.
public struct Destination: Equatable, Sendable, Decodable {
    public let name: String
    public let host: String
    public let local: Bool
    public let sends: [String]

    enum CodingKeys: String, CodingKey { case name, host, local, sends }

    public init(name: String, host: String, local: Bool, sends: [String]) {
        self.name = name
        self.host = host
        self.local = local
        self.sends = sends
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        host = (try? c.decodeIfPresent(String.self, forKey: .host)) ?? ""
        local = (try? c.decodeIfPresent(Bool.self, forKey: .local)) ?? false
        sends = (try? c.decodeIfPresent([String].self, forKey: .sends)) ?? []
    }
}

/// What the engine is doing at a pointer target, for the shell's own
/// drawn cursor (it never moves the real one).
public enum PointerAction: String, Codable, Equatable, Sendable {
    case press, click, type, focus
}

/// The element the engine is acting on, from a `pointer` message: its
/// frame in global screen points, origin at the top-left of the main
/// display, y down (the accessibility API's space). The shell converts it.
public struct PointerTarget: Equatable, Sendable {
    public let x: Double
    public let y: Double
    public let w: Double
    public let h: Double
    public let action: PointerAction
    /// A short name to show by the cursor ("Send"), or nil.
    public let label: String?
    public init(x: Double, y: Double, w: Double, h: Double, action: PointerAction, label: String?) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
        self.action = action
        self.label = label
    }
}

/// Voice practice, from a `practice` message: whether it runs, the phrase
/// to read now (nil when none), where it is in the list, and how the last
/// press was heard (nil before the first one).
public struct PracticeState: Equatable, Sendable {
    public let active: Bool
    public let phrase: String?
    /// The current phrase's place in the list, from 0.
    public let index: Int
    public let total: Int
    public let lastHeard: String?
    public let lastOk: Bool?
    public init(active: Bool, phrase: String?, index: Int, total: Int, lastHeard: String?, lastOk: Bool?) {
        self.active = active
        self.phrase = phrase
        self.index = index
        self.total = total
        self.lastHeard = lastHeard
        self.lastOk = lastOk
    }
}

/// The engine's first message.
public struct Hello: Equatable, Sendable {
    public let protocolVersion: UInt32
    public let version: String
    public let mode: Mode
    public let talkKey: TalkKey
    /// Nil when the engine does not send one: the shell's default applies.
    public let commandKey: CommandKey?
    public let overlay: OverlaySettings
    public let spend: String?
    public let notes: [String]
    /// Speech status at start; nil from an engine that does not send it.
    public let speech: SpeechInfo?
    /// The engine's permissions; nil from an engine that does not send them.
    public let permissions: EnginePermissions?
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
    /// The final transcript of a spoken request, or the typed line, before
    /// `intended`; `parts` as in `corrected` (may be empty). `corrected`
    /// may still follow.
    case heard(text: String, parts: [CorrectedPart])
    case intended(String)
    case ask(String)
    /// An answer to show (and maybe read aloud). From an older engine,
    /// only `text`: id nil, speak false.
    case reply(Reply)
    case step(String)
    case notice(String)
    case mode(Mode)
    case confirm(id: UInt64, description: String, reasons: [String], countdownMs: UInt64)
    case confirmClosed(id: UInt64, confirmed: Bool, reason: String)
    case spend(String)
    case error(String)
    case bye
    /// The speech status changed. The engine also sends a `notice` with
    /// the same line, for shells that do not know this message.
    case speech(SpeechInfo)
    /// The engine's permissions, in answer to `check_permissions`.
    case permissions(EnginePermissions)
    /// The engine's settings, in answer to `get_settings` or `set_setting`.
    case settings(EngineSettings)
    /// The engine acts on this element: the shell's cursor glides there.
    /// Purely visual; the engine acts through accessibility.
    case pointer(PointerTarget)
    /// Hide the shell's cursor now.
    case pointerHide
    /// Voice practice changed (started, a press was heard, skipped, ended).
    case practice(PracticeState)
    /// The Automation consent of each app the engine sends Apple Events
    /// to, in answer to `check_automation` and `request_automation`.
    case automation([AutomationTarget])
    /// Show-me mode: point at this element and stay; nothing is pressed.
    case annotate(Annotation)
    /// Show-me mode, a menu command: its path shown as text in the pill;
    /// nothing points anywhere.
    case annotateMenu(MenuAnnotation)
    /// Show-me mode is over: the yarn ball goes back.
    case annotateClear
    /// "Draw around …": the yarn ball rolls to this element and loops yarn
    /// round it, which stays `holdMs`. Drawing only.
    case circle(CircleTarget)
    /// The element the loop is held round moved: the loop moves with it,
    /// not drawn again. Ignored when no loop shows.
    case circleMove(CircleFrame)
    /// The loop goes now (it fades and the ball goes back).
    case circleClear
    /// A shape to draw and hold (several may show at once). Drawing only.
    case shape(ScreenShape)
    /// A shape's element moved (`shape_move`).
    case shapeMove(id: String, frame: CircleFrame)
    /// `shape_clear`: this shape, or every shape when nil.
    case shapeClear(id: String?)
    /// Hands-free listening is on (or off) now.
    case listening(Bool)
    /// Where data can go (Settings' read-only list).
    case destinations([Destination])
    /// A type this shell does not know (a newer engine). Ignored.
    case unknown(String)
}

/// One app's Automation consent, read by the engine without a prompt.
public enum AutomationState: String, Equatable, Sendable, Decodable {
    case granted, denied
    case notAsked = "not_asked"
    /// The system does not say (the app is not running, or no probe).
    case unknown

    public init(from decoder: Decoder) throws {
        // A state a newer engine adds reads as unknown, never an error.
        let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
        self = AutomationState(rawValue: raw) ?? .unknown
    }
}

/// An app Reflex sends Apple Events to (System Events, Finder).
public struct AutomationTarget: Equatable, Sendable, Decodable {
    /// What `request_automation` takes.
    public let bundleId: String
    /// For the row ("System Events").
    public let name: String
    public let state: AutomationState

    public init(bundleId: String, name: String, state: AutomationState) {
        self.bundleId = bundleId
        self.name = name
        self.state = state
    }

    enum CodingKeys: String, CodingKey {
        case bundleId = "bundle_id"
        case name, state
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bundleId = try c.decode(String.self, forKey: .bundleId)
        name = (try? c.decode(String.self, forKey: .name)) ?? bundleId
        state = (try? c.decode(AutomationState.self, forKey: .state)) ?? .unknown
    }
}

/// Why a line could not be decoded.
public enum DecodeError: Error, Equatable {
    case notJSON
    case missing(type: String, field: String)
}

/// An optional field that must not sink the whole line when it is
/// malformed: it decodes to nil instead (the shell then uses its default).
private struct Lenient<T: Decodable>: Decodable {
    let value: T?
    init(from decoder: Decoder) throws {
        value = try? T(from: decoder)
    }
}

/// An id that may come as a string or a whole number.
private struct FlexibleID: Decodable {
    let text: String?
    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if let s = try? c.decode(String.self) {
            text = s.isEmpty ? nil : s
        } else if let n = try? c.decode(UInt64.self) {
            text = String(n)
        } else {
            text = nil
        }
    }
}

/// The fields only `shape` messages have.
private struct ShapeRaw: Decodable {
    var id: FlexibleID?
    var kind: String?
    var toX: Lenient<Double>?
    var toY: Lenient<Double>?
    var number: Lenient<Int>?
    enum CodingKeys: String, CodingKey {
        case id, kind, number
        case toX = "to_x"
        case toY = "to_y"
    }
}

private struct Raw: Decodable {
    let type: String
    let protocolVersion: UInt32?
    let version: String?
    let mode: Mode?
    let talkKey: TalkKey?
    let commandKey: Lenient<CommandKey>?
    let overlay: OverlaySettings?
    let spend: String?
    let notes: [String]?
    let speech: Lenient<SpeechInfo>?
    let permissions: Lenient<EnginePermissions>?
    let routesDir: String?
    let logFile: String?
    /// Lenient: a `speech` line's state is a speech state, not an engine one.
    let state: Lenient<EngineState>?
    let line: String?
    let ms: UInt64?
    let dryRun: Bool?
    let reason: String?
    let text: String?
    /// Lenient: a shape's id may be a string.
    let id: Lenient<UInt64>?
    let description: String?
    let reasons: [String]?
    let countdownMs: UInt64?
    let confirmed: Bool?
    let message: String?
    let parts: [CorrectedPart]?
    let path: [String]?
    let settings: Lenient<EngineSettings>?
    let x: Double?
    let y: Double?
    let w: Double?
    let h: Double?
    /// Lenient: an action this shell does not know is a missing field.
    let action: Lenient<PointerAction>?
    let label: String?
    let active: Bool?
    let phrase: String?
    let index: Int?
    /// Lenient: a total that is not a whole number reads as absent.
    let total: Lenient<Int>?
    let lastHeard: String?
    let lastOk: Bool?
    /// Lenient: a reply's `speak` that is not a boolean reads as false.
    let speak: Lenient<Bool>?
    /// Lenient: a step that is not a whole number reads as absent.
    let step: Lenient<Int>?
    /// Lenient per target: a malformed one is left out.
    let targets: [Lenient<AutomationTarget>]?
    /// Lenient: a hold that is not a whole number of ms reads as absent.
    let holdMs: Lenient<Double>?

    enum CodingKeys: String, CodingKey {
        case type, version, mode, overlay, spend, notes, speech, permissions, settings, state, line, ms, reason, text, id
        case x, y, w, h, action, label
        case holdMs = "hold_ms"
        case active, phrase, index, total, targets, speak, step
        case lastHeard = "last_heard"
        case lastOk = "last_ok"
        case description, reasons, confirmed, message, parts, path
        case protocolVersion = "protocol"
        case talkKey = "talk_key"
        case commandKey = "command_key"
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
                commandKey: raw.commandKey?.value,
                overlay: try need(raw.overlay, "overlay"),
                spend: raw.spend,
                notes: raw.notes ?? [],
                speech: raw.speech?.value,
                permissions: raw.permissions?.value,
                routesDir: raw.routesDir,
                logFile: raw.logFile))
        case "status":
            return .status(
                state: try need(raw.state?.value, "state"), line: try need(raw.line, "line"),
                ms: raw.ms, dryRun: raw.dryRun ?? false, reason: raw.reason)
        case "partial": return .partial(try need(raw.text, "text"))
        case "corrected":
            return .corrected(text: try need(raw.text, "text"), parts: try need(raw.parts, "parts"))
        case "heard": return .heard(text: try need(raw.text, "text"), parts: raw.parts ?? [])
        case "intended": return .intended(try need(raw.text, "text"))
        case "ask": return .ask(try need(raw.text, "text"))
        case "reply":
            return .reply(Reply(id: raw.id?.value, text: try need(raw.text, "text"), speak: raw.speak?.value ?? false))
        case "step": return .step(try need(raw.text, "text"))
        case "notice": return .notice(try need(raw.text, "text"))
        case "mode": return .mode(try need(raw.mode, "mode"))
        case "confirm":
            return .confirm(
                id: try need(raw.id?.value, "id"), description: try need(raw.description, "description"),
                reasons: raw.reasons ?? [], countdownMs: try need(raw.countdownMs, "countdown_ms"))
        case "confirm_closed":
            return .confirmClosed(
                id: try need(raw.id?.value, "id"), confirmed: try need(raw.confirmed, "confirmed"),
                reason: raw.reason ?? "")
        case "spend": return .spend(try need(raw.line, "line"))
        case "error": return .error(try need(raw.message, "message"))
        case "bye": return .bye
        case "permissions":
            return .permissions(try need(raw.permissions?.value, "permissions"))
        case "settings":
            return .settings(try need(raw.settings?.value, "settings"))
        case "pointer":
            func finite(_ v: Double?, _ field: String) throws -> Double {
                guard let v, v.isFinite else { throw DecodeError.missing(type: raw.type, field: field) }
                return v
            }
            let w = try finite(raw.w, "w"), h = try finite(raw.h, "h")
            guard w >= 0 else { throw DecodeError.missing(type: raw.type, field: "w") }
            guard h >= 0 else { throw DecodeError.missing(type: raw.type, field: "h") }
            return .pointer(PointerTarget(
                x: try finite(raw.x, "x"), y: try finite(raw.y, "y"), w: w, h: h,
                action: try need(raw.action?.value, "action"), label: raw.label))
        case "pointer_hide": return .pointerHide
        case "annotate":
            func finite(_ v: Double?, _ field: String) throws -> Double {
                guard let v, v.isFinite else { throw DecodeError.missing(type: raw.type, field: field) }
                return v
            }
            let w = try finite(raw.w, "w"), h = try finite(raw.h, "h")
            guard w >= 0 else { throw DecodeError.missing(type: raw.type, field: "w") }
            guard h >= 0 else { throw DecodeError.missing(type: raw.type, field: "h") }
            // A step count that does not add up is left out, not an error.
            var step = raw.step?.value, total = raw.total?.value
            if let t = total, t < 1 { total = nil }
            if let s = step, s < 1 || total.map({ s > $0 }) != false { step = nil }
            if step == nil { total = nil }
            return .annotate(Annotation(x: try finite(raw.x, "x"), y: try finite(raw.y, "y"), w: w, h: h,
                                        label: raw.label, step: step, total: total))
        case "annotate_menu":
            let path = try need(raw.path, "path")
                .map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
            guard !path.isEmpty else { throw DecodeError.missing(type: raw.type, field: "path") }
            var step = raw.step?.value, total = raw.total?.value
            if let t = total, t < 1 { total = nil }
            if let s = step, s < 1 || total.map({ s > $0 }) != false { step = nil }
            if step == nil { total = nil }
            return .annotateMenu(MenuAnnotation(path: path, step: step, total: total))
        case "annotate_clear": return .annotateClear
        case "circle":
            func finite(_ v: Double?, _ field: String) throws -> Double {
                guard let v, v.isFinite else { throw DecodeError.missing(type: raw.type, field: field) }
                return v
            }
            let w = try finite(raw.w, "w"), h = try finite(raw.h, "h")
            guard w >= 0 else { throw DecodeError.missing(type: raw.type, field: "w") }
            guard h >= 0 else { throw DecodeError.missing(type: raw.type, field: "h") }
            // A missing, malformed or negative hold is the default; a huge
            // one is capped.
            var hold = CircleTarget.defaultHoldMs
            if let v = raw.holdMs?.value, v.isFinite, v >= 0 {
                hold = v >= Double(CircleTarget.maxHoldMs) ? CircleTarget.maxHoldMs : UInt64(v.rounded())
            }
            let label = raw.label?.trimmingCharacters(in: .whitespacesAndNewlines)
            return .circle(CircleTarget(x: try finite(raw.x, "x"), y: try finite(raw.y, "y"), w: w, h: h,
                                        label: label?.isEmpty == false ? label : nil, holdMs: hold))
        case "circle_move":
            func finite(_ v: Double?, _ field: String) throws -> Double {
                guard let v, v.isFinite else { throw DecodeError.missing(type: raw.type, field: field) }
                return v
            }
            let w = try finite(raw.w, "w"), h = try finite(raw.h, "h")
            guard w >= 0 else { throw DecodeError.missing(type: raw.type, field: "w") }
            guard h >= 0 else { throw DecodeError.missing(type: raw.type, field: "h") }
            return .circleMove(CircleFrame(x: try finite(raw.x, "x"), y: try finite(raw.y, "y"), w: w, h: h))
        case "circle_clear": return .circleClear
        case "shape", "shape_move", "shape_clear":
            let extra = (try? JSONDecoder().decode(ShapeRaw.self, from: Data(line.utf8))) ?? ShapeRaw()
            if raw.type == "shape_clear" { return .shapeClear(id: extra.id?.text) }
            let id = try need(extra.id?.text, "id")
            func finite(_ v: Double?, _ field: String) throws -> Double {
                guard let v, v.isFinite else { throw DecodeError.missing(type: raw.type, field: field) }
                return v
            }
            let w = try finite(raw.w, "w"), h = try finite(raw.h, "h")
            guard w >= 0 else { throw DecodeError.missing(type: raw.type, field: "w") }
            guard h >= 0 else { throw DecodeError.missing(type: raw.type, field: "h") }
            let x = try finite(raw.x, "x"), y = try finite(raw.y, "y")
            if raw.type == "shape_move" { return .shapeMove(id: id, frame: CircleFrame(x: x, y: y, w: w, h: h)) }
            guard let kind = extra.kind.flatMap(ShapeKind.init(rawValue:)) else {
                throw DecodeError.missing(type: raw.type, field: "kind")
            }
            var toX: Double?, toY: Double?
            if kind == .arrow {
                toX = try finite(extra.toX?.value, "to_x")
                toY = try finite(extra.toY?.value, "to_y")
            }
            let label = raw.label?.trimmingCharacters(in: .whitespacesAndNewlines)
            let text = label?.isEmpty == false ? label : nil
            if kind == .label, text == nil { throw DecodeError.missing(type: raw.type, field: "label") }
            var hold = ScreenShape.defaultHoldMs
            if let v = raw.holdMs?.value, v.isFinite, v >= 0 {
                hold = v >= Double(ScreenShape.maxHoldMs) ? ScreenShape.maxHoldMs : UInt64(v.rounded())
            }
            let number = extra.number?.value.flatMap { $0 >= 1 ? $0 : nil }
            return .shape(ScreenShape(id: id, kind: kind, x: x, y: y, w: w, h: h, toX: toX, toY: toY, label: text,
                                number: number, holdMs: hold))
        case "listening":
            struct On: Decodable { let on: Bool }
            let on = try? JSONDecoder().decode(On.self, from: Data(line.utf8))
            return .listening(try need(on?.on, "on"))
        case "destinations":
            struct Items: Decodable { let items: [Lenient<Destination>] }
            let items = try? JSONDecoder().decode(Items.self, from: Data(line.utf8))
            // A malformed item is left out; the rest still show.
            return .destinations(try need(items?.items, "items").compactMap(\.value))
        case "automation":
            // A malformed target is left out; the rest still show.
            return .automation(try need(raw.targets, "targets").compactMap(\.value))
        case "practice":
            let total = max(raw.total?.value ?? 0, 0)
            return .practice(PracticeState(
                active: try need(raw.active, "active"), phrase: raw.phrase,
                index: min(max(raw.index ?? 0, 0), total), total: total,
                lastHeard: raw.lastHeard, lastOk: raw.lastOk))
        case "speech":
            // Decoded from the same fields as the hello's speech object.
            let info = try? JSONDecoder().decode(SpeechInfo.self, from: Data(line.utf8))
            return .speech(try need(info, "state"))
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
    /// The prompt is on screen; `fully` only when no text is cut. The
    /// engine takes a spoken yes only after this said `fully`.
    case confirmShown(id: UInt64, fully: Bool)
    case cancel
    case setMode(Mode)
    case reload
    /// "Undo that": revert the last correction.
    case undo
    /// The user edited the last transcript into this text.
    case edit(String)
    case spend
    /// Ask the engine to re-check its permissions (only to an engine whose
    /// hello carried `permissions`).
    case checkPermissions
    /// Ask for the engine's settings; it answers with `settings`.
    case getSettings
    /// Change one setting; the engine answers with all of `settings`.
    case setSetting(SettingChange)
    /// The user brought this app to the front (so the engine knows the
    /// app before the current one). Only the bundle id and process id;
    /// build it with `appActivation`, which skips what is not sent.
    case appActivated(bundleId: String, pid: Int32)
    /// Voice practice: start it, skip the current phrase, stop it.
    case practiceStart
    /// Voice practice over the short spoken commands ("back", "undo"),
    /// five times each (`practice_start` with `set: short_commands`).
    case practiceShortCommands
    case practiceSkip
    case practiceStop
    /// Read every Automation target's consent; answered with `automation`.
    /// Never prompts.
    case checkAutomation
    /// Show the system's Automation prompt for one target (only on the
    /// user's click); answered with `automation`.
    case requestAutomation(bundleId: String)
    /// Reflex starts (true) or stops (false) reading a reply aloud: the
    /// engine keeps the microphone closed in between.
    case speaking(on: Bool)
    /// History, "Replay as dry run": run a past request again, dry, by its
    /// request id (`replay` with `id` as a string).
    case replay(requestId: String)
    /// The user closed the drawings (shapes, a loop) with their X.
    case drawingsClosed
    case quit

    /// The `app_activated` message for an activation, or nil when it is
    /// not sent: no bundle id, an empty one, or Reflex itself (by process
    /// id or by bundle id).
    public static func appActivation(bundleId: String?, pid: Int32,
                                     ownPid: Int32, ownBundleId: String?) -> ShellMessage? {
        guard let bundleId, !bundleId.isEmpty, pid != ownPid else { return nil }
        if let ownBundleId, !ownBundleId.isEmpty, bundleId == ownBundleId { return nil }
        return .appActivated(bundleId: bundleId, pid: pid)
    }

    /// An engine error that refuses `app_activated` (an older engine):
    /// the shell ignores it and stops forwarding activations.
    public static func isAppActivatedError(_ message: String) -> Bool {
        message.contains("app_activated")
    }

    /// An engine error refusing `check_automation` or `request_automation`
    /// (an older engine, or one that cannot ask on this Mac yet): the row
    /// stays neutral, not an error. A request refused for lack of consent
    /// is not this: it shows on the pill.
    public static func isAutomationError(_ message: String) -> Bool {
        message.contains("check_automation") || message.contains("request_automation")
    }

    /// An engine error that refuses `replay` (an older engine): History
    /// says so; not a request error.
    public static func isReplayError(_ message: String) -> Bool {
        message.contains("`replay`")
    }

    /// An engine error that refuses voice practice (an older engine).
    public static func isPracticeError(_ message: String) -> Bool {
        message.contains("practice_start") || message.contains("practice_skip") || message.contains("practice_stop")
    }

    /// A setting's value: a JSON boolean or number.
    private enum Value: Encodable {
        case bool(Bool)
        case number(UInt64)
        case decimal(Double)
        case string(String)
        case object([String: String])
        case null
        func encode(to encoder: Encoder) throws {
            var c = encoder.singleValueContainer()
            switch self {
            case .bool(let b): try c.encode(b)
            case .number(let n): try c.encode(n)
            case .decimal(let d): try c.encode(d)
            case .string(let s): try c.encode(s)
            case .object(let o): try c.encode(o)
            case .null: try c.encodeNil()
            }
        }
    }

    private struct Wire: Encodable {
        let type: String
        var text: String? = nil
        var id: UInt64? = nil
        var yes: Bool? = nil
        var fully: Bool? = nil
        var mode: Mode? = nil
        var protocolVersion: UInt32? = nil
        var key: String? = nil
        var value: Value? = nil
        var bundleId: String? = nil
        var pid: Int32? = nil
        var on: Bool? = nil
        var set: String? = nil
        enum CodingKeys: String, CodingKey {
            case type, text, id, yes, fully, mode, key, value, pid, on, set
            case protocolVersion = "protocol"
            case bundleId = "bundle_id"
        }
    }

    /// `replay`: its `id` is the request log's id, a string (the other
    /// messages' `id` is a number).
    private struct ReplayWire: Encodable {
        let type = "replay"
        let id: String
    }

    /// One line for the engine, without the newline.
    public func encoded() -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        if case .replay(let rid) = self, let data = try? enc.encode(ReplayWire(id: rid)) {
            return String(decoding: data, as: UTF8.self)
        }
        let w: Wire
        switch self {
        case .hello: w = Wire(type: "hello", protocolVersion: supportedProtocol)
        case .typed(let t): w = Wire(type: "typed", text: t)
        case .talkDown: w = Wire(type: "talk_down")
        case .talkUp: w = Wire(type: "talk_up")
        case .talkCancel: w = Wire(type: "talk_cancel")
        case .confirm(let id, let yes): w = Wire(type: "confirm", id: id, yes: yes)
        case .confirmShown(let id, let fully): w = Wire(type: "confirm_shown", id: id, fully: fully)
        case .cancel: w = Wire(type: "cancel")
        case .setMode(let m): w = Wire(type: "set_mode", mode: m)
        case .reload: w = Wire(type: "reload")
        case .undo: w = Wire(type: "undo")
        case .edit(let t): w = Wire(type: "edit", text: t)
        case .spend: w = Wire(type: "spend")
        case .checkPermissions: w = Wire(type: "check_permissions")
        case .getSettings: w = Wire(type: "get_settings")
        case .setSetting(let c):
            let v: Value
            switch c {
            case .keepAudio(let b), .logText(let b), .menusEnabled(let b), .fallbackEnabled(let b), .showCursor(let b),
                 .backgroundMode(let b), .learnEnabled(let b), .tier2Enabled(let b), .showMe(let b),
                 .soundMatchEnabled(let b), .actEarly(let b), .micMuted(let b), .handsFree(let b):
                v = .bool(b)
            case .confirmCountdownMs(let n): v = .number(n)
            case .speedMode(let m): v = .string(m.rawValue)
            case .micDevice(let id): v = .string(id)
            case .instructions(let t), .openaiLabel(let t), .openaiBaseURL(let t), .openaiModel(let t): v = .string(t)
            case .appNote(let b, let t): v = .object(["bundle_id": b, "text": t])
            case .planMemory(let b), .pickAutoRun(let b), .ocrLocate(let b): v = .bool(b)
            case .fallbackProvider(let p): v = .string(p.rawValue)
            case .openaiOutput(let o): v = .string(o.rawValue)
            case .openaiInputPrice(let d), .openaiOutputPrice(let d): v = d.map { .decimal($0) } ?? .null
            }
            w = Wire(type: "set_setting", key: c.key, value: v)
        case .appActivated(let b, let pid): w = Wire(type: "app_activated", bundleId: b, pid: pid)
        case .practiceStart: w = Wire(type: "practice_start")
        case .practiceShortCommands: w = Wire(type: "practice_start", set: "short_commands")
        case .practiceSkip: w = Wire(type: "practice_skip")
        case .practiceStop: w = Wire(type: "practice_stop")
        case .checkAutomation: w = Wire(type: "check_automation")
        case .requestAutomation(let b): w = Wire(type: "request_automation", bundleId: b)
        case .speaking(let on): w = Wire(type: "speaking", on: on)
        // Encoded above (cannot fail); never reached.
        case .replay: w = Wire(type: "replay")
        case .drawingsClosed: w = Wire(type: "drawings_closed")
        case .quit: w = Wire(type: "quit")
        }
        // Encoding a struct of strings, numbers and booleans cannot fail.
        let data = (try? enc.encode(w)) ?? Data("{\"type\":\"quit\"}".utf8)
        return String(decoding: data, as: UTF8.self)
    }
}
