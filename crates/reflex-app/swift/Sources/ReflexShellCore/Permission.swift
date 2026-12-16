// The macOS permissions Reflex uses, how the shell explains them, and the
// onboarding's state. Wording and decisions about what to show only; the
// checks, prompts and settings links are system calls behind
// PermissionSystem (the real one is in ReflexShell, tests use a fake).
//
// Only what the code really uses is listed:
// - Accessibility: the engine reads the app in front (AX) and posts input.
// - Input Monitoring: the engine's Esc-Esc stop key (an event tap).
// - Microphone: the speech helper, only while the talk key is held.
// Nothing in the shell or the engine captures the screen, sends Apple
// Events, or reads contacts or calendars, so none of those is asked for.
//
// All are granted to Reflex.app: the engine (`reflex serve`) and the speech
// helper are plain child processes, and macOS attributes their permission
// checks to the app that launched them.

public enum Permission: String, Equatable, Sendable, CaseIterable {
    case accessibility
    case inputMonitoring
    case microphone

    /// How much Reflex needs it.
    public enum Need: Equatable, Sendable {
        /// Reflex cannot read or act on apps without it.
        case required
        /// Real input is refused without it; dry run works.
        case requiredForRealInput
        /// Typing works without it.
        case optional
    }

    public var need: Need {
        switch self {
        case .accessibility: return .required
        case .inputMonitoring: return .requiredForRealInput
        case .microphone: return .optional
        }
    }

    public var name: String {
        switch self {
        case .accessibility: return "Accessibility"
        case .inputMonitoring: return "Input Monitoring"
        case .microphone: return "Microphone"
        }
    }

    /// What it is for, in one plain sentence.
    public var purpose: String {
        switch self {
        case .accessibility: return "Lets Reflex read and act on apps."
        case .inputMonitoring: return "The Esc-Esc stop key; real input is refused without it."
        case .microphone: return "Push-to-talk speech, processed on this Mac. Optional: typing works without it."
        }
    }

    public var needLabel: String {
        switch need {
        case .required: return "Required"
        case .requiredForRealInput: return "Required for Real input"
        case .optional: return "Optional"
        }
    }

    /// The System Settings pane.
    public var settingsURL: String {
        let pane: String
        switch self {
        case .accessibility: pane = "Privacy_Accessibility"
        case .inputMonitoring: pane = "Privacy_ListenEvent"
        case .microphone: pane = "Privacy_Microphone"
        }
        return "x-apple.systempreferences:com.apple.preference.security?\(pane)"
    }

    /// What to tell the user, in the pill or overlay, when it is missing.
    public var message: String {
        switch self {
        case .inputMonitoring:
            return "Real input needs Input Monitoring (for the Esc-Esc stop key). Allow Reflex in "
                + "System Settings > Privacy & Security > Input Monitoring (Permissions… in the Reflex menu), "
                + "then quit and reopen Reflex."
        case .accessibility:
            return "Reflex needs Accessibility to read and act on apps. Allow Reflex in "
                + "System Settings > Privacy & Security > Accessibility (Permissions… in the Reflex menu), "
                + "then quit and reopen Reflex."
        case .microphone:
            return "Speech needs the Microphone. Allow Reflex in Permissions… in the Reflex menu. Typing works without it."
        }
    }

    /// The short line for the menu.
    public var menuLine: String { "⚠︎ \(name) not granted. Permissions…" }

    /// The permission a failed request's reason points at, from the
    /// engine's own error texts (reflex-types `ExecError::NoKillSwitch`,
    /// `AxError::NotTrusted`). Nil for every other failure.
    public static func missing(inFailure reason: String?) -> Permission? {
        guard let r = reason?.lowercased() else { return nil }
        if r.contains("stop key cannot be monitored") { return .inputMonitoring }
        if r.contains("accessibility permission is not granted") { return .accessibility }
        return nil
    }
}

/// A permission's state as the system reports it.
public enum PermissionState: Equatable, Sendable {
    case granted
    /// Not granted; the system may still show its prompt.
    case notGranted
    /// Refused; the system will not prompt again (only the microphone
    /// reports this; for the others it cannot be told apart).
    case denied

    public var label: String {
        switch self {
        case .granted: return "Granted"
        case .notGranted: return "Not granted"
        case .denied: return "Not granted (turned off in System Settings)"
        }
    }
}

/// The system calls, behind a protocol so tests use a fake.
public protocol PermissionSystem: AnyObject {
    func state(_ p: Permission) -> PermissionState
    /// Shows the system's prompt (it may show nothing if it was shown before).
    func prompt(_ p: Permission)
    func openSettings(_ p: Permission)
}

/// What a row's button does.
public enum PermissionAction: Equatable, Sendable {
    case prompt
    case openSettings
    /// Granted, but the engine only sees it after Reflex is reopened.
    case relaunch
    case none
}

