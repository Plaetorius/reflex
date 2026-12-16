// The order rules the panel keeps while it applies an effect list, without
// AppKit.
//
// An effect list (CommandFieldModel's or ConfirmPrompt's) is applied as one
// unit: ordering the panel out can make AppKit call back into the panel
// (it resigns key, which applies another list), and nothing may order the
// panel front again between `resignKey` and `send`. So the pill's presence
// (PillPresence: a hidden pill coming back for a request) is synced once,
// after the outermost list is done, never in the middle of one.
//
// When a message may be delivered: typed text and a Yes only once the panel
// is out and not key (so input the engine then delivers cannot land in the
// field, and a Yes is only given from a closed prompt). A No is always
// delivered: declining sends no input to any app, and dropping it would
// leave the engine waiting on a prompt the user already answered.

import ReflexProtocol

public struct EffectBatch: Equatable, Sendable {
    public private(set) var depth = 0
    /// A presence sync was asked for while a list was being applied.
    public private(set) var syncPending = false

    public init() {}

    /// A list starts being applied (possibly inside another).
    public mutating func begin() { depth += 1 }

    /// The presence wants syncing. True: sync now (no list is being
    /// applied); false: it runs once the outermost list ends.
    public mutating func requestSync() -> Bool {
        if depth > 0 {
            syncPending = true
            return false
        }
        return true
    }

    /// A list ends. True when it was the outermost one: sync the presence
    /// once now.
    public mutating func end() -> Bool {
        depth = max(0, depth - 1)
        guard depth == 0 else { return false }
        syncPending = false
        return true
    }

    public var applying: Bool { depth > 0 }
}

public enum SendRule {
    /// Whether `m` may go to the engine with the panel in this state.
    public static func mayDeliver(_ m: ShellMessage, panelVisible: Bool, panelKey: Bool) -> Bool {
        if case .confirm(_, false) = m { return true }
        return !panelVisible && !panelKey
    }
}
