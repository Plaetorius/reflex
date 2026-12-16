// The command field's state, without AppKit. The panel (ReflexShell's
// TypePanel) asks this model what to do and performs the effects in the
// order given. The model holds no request logic: it never looks at what was
// typed beyond trimming it, and the only message it produces is the one the
// user submitted.
//
// The order that must hold on submit: the panel is closed, then it is no
// longer the key window, then the line is sent. So input the engine
// delivers afterwards can never land in the command field.

import CoreGraphics
import Foundation
import ReflexProtocol

/// What the field is for: a new request, or correcting the last transcript.
public enum CommandPurpose: Equatable, Sendable {
    case request
    case editTranscript
}

/// One thing the panel must do, in order.
public enum CommandEffect: Equatable, Sendable {
    /// Place the panel, order it front as the key window (never activating
    /// Reflex), put `prefill` in the field and focus it.
    case open(prefill: String, purpose: CommandPurpose)
    /// Replace the field's text (history recall).
    case setText(String)
    /// Show that the engine is not running, with a Restart button.
    case showEngineDown
    case hideEngineDown
    /// Take the text out of the field and order the panel out.
    case close
    /// Make sure the panel is no longer the key window.
    case resignKey
    /// Send this to the engine. Always after `close` and `resignKey`.
    case send(ShellMessage)
}

/// Recent submitted lines, newest last. In memory only: never written to
/// disk, gone when the shell quits.
public struct CommandHistory: Equatable, Sendable {
    public let capacity: Int
    public private(set) var entries: [String] = []
    /// Position in `entries` while browsing with Up and Down.
    private var index: Int?
    /// What was in the field before browsing started.
    private var draft = ""

    public init(capacity: Int = 50) {
        self.capacity = max(1, capacity)
    }

    public var isBrowsing: Bool { index != nil }

    public mutating func record(_ line: String) {
        stopBrowsing()
        if entries.last == line { return }
        entries.append(line)
        if entries.count > capacity { entries.removeFirst(entries.count - capacity) }
    }

    /// The previous (older) line, or nil when there is none.
    public mutating func up(current: String) -> String? {
        guard !entries.isEmpty else { return nil }
        if let i = index {
            guard i > 0 else { return nil }
            index = i - 1
        } else {
            draft = current
            index = entries.count - 1
        }
        return entries[index!]
    }

    /// The next (newer) line; past the newest, the draft comes back. Nil
    /// when not browsing.
    public mutating func down(current: String) -> String? {
        guard let i = index else { return nil }
        if i < entries.count - 1 {
            index = i + 1
            return entries[i + 1]
        }
        index = nil
        return draft
    }

    public mutating func stopBrowsing() {
        index = nil
        draft = ""
    }
}

/// The command field's state machine.
public struct CommandFieldModel: Equatable, Sendable {
    public private(set) var isOpen = false
    public private(set) var purpose: CommandPurpose = .request
    public private(set) var engineUp = false
    public private(set) var history: CommandHistory

    public init(historyCapacity: Int = 50) {
        history = CommandHistory(capacity: historyCapacity)
    }

    /// The global shortcut: opens an empty field, or closes an open one
    /// (sending nothing).
    public mutating func toggle() -> [CommandEffect] {
        isOpen ? dismiss() : open(prefill: "", purpose: .request)
    }

    /// Opens the field (the menu item, or Edit last transcript).
    public mutating func open(prefill: String, purpose: CommandPurpose) -> [CommandEffect] {
        isOpen = true
        self.purpose = purpose
        history.stopBrowsing()
        return [.open(prefill: prefill, purpose: purpose), engineUp ? .hideEngineDown : .showEngineDown]
    }

    /// Return. A non-empty line with the engine running: close, resign key,
    /// then send. An empty line just closes. With the engine down nothing is
    /// sent and the field stays open with its text, saying so.
    public mutating func submit(_ raw: String) -> [CommandEffect] {
        guard isOpen else { return [] }
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { return dismiss() }
        guard engineUp else { return [.showEngineDown] }
        history.record(text)
        let message: ShellMessage = purpose == .request ? .typed(text) : .edit(text)
        isOpen = false
        purpose = .request
        return [.close, .resignKey, .send(message)]
    }

    /// Esc, a click elsewhere, or the shortcut again: close, send nothing.
    public mutating func dismiss() -> [CommandEffect] {
        guard isOpen else { return [] }
        isOpen = false
        purpose = .request
        history.stopBrowsing()
        return [.close, .resignKey]
    }

    public mutating func up(current: String) -> [CommandEffect] {
        guard isOpen, let line = history.up(current: current) else { return [] }
        return [.setText(line)]
    }

    public mutating func down(current: String) -> [CommandEffect] {
        guard isOpen, let line = history.down(current: current) else { return [] }
        return [.setText(line)]
    }

    /// The engine said hello (up) or exited (down).
    public mutating func engine(up: Bool) -> [CommandEffect] {
        engineUp = up
        guard isOpen else { return [] }
        return [up ? .hideEngineDown : .showEngineDown]
    }
}

/// Where the panel goes: horizontally centred, near the top of the visible
/// part of the screen (below the menu bar), like a launcher.
public func commandPanelFrame(visible: CGRect, size: CGSize) -> CGRect {
    let fromTop = (visible.height * 0.2).rounded()
    let y = max(visible.minY, visible.maxY - fromTop - size.height)
    return CGRect(x: (visible.midX - size.width / 2).rounded(), y: y.rounded(),
                  width: size.width, height: size.height)
}