/// The onboarding's state: the rows, what each button does, whether to
/// show the window at launch, whether to advise a relaunch, and what blocks
/// Real input. It never switches the mode.
public final class PermissionCenter {
    public let system: PermissionSystem
    public let rows: [Permission] = [.accessibility, .inputMonitoring, .microphone]
    public private(set) var states: [Permission: PermissionState] = [:]
    /// The states when Reflex started: a grant after that only takes effect
    /// for the engine after a relaunch.
    public let atLaunch: [Permission: PermissionState]
    /// Prompts already shown, so a second press opens System Settings.
    /// The caller persists it (permission names only).
    public private(set) var prompted: Set<Permission>

    /// The engine's own view (`reflex serve` checks in its own process),
    /// when it reports one: Accessibility and Input Monitoring only. Nil
    /// until the engine says.
    public private(set) var engine: [Permission: Bool]?

    public init(system: PermissionSystem, prompted: Set<Permission> = []) {
        self.system = system
        self.prompted = prompted
        var s: [Permission: PermissionState] = [:]
        for p in rows { s[p] = system.state(p) }
        states = s
        atLaunch = s
    }

    public func state(_ p: Permission) -> PermissionState { states[p] ?? .notGranted }

    /// The engine reported its permissions (nil: it does not report them).
    public func setEngine(accessibility: Bool, inputMonitoring: Bool) {
        engine = [.accessibility: accessibility, .inputMonitoring: inputMonitoring]
    }

    /// Granted for Reflex but the engine says not: the engine needs a
    /// relaunch to see it.
    public func needsRestart(_ p: Permission) -> Bool {
        state(p) == .granted && engine?[p] == false
    }

    /// Granted as far as anyone can tell: Reflex (the shell) has it, and
    /// the engine does not say otherwise.
    public func effective(_ p: Permission) -> Bool {
        state(p) == .granted && engine?[p] != false
    }

    /// The row's state line: the shell's, and the engine's when known.
    public func stateLine(_ p: Permission) -> String {
        if needsRestart(p) { return "Granted, restart needed (the engine does not have it yet)" }
        let shell = state(p).label
        guard let e = engine?[p] else { return shell }
        return state(p) == .granted && e ? "Granted (Reflex and engine)" : "\(shell) (engine: \(e ? "granted" : "not granted"))"
    }

    /// Re-reads every state. True when something changed.
    @discardableResult
    public func refresh() -> Bool {
        var changed = false
        for p in rows {
            let s = system.state(p)
            if states[p] != s { changed = true }
            states[p] = s
        }
        return changed
    }

    /// The button: the system prompt the first time, System Settings when
    /// the system will not prompt again, nothing once granted.
    public func action(_ p: Permission) -> PermissionAction {
        switch state(p) {
        case .granted: return needsRestart(p) ? .relaunch : .none
        case .denied: return .openSettings
        case .notGranted: return prompted.contains(p) ? .openSettings : .prompt
        }
    }

    public func buttonTitle(_ p: Permission) -> String {
        switch action(p) {
        case .none: return "Granted"
        case .relaunch: return "Quit and reopen"
        case .prompt: return "Allow…"
        case .openSettings: return "Open System Settings"
        }
    }

    /// Presses a row's button. Returns what was done.
    @discardableResult
    public func press(_ p: Permission) -> PermissionAction {
        let a = action(p)
        switch a {
        case .prompt:
            prompted.insert(p)
            system.prompt(p)
        case .openSettings:
            system.openSettings(p)
        case .none, .relaunch:
            break
        }
        return a
    }

    private var required: [Permission] { rows.filter { $0.need != .optional } }

    public var allRequiredGranted: Bool { required.allSatisfy { state($0) == .granted } }

    /// Shown at launch whenever a required permission is missing.
    public var showAtLaunch: Bool { !allRequiredGranted }

    /// All required ones are granted now, and one of them was not when
    /// Reflex started: the engine only sees it after a relaunch.
    public var relaunchAdvised: Bool {
        if required.contains(where: needsRestart) { return true }
        return allRequiredGranted && required.contains { atLaunch[$0] != .granted }
    }

    /// What keeps Real input off: Accessibility first, then Input
    /// Monitoring. Nil when both are granted.
    public var realInputBlocker: Permission? {
        [.accessibility, .inputMonitoring].first { !effective($0) }
    }

    /// Shown for a request while Accessibility is missing, pointing at the
    /// onboarding instead of an engine error.
    public var requestGuidance: String? {
        effective(.accessibility) ? nil : Permission.accessibility.message
    }

    /// The menu's warning line, or nil.
    public var menuLine: String? {
        required.first { !effective($0) }?.menuLine
    }
}
