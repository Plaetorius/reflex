// The Automation row (onboarding's permission step and Settings ›
// Permissions), without AppKit: which targets to list, what each one's
// state says and which button it gets. Automation is optional: it never
// blocks onboarding. The engine reads the states (`check_automation`,
// never prompting) and shows the system prompt for one target
// (`request_automation`, only on the user's click).

import Foundation
import ReflexProtocol

public enum AutomationRow {
    public static let title = "Automation"
    /// The row's one line of help.
    public static let help = "Needed only for dark mode, empty trash, log out, restart and shut down."
    /// Where a refused target is turned back on.
    public static let settingsURL = "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"

    /// The targets before the engine says (it sends the same two).
    public static let defaultTargets = [
        AutomationTarget(bundleId: "com.apple.systemevents", name: "System Events", state: .unknown),
        AutomationTarget(bundleId: "com.apple.finder", name: "Finder", state: .unknown),
    ]

    /// What to list: the engine's answer, or the default two (unknown)
    /// until it answers.
    public static func targets(_ answer: [AutomationTarget]?) -> [AutomationTarget] {
        guard let answer, !answer.isEmpty else { return defaultTargets }
        return answer
    }

    /// A target's button.
    public enum Action: Equatable, Sendable {
        /// Granted: no button, a check.
        case none
        /// Show the system prompt (`request_automation`).
        case allow
        /// Refused: only System Settings can turn it back on.
        case openSettings
    }

    /// `canAsk` false: the engine said it cannot show the prompt here, so
    /// System Settings is the only way.
    public static func action(_ s: AutomationState, canAsk: Bool = true) -> Action {
        switch s {
        case .granted: return .none
        case .denied: return .openSettings
        // Unknown is neutral: the prompt may still be shown.
        case .notAsked, .unknown: return canAsk ? .allow : .openSettings
        }
    }

    /// The state in words (neutral for unknown: never an error).
    public static func label(_ s: AutomationState) -> String {
        switch s {
        case .granted: return "Allowed"
        case .denied: return "Refused"
        case .notAsked: return "Not asked yet"
        case .unknown: return "Not checked yet"
        }
    }

    /// The line shown when the engine refused to ask (an older engine, or
    /// no prompt on this Mac yet).
    public static let cannotAsk = "Reflex cannot show the prompt here yet: allow it in System Settings › Privacy & Security › Automation."

    /// Whether onboarding may go on: always (it is optional).
    public static func blocksOnboarding(_ targets: [AutomationTarget]) -> Bool { false }
}
